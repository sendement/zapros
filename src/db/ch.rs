//! ClickHouse over its HTTP interface. A session id keeps SET / USE /
//! temporary tables between statements; rows stream in as JSON arrays, one
//! a line, and reading stops at the limit (the query is killed then).

use std::io::{BufRead, BufReader, Read};
use std::sync::Arc;
use std::time::Duration;

use super::*;

/// How long a busy session is waited for before going on in a new one.
const SESSION_WAIT: Duration = Duration::from_secs(4);
/// How often a query whose answer is awaited is looked for on the server.
const WATCH_EVERY: Duration = if cfg!(test) { Duration::from_secs(2) } else { Duration::from_secs(20) };
/// How long a query of our own (the tree, hints…) may take to answer.
const OWN_WAIT: Duration = Duration::from_secs(120);

/// An agent of its own for asking aside (a stop, a look at a query):
/// fresh connections, never one stuck under a long answer.
fn side_agent() -> ureq::Agent {
    ureq::Agent::config_builder().timeout_global(Some(PING_WAIT)).http_status_as_error(false).build().into()
}

/// Who asks. The server reads "=?" in a header as encoded text and drops
/// spaces at its ends: such a password goes as Basic (which a user's name
/// with a colon can't).
fn login(r: ureq::RequestBuilder<ureq::typestate::WithBody>, user: &str, key: &str) -> ureq::RequestBuilder<ureq::typestate::WithBody> {
    use base64::Engine as _;
    let mangled = |s: &str| s.contains("=?") || s.trim() != s;
    if (mangled(user) || mangled(key)) && !user.contains(':') {
        r.header("Authorization", format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("{user}:{key}"))))
    } else {
        r.header("X-ClickHouse-User", user).header("X-ClickHouse-Key", key)
    }
}

/// Looks at a query from aside while its answer is awaited. HTTP has no
/// heartbeat: a link a firewall or a VPN dropped leaves the wait hanging
/// forever. The server done with the query (or not answering) and still
/// no answer here, the link's dead: the wait is cut (the agent shut) and
/// how the query ended on the server is told.
struct Watch {
    over: Arc<std::sync::atomic::AtomicBool>,
    /// Not reading (rows wait for the window to ask for more): not judged.
    idle: Arc<std::sync::atomic::AtomicBool>,
    why: Arc<Mutex<Option<String>>>,
}

impl Watch {
    fn start(ch: &Ch, qid: &str) -> Self {
        let w = Watch { over: Arc::default(), idle: Arc::default(), why: Arc::default() };
        let (over, idle, why) = (w.over.clone(), w.idle.clone(), w.why.clone());
        let (agent, base, user, key, qid) = (ch.agent.clone(), ch.base.clone(), ch.user.clone(), ch.password.clone(), qid.to_string());
        std::thread::spawn(move || {
            let side = side_agent();
            let ask = |sql: String| -> Option<String> {
                let mut r = login(side.post(&base), &user, &key).send(sql).ok()?;
                if !r.status().is_success() {
                    return None;
                }
                r.body_mut().read_to_string().ok()
            };
            let (mut gone, mut silent, mut last) = (0, 0, std::time::Instant::now());
            let text = loop {
                std::thread::sleep(Duration::from_millis(250));
                if over.load(Ordering::Relaxed) {
                    return;
                }
                if idle.load(Ordering::Relaxed) {
                    (gone, silent, last) = (0, 0, std::time::Instant::now());
                    continue;
                }
                if last.elapsed() < WATCH_EVERY {
                    continue;
                }
                last = std::time::Instant::now();
                match ask(format!("SELECT count() FROM system.processes WHERE query_id = {}", literal(&qid))).map(|b| b.trim() != "0") {
                    Some(true) => (gone, silent) = (0, 0),
                    Some(false) => {
                        (gone, silent) = (gone + 1, 0);
                        // Over there twice running, and no answer here.
                        if gone >= 2 {
                            // Its log line (written there every few seconds).
                            let sql = format!(
                                "SELECT type, written_rows, replaceRegexpAll(exception, '[[:space:]]+', ' ') FROM system.query_log WHERE query_id = {} AND type != 'QueryStart' ORDER BY event_time_microseconds DESC LIMIT 1 FORMAT TSV",
                                literal(&qid)
                            );
                            ask("SYSTEM FLUSH LOGS".into());
                            let mut line = None;
                            for _ in 0..6 {
                                line = ask(sql.clone()).filter(|l| !l.trim().is_empty());
                                if line.is_some() || over.load(Ordering::Relaxed) {
                                    break;
                                }
                                std::thread::sleep(Duration::from_secs(2));
                            }
                            break ended(line);
                        }
                    }
                    None => {
                        (gone, silent) = (0, silent + 1);
                        if silent >= 4 {
                            break crate::i18n::t(
                                "Сервер не отвечает больше минуты — ожидание ответа прервано. Запрос на сервере мог продолжиться.",
                                "The server hasn't answered for over a minute — the wait is cut. The query may still run on the server.",
                            )
                            .to_string();
                        }
                    }
                }
            };
            if over.load(Ordering::Relaxed) {
                return;
            }
            *why.lock().unwrap() = Some(text);
            agent.shutdown();
        });
        w
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        self.over.store(true, Ordering::Relaxed);
    }
}

/// How a query ended on the server, from its query_log line (TSV: type,
/// rows written, exception), told after the link to it broke.
fn ended(line: Option<String>) -> String {
    use crate::i18n::t;
    let head = t("Связь с сервером оборвалась, ответ не дошёл.", "The link to the server broke; the answer didn't come.");
    let line = line.unwrap_or_default();
    let f: Vec<&str> = line.trim_end_matches('\n').splitn(3, '\t').collect();
    let tail = match f.as_slice() {
        ["QueryFinish", rows, ..] if *rows != "0" => format!("{} ({} {rows})", t("На сервере запрос завершился успешно", "On the server the query finished fine"), t("записано строк:", "rows written:")),
        ["QueryFinish", ..] => t("На сервере запрос завершился успешно.", "On the server the query finished fine.").to_string(),
        [_, _, e] if !e.is_empty() => format!("{}: {e}", t("На сервере запрос завершился ошибкой", "On the server the query failed")),
        _ => t("Чем запрос кончился на сервере, неизвестно (его нет среди идущих).", "How the query ended on the server is unknown (it's no longer running).").to_string(),
    };
    format!("{head} {tail}")
}

pub struct Ch {
    agent: ureq::Agent,
    base: String,
    user: String,
    password: String,
    database: String,
    session: String,
    readonly: bool,
    /// The query running now (for KILL QUERY).
    running: Arc<Mutex<Option<String>>>,
}

pub fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

pub fn ident(s: &str) -> String {
    if !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && !s.starts_with(|c: char| c.is_ascii_digit()) {
        s.to_string()
    } else {
        format!("`{}`", s.replace('`', "\\`"))
    }
}

fn value(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Null => None,
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        other => Some(other.to_string()),
    }
}

/// "Code: 62. DB::Exception: Syntax error: failed at position 8 (…)"; with
/// no position, where the name it complains about (`x` or 'x') is.
fn fail(body: &str) -> Failure {
    fail_in(body, "")
}

fn fail_in(body: &str, sql: &str) -> Failure {
    let message = body.trim().to_string();
    let mut at = message.find("position ").and_then(|i| message[i + 9..].split(|c: char| !c.is_ascii_digit()).next()?.parse::<usize>().ok()).map(|p| p.saturating_sub(1));
    if at.is_none() && !sql.is_empty() {
        let head = message.split(" In scope").next().unwrap_or(&message);
        let name = ['`', '\''].iter().find_map(|q| {
            let a = head.find(*q)? + 1;
            let b = head[a..].find(*q)? + a;
            Some(head[a..b].to_string())
        });
        if let Some(n) = name.filter(|n| !n.is_empty()) {
            let n = n.rsplit('.').next().unwrap_or(&n).to_string();
            // (As a name: not in a comment or a string.)
            use crate::sql::lex::Tk;
            at = crate::sql::lex::lex(sql, crate::sql::Dialect::ClickHouse)
                .into_iter()
                .find(|t| match t.kind {
                    Tk::Word | Tk::Keyword => t.text(sql) == n,
                    Tk::Quoted => crate::sql::unquote(t.text(sql)) == n,
                    _ => false,
                })
                .map(|t| t.start);
        }
    }
    Failure { message, at, lost: false }
}

/// Statements that give rows back (FORMAT is added to them).
fn returns_rows(sql: &str) -> bool {
    let w = crate::sql::first_word(sql).to_lowercase();
    matches!(w.as_str(), "select" | "with" | "show" | "describe" | "desc" | "exists" | "explain" | "check")
}

fn has_format(sql: &str) -> bool {
    let toks = crate::sql::lex::lex(sql, crate::sql::Dialect::ClickHouse);
    toks.iter().any(|t| t.kind == crate::sql::lex::Tk::Keyword && t.text(sql).eq_ignore_ascii_case("format"))
}

impl Ch {
    pub fn open(spec: &Spec, password: &str) -> Res<Self> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(spec.connect_timeout.max(1))))
            .http_status_as_error(false)
            .build()
            .into();
        let scheme = if spec.tls == Tls::Require { "https" } else { "http" };
        let port = if spec.port == 0 { 8123 } else { spec.port };
        let mut s = Self {
            agent,
            base: format!("{scheme}://{}:{port}/", if spec.host.is_empty() { "localhost" } else { &spec.host }),
            user: if spec.user.is_empty() { "default".into() } else { spec.user.clone() },
            password: password.to_string(),
            database: spec.database.clone(),
            session: format!("zapros-{}", new_id()),
            readonly: spec.read_only,
            running: Arc::default(),
        };
        s.rows("SELECT 1")?;
        Ok(s)
    }

    fn post(&self, sql: &str, query_id: Option<&str>, session: bool) -> Res<ureq::http::Response<ureq::Body>> {
        let mut r = login(self.agent.post(&self.base), &self.user, &self.password);
        if !self.database.is_empty() {
            r = r.query("database", &self.database);
        }
        if session {
            r = r.query("session_id", &self.session).query("session_timeout", "3600");
        }
        match query_id {
            Some(id) => r = r.query("query_id", id),
            // Ours (the tree, hints…): not waited on forever.
            None => r = r.config().timeout_global(Some(OWN_WAIT)).build(),
        }
        if self.readonly {
            r = r.query("readonly", "2");
        }
        r = r.query("output_format_json_quote_64bit_integers", "0").query("send_progress_in_http_headers", "0").query("cancel_http_readonly_queries_on_client_close", "1");
        let mut resp = r.send(sql).map_err(|e| Failure::lost(e.to_string()))?;
        if !resp.status().is_success() {
            let body = resp.body_mut().read_to_string().unwrap_or_default();
            return Err(fail(&body));
        }
        Ok(resp)
    }

    /// Like post, but waits a little while the session is still busy with
    /// a query that was cut short or killed; still busy after that (a query
    /// the server won't let go of), it goes on in a new session — and says
    /// so, as SET / USE / temporary tables stay behind in the old one.
    fn post_retry(&mut self, sql: &str, query_id: Option<&str>, notes: &mut dyn FnMut(String)) -> Res<ureq::http::Response<ureq::Body>> {
        let start = std::time::Instant::now();
        let mut renewed = false;
        loop {
            match self.post(sql, query_id, true) {
                Err(f) if f.message.contains("SESSION_IS_LOCKED") && start.elapsed() < SESSION_WAIT => std::thread::sleep(Duration::from_millis(100)),
                Err(f) if f.message.contains("SESSION_IS_LOCKED") && !renewed => {
                    renewed = true;
                    self.session = format!("zapros-{}", new_id());
                    notes(crate::i18n::t(
                        "Сессия ClickHouse занята другим запросом — открыта новая (SET, USE и временные таблицы прежней здесь не действуют)",
                        "The ClickHouse session is busy with another query — a new one is opened (the old one's SET, USE and temporary tables don't apply here)",
                    ).into());
                }
                r => return r,
            }
        }
    }

    /// Rows as text of a query of our own.
    fn rows(&mut self, sql: &str) -> Res<Vec<Vec<String>>> {
        let mut resp = self.post_retry(&format!("{sql} FORMAT JSONCompactEachRow"), None, &mut |_| {})?;
        let body = resp.body_mut().read_to_string().map_err(|e| Failure::lost(e.to_string()))?;
        let mut out = Vec::new();
        for line in body.lines().filter(|l| !l.trim().is_empty()) {
            let v: Vec<serde_json::Value> = serde_json::from_str(line).map_err(|_| fail(line))?;
            out.push(v.iter().map(|x| value(x).unwrap_or_default()).collect());
        }
        Ok(out)
    }

    /// How the user was made (needs the right to see users): its name, and
    /// "VALID UNTIL '…'" as written there.
    fn me(&mut self) -> Res<(String, Option<String>)> {
        let user = self.one("SELECT currentUser()")?;
        let made = self.one(&format!("SHOW CREATE USER {}", ident(&user)))?;
        // (A date and nothing else: it goes back into a statement.)
        let until = made.rsplit_once(" VALID UNTIL '").and_then(|(_, r)| r.split('\'').next()).filter(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit() || " :-.".contains(c))).map(literal);
        Ok((user, until))
    }

    pub fn renew(&mut self, new: &str, term: crate::pw::Term) -> Res<()> {
        use crate::pw::Term;
        let until = match term {
            // (A new password takes its old term off unless it's said again.)
            Term::Keep => self.me().ok().and_then(|m| m.1),
            Term::Never => None,
            Term::Days(n) => Some(literal(&self.one(&format!("SELECT toString(now() + INTERVAL {n} DAY)"))?)),
        };
        let user = self.one("SELECT currentUser()")?;
        let until = until.map(|u| format!(" VALID UNTIL {u}")).unwrap_or_default();
        self.post_retry(&format!("ALTER USER {} IDENTIFIED BY {}{until}", ident(&user), literal(new)), None, &mut |_| {}).map(|_| ())
    }

    fn one(&mut self, sql: &str) -> Res<String> {
        Ok(self.rows(sql)?.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default())
    }
}

impl Session for Ch {
    fn run(&mut self, sql: &str, fetch: &mut Fetch, notes: &mut dyn FnMut(String)) -> Res<Outcome> {
        let sql = sql.trim().trim_end_matches(';').trim_end();
        let qid = format!("zapros-{}", new_id());
        let ours = returns_rows(sql) && !has_format(sql);
        let text = if ours { format!("{sql}\nFORMAT JSONCompactEachRowWithNamesAndTypes") } else { sql.to_string() };
        *self.running.lock().unwrap() = Some(qid.clone());
        let watch = Watch::start(self, &qid);
        let watch_why = watch.why.clone();
        let resp = self.post_retry(&text, Some(&qid), notes).map_err(|f| if f.lost || f.at.is_some() { f } else { fail_in(&f.message, sql) });
        let result = (|| {
            let mut resp = resp?;
            let summary = resp.headers().get("X-ClickHouse-Summary").and_then(|v| v.to_str().ok()).map(str::to_string);
            let reader = resp.body_mut().as_reader();
            if !ours {
                let mut body = String::new();
                BufReader::new(reader).take(64 << 20).read_to_string(&mut body).map_err(|e| Failure::lost(e.to_string()))?;
                if body.contains("DB::Exception") {
                    return Err(fail_in(&body, sql));
                }
                if body.trim().is_empty() {
                    let written = summary.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok()).and_then(|v| v["written_rows"].as_str().and_then(|n| n.parse().ok()));
                    return Ok(Outcome::Done(written));
                }
                // Its own FORMAT: the text as it came, a line to a row.
                let t = Table { cols: vec![Col { name: "result".into(), ..Default::default() }], rows: body.lines().map(|l| vec![Some(l.to_string())]).collect(), more: false };
                return Ok(Outcome::Rows(t));
            }
            let mut lines = BufReader::new(reader).lines();
            let mut next = || -> Res<Option<Vec<serde_json::Value>>> {
                match lines.next() {
                    None => Ok(None),
                    Some(Err(e)) => Err(Failure::lost(e.to_string())),
                    Some(Ok(l)) => serde_json::from_str(&l).map(Some).map_err(|_| fail(&l)),
                }
            };
            let names = next()?.unwrap_or_default();
            let types = next()?.unwrap_or_default();
            let mut t = Table {
                cols: names.iter().zip(types.iter().chain(std::iter::repeat(&serde_json::Value::Null))).map(|(n, ty)| {
                    let ty = value(ty).unwrap_or_default();
                    Col { name: value(n).unwrap_or_default(), numeric: is_numeric_type(&ty) && !ty.starts_with("Array"), ty }
                }).collect(),
                ..Default::default()
            };
            while let Some(r) = next()? {
                watch.idle.store(true, Ordering::Relaxed);
                let room = fetch.room(&mut t);
                watch.idle.store(false, Ordering::Relaxed);
                if !room {
                    break;
                }
                t.rows.push(r.iter().map(value).collect());
            }
            Ok(Outcome::Rows(t))
        })();
        drop(watch);
        let why = watch_why.lock().unwrap().take();
        // The link broke (seen from aside): said so, and how it ended there.
        // (What came is cut off, whatever the read made of the shut link.)
        if let Some(why) = why {
            return Err(Failure::lost(why));
        }
        // Cut short: the server stops it too.
        if matches!(&result, Ok(Outcome::Rows(t)) if t.more) {
            self.canceller()();
        } else {
            *self.running.lock().unwrap() = None;
        }
        result
    }

    fn children(&mut self, path: &[String]) -> Res<Vec<Obj>> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let list = |rows: Vec<Vec<String>>, kind: ObjKind, leaf: bool| rows.into_iter().map(|r| obj(r[0].clone(), kind, r.get(1).cloned().unwrap_or_default(), leaf)).collect::<Vec<_>>();
        Ok(match p.as_slice() {
            [] => {
                let mut v = list(self.rows("SELECT name, comment FROM system.databases ORDER BY name IN ('system', 'INFORMATION_SCHEMA', 'information_schema'), name = currentDatabase() DESC, name")?, ObjKind::Database, false);
                v.push(folder("functions"));
                v
            }
            ["functions"] => list(self.rows("SELECT name, '' FROM system.functions WHERE origin = 'SQLUserDefined' ORDER BY name")?, ObjKind::Function, true),
            [_] => ["tables", "views", "matviews", "dictionaries"].iter().map(|f| folder(f)).collect(),
            [db, f @ ("tables" | "views" | "matviews" | "dictionaries")] => {
                let cond = match *f {
                    "tables" => "engine NOT IN ('View', 'MaterializedView', 'Dictionary', 'LiveView', 'WindowView')",
                    "views" => "engine = 'View'",
                    "matviews" => "engine = 'MaterializedView'",
                    _ => "engine = 'Dictionary'",
                };
                let kind = match *f {
                    "tables" => ObjKind::Table,
                    "views" => ObjKind::View,
                    "matviews" => ObjKind::MatView,
                    _ => ObjKind::Dictionary,
                };
                list(
                    self.rows(&format!(
                        "SELECT name, if(comment != '', comment, concat(engine, if(total_rows IS NULL, '', concat(' · ', toString(total_rows), ' rows')))) FROM system.tables WHERE database = {} AND {cond} AND NOT is_temporary ORDER BY name",
                        literal(db)
                    ))?,
                    kind,
                    false,
                )
            }
            [db, _, t] => list(
                self.rows(&format!(
                    "SELECT name, concat(type, if(is_in_primary_key, ' · PK', ''), if(comment != '', concat(' · ', comment), '')) FROM system.columns WHERE database = {} AND table = {} ORDER BY position",
                    literal(db),
                    literal(t)
                ))?,
                ObjKind::Column,
                true,
            ),
            _ => Vec::new(),
        })
    }

    fn source(&mut self, path: &[String], kind: ObjKind) -> Res<String> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        match (p.as_slice(), kind) {
            (["functions", f], _) => self.one(&format!("SELECT create_query FROM system.functions WHERE name = {}", literal(f))).map(|s| s + ";\n"),
            ([db, _, t], ObjKind::Dictionary) => self.one(&format!("SHOW CREATE DICTIONARY {}.{}", ident(db), ident(t))).map(|s| s + ";\n"),
            ([db, _, t], _) => self.one(&format!("SHOW CREATE TABLE {}.{}", ident(db), ident(t))).map(|s| s + ";\n"),
            _ => Err(Failure::new("nothing to show")),
        }
    }

    fn find_objects(&mut self, q: &str, shown: &SchemaFilter) -> Res<Vec<Found>> {
        let shown = super::shown_sql("database", shown, literal);
        let (max, lit) = (super::FIND_MAX + 1, literal(q));
        let mut out = Vec::new();
        for r in self.rows(&format!("SELECT database, name, engine FROM system.tables WHERE positionCaseInsensitiveUTF8(name, {lit}) > 0 AND database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') AND NOT is_temporary{shown} ORDER BY lowerUTF8(name) != lowerUTF8({lit}), positionCaseInsensitiveUTF8(name, {lit}) > 1, database, name LIMIT {max}"))? {
            let (folder, kind) = match r[2].as_str() {
                "View" => ("views", ObjKind::View),
                "MaterializedView" => ("matviews", ObjKind::MatView),
                "Dictionary" => ("dictionaries", ObjKind::Dictionary),
                _ => ("tables", ObjKind::Table),
            };
            out.push(Found { path: vec![r[0].clone(), folder.into(), r[1].clone()], kind, schema: r[0].clone(), name: r[1].clone(), lines: Vec::new() });
        }
        for r in self.rows(&format!("SELECT name FROM system.functions WHERE origin = 'SQLUserDefined' AND positionCaseInsensitiveUTF8(name, {lit}) > 0"))? {
            out.push(Found { path: vec!["functions".into(), r[0].clone()], kind: ObjKind::Function, schema: String::new(), name: r[0].clone(), lines: Vec::new() });
        }
        Ok(out)
    }

    fn search_code(&mut self, q: &str) -> Res<Vec<Found>> {
        let mut out = Vec::new();
        for r in self.rows(&format!(
            "SELECT database, name, engine, create_table_query FROM system.tables WHERE engine IN ('View', 'MaterializedView', 'Dictionary', 'LiveView', 'WindowView') AND positionCaseInsensitive(create_table_query, {}) > 0 AND database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') ORDER BY database, name LIMIT 300",
            literal(q)
        ))? {
            let (folder, kind) = match r[2].as_str() {
                "MaterializedView" => ("matviews", ObjKind::MatView),
                "Dictionary" => ("dictionaries", ObjKind::Dictionary),
                _ => ("views", ObjKind::View),
            };
            // (One line as stored: laid out for the snippet.)
            let text = crate::sql::fmt::format(&r[3], crate::sql::Dialect::ClickHouse, crate::sql::fmt::Options { one_line: 0, ..Default::default() });
            out.push(Found { path: vec![r[0].clone(), folder.into(), r[1].clone()], kind, schema: r[0].clone(), name: r[1].clone(), lines: lines_with(&text, q, 3) });
        }
        for r in self.rows(&format!("SELECT name, create_query FROM system.functions WHERE origin = 'SQLUserDefined' AND positionCaseInsensitive(create_query, {}) > 0", literal(q)))? {
            out.push(Found { path: vec!["functions".into(), r[0].clone()], kind: ObjKind::Function, schema: String::new(), name: r[0].clone(), lines: lines_with(&r[1], q, 3) });
        }
        Ok(out)
    }

    fn locate(&mut self, schema: Option<&str>, name: &str, call: bool) -> Res<Option<(Vec<String>, ObjKind)>> {
        if call {
            let f = self.rows(&format!("SELECT name FROM system.functions WHERE origin = 'SQLUserDefined' AND name = {}", literal(name)))?;
            return Ok(f.into_iter().next().map(|r| (vec!["functions".to_string(), r[0].clone()], ObjKind::Function)));
        }
        let db = schema.map_or("currentDatabase()".to_string(), literal);
        let r = self.rows(&format!("SELECT database, name, engine FROM system.tables WHERE database = {db} AND name = {} LIMIT 1", literal(name)))?;
        Ok(r.into_iter().next().map(|r| {
            let (folder, kind) = match r[2].as_str() {
                "View" => ("views", ObjKind::View),
                "MaterializedView" => ("matviews", ObjKind::MatView),
                "Dictionary" => ("dictionaries", ObjKind::Dictionary),
                _ => ("tables", ObjKind::Table),
            };
            (vec![r[0].clone(), folder.into(), r[1].clone()], kind)
        }))
    }

    fn describe(&mut self, path: &[String], kind: ObjKind) -> Res<crate::design::ObjDef> {
        use crate::design::{Column, ObjDef, TableDef};
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let ([db, "tables", t], ObjKind::Table) = (p.as_slice(), kind) else {
            return Err(Failure::new(crate::i18n::t("Конструктор для этого объекта здесь не поддерживается", "No designer for this object here")));
        };
        let cols = self
            .rows(&format!(
                "SELECT name, type, if(default_kind IN ('', 'DEFAULT'), default_expression, concat(default_kind, ' ', default_expression)), comment, toString(is_in_primary_key) FROM system.columns WHERE database = {} AND table = {} ORDER BY position",
                literal(db),
                literal(t)
            ))?
            .into_iter()
            .map(|r| Column { name: r[0].clone(), nullable: r[1].starts_with("Nullable("), ty: r[1].clone(), default: r[2].clone(), comment: r[3].clone(), pk: r[4] == "1" })
            .collect();
        let r = self.rows(&format!("SELECT comment, engine, sorting_key, partition_key, primary_key FROM system.tables WHERE database = {} AND name = {}", literal(db), literal(t)))?;
        let r = r.into_iter().next().unwrap_or_default();
        let mut info = Vec::new();
        for (k, i) in [("ENGINE", 1), ("ORDER BY", 2), ("PARTITION BY", 3), ("PRIMARY KEY", 4)] {
            if let Some(v) = r.get(i).filter(|v| !v.is_empty()) {
                info.push((k.to_string(), v.clone()));
            }
        }
        let indexes = self
            .rows(&format!("SELECT name, expr, type_full, toString(granularity) FROM system.data_skipping_indices WHERE database = {} AND table = {} ORDER BY name", literal(db), literal(t)))
            .unwrap_or_default()
            .into_iter()
            .map(|r| crate::design::IndexDef { name: r[0].clone(), cols: r[1].clone(), method: r[2].clone(), granularity: r[3].clone(), ..Default::default() })
            .collect();
        Ok(ObjDef::Table(TableDef { schema: db.to_string(), name: t.to_string(), cols, comment: r.first().cloned().unwrap_or_default(), info, indexes }))
    }

    fn relations(&mut self, schemas: &[String]) -> Res<Vec<Relation>> {
        // None asked for: every database but the system's.
        let cond = if schemas.is_empty() {
            "database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema')".to_string()
        } else {
            format!("database IN ({})", schemas.iter().map(|s| literal(s)).collect::<Vec<_>>().join(", "))
        };
        let rows = self.rows(&format!("SELECT database, table, name, type FROM system.columns WHERE {cond} ORDER BY database, table, position"))?;
        let current = self.rows("SELECT currentDatabase()")?.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default();
        Ok(qualify(super::pg::group_relations(rows), &[current]))
    }

    fn about(&mut self, schema: &str, table: &str) -> Res<super::About> {
        let (db, t) = (literal(schema), literal(table));
        let cols = self
            .rows(&format!("SELECT name, type, if(default_kind IN ('', 'DEFAULT'), default_expression, concat(default_kind, ' ', default_expression)), comment FROM system.columns WHERE database = {db} AND table = {t} ORDER BY position"))?
            .into_iter()
            .map(|r| crate::design::Column { name: r[0].clone(), nullable: r[1].contains("Nullable("), ty: r[1].clone(), default: r[2].clone(), comment: r[3].clone(), pk: false })
            .collect();
        let r = self
            .rows(&format!("SELECT engine, toString(total_rows), toString(total_bytes), comment, toString((SELECT uniqExact(partition) FROM system.parts WHERE active AND partition != 'tuple()' AND database = {db} AND table = {t})) FROM system.tables WHERE database = {db} AND name = {t}"))?
            .into_iter()
            .next()
            .unwrap_or_else(|| vec![String::new(); 5]);
        Ok(super::About { view: r[0].ends_with("View"), cols, comment: r[3].clone(), rows: r[1].parse().ok(), exact: true, bytes: r[2].parse().ok(), parts: r[4].parse().unwrap_or(0), when: String::new() })
    }

    fn edit_target(&mut self, schema: Option<&str>, table: &str) -> Res<crate::edit::Target> {
        use crate::i18n::t;
        let db = schema.map_or("currentDatabase()".to_string(), literal);
        let Some(r) = self.rows(&format!("SELECT database, name, engine FROM system.tables WHERE database = {db} AND name = {}", literal(table)))?.into_iter().next() else {
            return Err(Failure::new(format!("{}: {table}", t("Таблица не найдена", "The table isn't found"))));
        };
        if self.readonly || self.one("SELECT toString(getSetting('readonly'))").is_ok_and(|v| v != "0" && v != "2" || v == "2" && self.readonly) {
            return Err(Failure::new(t("Сессия только для чтения — сервер не примет изменений", "The session is read-only: the server takes no changes")));
        }
        if r[2].ends_with("View") || r[2] == "Dictionary" {
            return Err(Failure::new(format!("{table} — {} ({})", t("не таблица, её строки здесь не меняются", "isn't a table: its rows aren't changed here"), r[2])));
        }
        // (Mutations: the MergeTree family's only.)
        let tree = r[2].contains("MergeTree");
        let full = format!("{}.{}", crate::edit::ident(Kind::ClickHouse, &r[0]), crate::edit::ident(Kind::ClickHouse, &r[1]));
        // (An old server can't be asked: its refusal tells then.)
        // (It takes no FORMAT: the text as it comes, 1 or 0.)
        let mut may = |p: &str| {
            let r = self.post_retry(&format!("CHECK GRANT {p} ON {full}"), None, &mut |_| {});
            r.ok().and_then(|mut r| r.body_mut().read_to_string().ok()).is_none_or(|v| v.trim() != "0")
        };
        let (insert, update, delete) = (may("INSERT"), tree && may("ALTER UPDATE"), tree && may("ALTER DELETE"));
        // (The sorting and partition keys' columns can't be changed. No key
        // here is unique: a row is told by all it has.)
        let cols = self
            .rows(&format!("SELECT name, type, default_kind, toUInt8(is_in_sorting_key OR is_in_partition_key OR is_in_primary_key OR is_in_sampling_key) FROM system.columns WHERE database = {} AND table = {} AND default_kind NOT IN ('ALIAS', 'MATERIALIZED', 'EPHEMERAL') ORDER BY position", literal(&r[0]), literal(&r[1])))?
            .into_iter()
            .map(|c| crate::edit::TCol { nullable: c[1].starts_with("Nullable(") || c[1].starts_with("LowCardinality(Nullable("), default: true, auto: false, ins: insert, upd: update && c[3] == "0", name: c[0].clone(), ty: c[1].clone() })
            .collect();
        Ok(crate::edit::Target { schema: r[0].clone(), table: r[1].clone(), cols, key: Vec::new(), insert, update, delete })
    }

    fn keys(&mut self) -> Res<Vec<Constraint>> {
        // (No foreign keys here: the primary key only.)
        let rows = self.rows("SELECT 'p', database, table, 'primary key', name, '', '', '' FROM system.columns WHERE is_in_primary_key AND database NOT IN ('system', 'INFORMATION_SCHEMA', 'information_schema') ORDER BY database, table, position")?;
        Ok(super::group_keys(rows))
    }

    fn canceller(&self) -> Canceller {
        let (agent, base, user, key, running) = (side_agent(), self.base.clone(), self.user.clone(), self.password.clone(), self.running.clone());
        Arc::new(move || {
            let Some(id) = running.lock().unwrap().take() else { return };
            login(agent.post(&base), &user, &key).send(format!("KILL QUERY WHERE query_id = {} ASYNC", literal(&id))).ok();
        })
    }

    fn ping(&mut self) -> bool {
        let r = login(self.agent.post(&self.base).config().timeout_global(Some(PING_WAIT)).build(), &self.user, &self.password).send("SELECT 1");
        r.is_ok_and(|r| r.status().is_success())
    }

    fn password(&mut self) -> Res<crate::pw::Info> {
        // (Most users may not see how they were made.)
        let Ok((_, until)) = self.me() else { return Ok(Default::default()) };
        let left = match until {
            Some(u) => self.one(&format!("SELECT toString(toInt64(toUnixTimestamp(toDateTime({u}))) - toInt64(toUnixTimestamp(now())))"))?.parse().ok(),
            None => None,
        };
        Ok(crate::pw::Info { left, known: true, term: true })
    }
    fn version(&mut self) -> String {
        self.one("SELECT version()").map(|v| format!("ClickHouse {v}")).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A session held by a query that won't end soon: the next statement
    /// goes on in a new session (and says so) instead of failing.
    #[test]
    fn busy_session_goes_on_in_a_new_one() {
        let Ok(v) = std::env::var("ZAPROS_TEST_CH") else { return };
        let p: Vec<&str> = v.split(':').collect();
        let spec = Spec { kind: Kind::ClickHouse, host: p[0].into(), port: p[1].parse().unwrap(), database: p[2].into(), user: p[3].into(), ..Default::default() };
        let mut ch = Ch::open(&spec, p[4]).unwrap();
        let (agent, base, user, key, session) = (ch.agent.clone(), ch.base.clone(), ch.user.clone(), ch.password.clone(), ch.session.clone());
        let holder = std::thread::spawn(move || {
            let sql = "SELECT sleepEachRow(1) FROM numbers(9) SETTINGS max_block_size = 1";
            login(agent.post(&base), &user, &key).query("session_id", &session).send(sql).map(|mut r| r.body_mut().read_to_string().ok()).ok();
        });
        std::thread::sleep(Duration::from_millis(500));
        let old = ch.session.clone();
        let mut said = Vec::new();
        let t0 = std::time::Instant::now();
        let out = ch.run("select 7", &mut Fetch::new(10, |_| 0), &mut |m| said.push(m)).unwrap();
        let Outcome::Rows(t) = out else { panic!("{out:?}") };
        assert_eq!(t.rows[0][0].as_deref(), Some("7"));
        assert_ne!(ch.session, old);
        assert_eq!(said.len(), 1, "{said:?}");
        let took = t0.elapsed();
        assert!(took >= SESSION_WAIT && took < SESSION_WAIT + Duration::from_secs(2), "{took:?}");
        holder.join().ok();
    }
}
