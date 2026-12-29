//! MySQL and MariaDB (the mysql crate, its text protocol: values as the
//! server prints them). A database is what the others call a schema; rows
//! past the limit stop the query on the server (KILL QUERY from a side
//! connection) so a big result isn't read to its end.

use std::sync::Arc;

use mysql::consts::{ColumnFlags, ColumnType};
use mysql::prelude::Queryable;
use mysql::{Conn, Opts, OptsBuilder, SslOpts};

use super::*;

pub struct My {
    conn: Conn,
    /// MariaDB (no EXPLAIN FORMAT=TREE there).
    maria: bool,
    opts: Opts,
    /// By hand: something's changed since the last COMMIT / ROLLBACK.
    dirty: bool,
    auto: bool,
    /// Stopped by the user (a KILL QUERY may end a SLEEP with no error).
    stop: Arc<std::sync::atomic::AtomicBool>,
}

/// Databases of the server's own.
pub const SYSTEM: &[&str] = &["information_schema", "mysql", "performance_schema", "sys"];

fn sys_list() -> String {
    SYSTEM.iter().map(|s| format!("'{s}'")).collect::<Vec<_>>().join(", ")
}

pub fn fail(e: mysql::Error) -> Failure {
    match e {
        mysql::Error::MySqlError(e) => {
            // The link's gone: the server shut down, the session was killed.
            let lost = matches!(e.code, 1053 | 1927 | 2006 | 2013 | 4031);
            Failure { message: format!("ERROR {} ({}): {}", e.code, e.state, e.message), at: None, lost }
        }
        mysql::Error::IoError(e) => Failure::lost(e.to_string()),
        mysql::Error::DriverError(e) => {
            let s = e.to_string();
            let lost = s.to_lowercase().contains("connection") || s.contains("closed");
            Failure { message: s, at: None, lost }
        }
        e => Failure::new(e.to_string()),
    }
}

/// Where in `sql` the error is (MySQL gives no position): a syntax
/// error's "near '…' at line n", else the first name the message quotes.
pub fn place_in(sql: &str, message: &str) -> Option<usize> {
    use crate::sql::lex::{self, Tk};
    let head = message.lines().next().unwrap_or("");
    if head.starts_with("ERROR 1064 ") {
        let i = head.find("near '")? + 6;
        let rest = &head[i..];
        let near = &rest[..rest.rfind("' at line ")?];
        let line: usize = rest.rsplit("' at line ").next()?.trim().parse().ok()?;
        if near.is_empty() {
            return Some(sql.trim_end().len());
        }
        let from = sql.split_inclusive('\n').take(line.saturating_sub(1)).map(str::len).sum::<usize>();
        // (The text is cut at 80 characters; its start is enough.)
        let probe: String = near.chars().take(24).collect();
        return sql[from.min(sql.len())..].find(&probe).map(|k| from + k).or_else(|| sql.find(&probe));
    }
    let q = head.split_once("): ").map_or(head, |(_, h)| h);
    let a = q.find(['\'', '`'])?;
    let c = q[a..].chars().next()?;
    let name = &q[a + 1..a + 1 + q[a + 1..].find(c)?];
    let name = name.rsplit('.').next().unwrap_or(name);
    lex::lex(sql, crate::sql::Dialect::MySql)
        .into_iter()
        .find(|t| matches!(t.kind, Tk::Word | Tk::Keyword | Tk::Quoted) && crate::sql::unquote_any(t.text(sql)).eq_ignore_ascii_case(name))
        .map(|t| t.start)
}

/// "ERROR 1317 (70100): Query execution was interrupted".
fn code_of(e: &mysql::Error) -> Option<u16> {
    match e {
        mysql::Error::MySqlError(e) => Some(e.code),
        _ => None,
    }
}

pub fn ident(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

pub fn literal(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
}

/// A parameter put in a query (the text protocol has none of its own).
fn bind(sql: &str, params: &[&str]) -> String {
    let mut out = String::with_capacity(sql.len());
    let mut it = params.iter();
    for c in sql.chars() {
        if c == '?' {
            out += &it.next().map_or("NULL".to_string(), |p| literal(p));
        } else {
            out.push(c);
        }
    }
    out
}

/// The type's name, as SHOW COLUMNS would say it (near enough).
fn type_name(c: &mysql::Column) -> String {
    use ColumnType::*;
    let f = c.flags();
    let binary = c.character_set() == 63;
    let base = match c.column_type() {
        MYSQL_TYPE_TINY => "tinyint",
        MYSQL_TYPE_SHORT => "smallint",
        MYSQL_TYPE_INT24 => "mediumint",
        MYSQL_TYPE_LONG => "int",
        MYSQL_TYPE_LONGLONG => "bigint",
        MYSQL_TYPE_FLOAT => "float",
        MYSQL_TYPE_DOUBLE => "double",
        MYSQL_TYPE_DECIMAL | MYSQL_TYPE_NEWDECIMAL => "decimal",
        MYSQL_TYPE_DATE | MYSQL_TYPE_NEWDATE => "date",
        MYSQL_TYPE_DATETIME | MYSQL_TYPE_DATETIME2 => "datetime",
        MYSQL_TYPE_TIMESTAMP | MYSQL_TYPE_TIMESTAMP2 => "timestamp",
        MYSQL_TYPE_TIME | MYSQL_TYPE_TIME2 => "time",
        MYSQL_TYPE_YEAR => "year",
        MYSQL_TYPE_BIT => "bit",
        MYSQL_TYPE_JSON => "json",
        MYSQL_TYPE_GEOMETRY => "geometry",
        MYSQL_TYPE_VECTOR => "vector",
        MYSQL_TYPE_NULL => "null",
        _ if f.contains(ColumnFlags::ENUM_FLAG) => "enum",
        _ if f.contains(ColumnFlags::SET_FLAG) => "set",
        MYSQL_TYPE_ENUM => "enum",
        MYSQL_TYPE_SET => "set",
        MYSQL_TYPE_VARCHAR | MYSQL_TYPE_VAR_STRING if binary => "varbinary",
        MYSQL_TYPE_VARCHAR | MYSQL_TYPE_VAR_STRING => "varchar",
        MYSQL_TYPE_STRING if binary => "binary",
        MYSQL_TYPE_STRING => "char",
        MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB | MYSQL_TYPE_BLOB if binary => "blob",
        MYSQL_TYPE_TINY_BLOB | MYSQL_TYPE_MEDIUM_BLOB | MYSQL_TYPE_LONG_BLOB | MYSQL_TYPE_BLOB => "text",
        _ => "",
    };
    if f.contains(ColumnFlags::UNSIGNED_FLAG) && c.column_type().is_numeric_type() { format!("{base} unsigned") } else { base.to_string() }
}

/// Bytes with no text in them: shown as 0x… (long ones cut).
fn binary_text(b: &[u8], ty: &str) -> String {
    if ty == "bit" {
        // bit(n): a number.
        return b.iter().fold(0u64, |a, x| a << 8 | *x as u64).to_string();
    }
    // Text kept in bytes (UTF-8 of the usual scripts): as text. (Random
    // bytes — a UUID, a hash — are seldom UTF-8, and then not of these.)
    let usual = |c: char| matches!(c, ' '..='~' | '\n' | '\r' | '\t' | '\u{a0}'..='\u{24f}' | '\u{370}'..='\u{52f}' | '\u{2000}'..='\u{2bff}' | '\u{3000}'..='\u{9fff}' | '\u{1f300}'..='\u{1faff}');
    if let Ok(s) = std::str::from_utf8(b) {
        if s.chars().all(usual) {
            return s.to_string();
        }
    }
    // (Whole up to a limit: the contents' window reads them.)
    const MAX: usize = crate::blob::MAX;
    let mut s: String = "0x".to_string() + &crate::blob::hex(&b[..b.len().min(MAX)]);
    if b.len() > MAX {
        s += &format!("… ({} bytes)", b.len());
    }
    s
}

fn value(v: &mysql::Value, ty: &str, binary: bool) -> Option<String> {
    use mysql::Value::*;
    Some(match v {
        NULL => return None,
        Bytes(b) if binary => binary_text(b, ty),
        Bytes(b) => String::from_utf8_lossy(b).into_owned(),
        Int(i) => i.to_string(),
        UInt(u) => u.to_string(),
        Float(f) => fmt_float(*f as f64),
        Double(f) => fmt_float(*f),
        v => v.as_sql(true).trim_matches('\'').to_string(),
    })
}

fn fmt_float(f: f64) -> String {
    let s = f.to_string();
    if s.ends_with(".0") { s[..s.len() - 2].to_string() } else { s }
}

/// Words that start a statement giving rows back.
fn returns_rows(sql: &str) -> bool {
    matches!(verb(sql).as_str(), "select" | "with" | "show" | "describe" | "desc" | "explain" | "values" | "table" | "call" | "help" | "check" | "analyze" | "checksum" | "optimize" | "repair")
}

/// Statements MySQL commits the transaction before (and after).
fn implicit_commit(sql: &str) -> bool {
    let w = crate::sql::first_words(sql, 3);
    let w: Vec<&str> = w.iter().map(String::as_str).collect();
    match w.as_slice() {
        ["create" | "alter" | "drop" | "rename" | "truncate" | "grant" | "revoke" | "lock" | "unlock" | "install" | "uninstall" | "analyze" | "optimize" | "repair" | "load", ..] => !matches!(w.as_slice(), ["create" | "drop", "temporary", ..] | ["load", "data", ..]),
        ["set", "password", ..] | ["flush", ..] | ["reset", ..] | ["cache", "index", ..] => true,
        _ => false,
    }
}

impl My {
    fn builder(spec: &Spec, password: &str) -> OptsBuilder {
        let host = if spec.host.is_empty() { "localhost" } else { &spec.host };
        let mut init = vec!["SET NAMES utf8mb4".to_string()];
        if spec.read_only {
            init.push("SET SESSION TRANSACTION READ ONLY".into());
        }
        let b = OptsBuilder::new()
            .ip_or_hostname(Some(host))
            .tcp_port(if spec.port == 0 { 3306 } else { spec.port })
            .user(Some(&spec.user).filter(|u| !u.is_empty()))
            .pass(Some(password).filter(|p| !p.is_empty()))
            .db_name(Some(&spec.database).filter(|d| !d.trim().is_empty()))
            .prefer_socket(false)
            .tcp_connect_timeout(Some(std::time::Duration::from_secs(spec.connect_timeout.max(1))))
            // A dead link (a firewall or a VPN dropped it) is told within
            // about a minute.
            .tcp_keepalive_time_ms(Some(30_000))
            .init(init);
        // (Probes' pace: where the system lets it be set.)
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let b = b.tcp_keepalive_probe_interval_secs(Some(10)).tcp_keepalive_probe_count(Some(3));
        b
    }

    fn link(spec: &Spec, base: OptsBuilder) -> Res<(Conn, Opts)> {
        // Like the mysql client's ssl-mode=REQUIRED: encrypted, the
        // certificate not checked.
        let tls = SslOpts::default().with_danger_accept_invalid_certs(true).with_danger_skip_domain_validation(true);
        Ok(match spec.tls {
            Tls::Disable => {
                let o: Opts = base.into();
                (Conn::new(o.clone()).map_err(fail)?, o)
            }
            Tls::Require => {
                let o: Opts = base.ssl_opts(Some(tls)).into();
                (Conn::new(o.clone()).map_err(fail)?, o)
            }
            Tls::Prefer => {
                let o: Opts = base.clone().ssl_opts(Some(tls)).into();
                match Conn::new(o.clone()) {
                    Ok(c) => (c, o),
                    // A server's own answer (a wrong password…) is the answer;
                    // a TLS handshake that failed: without.
                    Err(e @ mysql::Error::MySqlError(_)) => return Err(fail(e)),
                    Err(_) => {
                        let o: Opts = base.into();
                        (Conn::new(o.clone()).map_err(fail)?, o)
                    }
                }
            }
        })
    }

    pub fn open(spec: &Spec, password: &str) -> Res<Self> {
        let (conn, opts) = Self::link(spec, Self::builder(spec, password))?;
        let mut s = Self { conn, opts, dirty: false, auto: true, stop: Arc::default(), maria: false };
        s.maria = s.one("SELECT version()", &[]).is_ok_and(|v| v.to_lowercase().contains("mariadb"));
        Ok(s)
    }

    /// Rows of text.
    fn rows(&mut self, sql: &str, params: &[&str]) -> Res<Vec<Vec<String>>> {
        let sql = bind(sql, params);
        let mut out = Vec::new();
        let mut res = self.conn.query_iter(&sql).map_err(fail)?;
        if let Some(set) = res.iter() {
            for r in set {
                let r = r.map_err(fail)?;
                out.push((0..r.len()).map(|i| r.as_ref(i).and_then(|v| value(v, "", false)).unwrap_or_default()).collect());
            }
        }
        Ok(out)
    }

    fn one(&mut self, sql: &str, params: &[&str]) -> Res<String> {
        Ok(self.rows(sql, params)?.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default())
    }

    fn exec(&mut self, sql: &str) -> Res<()> {
        self.conn.query_drop(sql).map_err(fail)
    }

    /// The text SHOW CREATE … gives (its column `col`).
    fn show_create(&mut self, what: &str, db: &str, name: &str, col: usize) -> Res<String> {
        let r = self.rows(&format!("SHOW CREATE {what} {}.{}", ident(db), ident(name)), &[])?;
        let t = r.into_iter().next().and_then(|r| r.into_iter().nth(col)).filter(|t| !t.is_empty()).ok_or_else(|| Failure::new(crate::i18n::t("Нет прав посмотреть определение", "Not allowed to see the definition")))?;
        Ok(t.trim_end().to_string() + ";\n")
    }

    fn found(&mut self, sql: &str, q: &str, code: bool) -> Res<Vec<Found>> {
        Ok(self
            .rows(sql, &[q])?
            .into_iter()
            .filter_map(|r| {
                let (folder, kind) = folder_of(&r[2]).or(match r[2].as_str() {
                    "EVENT" => Some(("events", ObjKind::Job)),
                    _ => None,
                })?;
                let lines = if code { lines_with(r.get(3).map_or("", |s| s.as_str()), q, 3) } else { Vec::new() };
                Some(Found { path: vec![r[0].clone(), folder.into(), r[1].clone()], kind, schema: r[0].clone(), name: r[1].clone(), lines })
            })
            .collect())
    }
}

/// The user's own password changed; an expired one lets in for just that.
pub fn renew(spec: &Spec, old: &str, new: &str) -> Res<()> {
    // (Such a session takes no other statement: none at its start, no
    // asking for the server's packet size.)
    let b = My::builder(spec, old).init(Vec::<String>::new()).max_allowed_packet(Some(4 << 20)).additional_capabilities(mysql::consts::CapabilityFlags::CLIENT_CAN_HANDLE_EXPIRED_PASSWORDS);
    let (mut conn, _) = My::link(spec, b)?;
    let set = format!("ALTER USER USER() IDENTIFIED BY {}", literal(new));
    match conn.query_drop(&set) {
        // The server wants the old one said too.
        Err(mysql::Error::MySqlError(e)) if e.code == 3892 => conn.query_drop(format!("{set} REPLACE {}", literal(old))),
        // MariaDB.
        Err(mysql::Error::MySqlError(e)) if e.code == 1064 => conn.query_drop(format!("SET PASSWORD = PASSWORD({})", literal(new))),
        r => r,
    }
    .map_err(fail)
}

impl Session for My {
    fn run(&mut self, sql: &str, fetch: &mut Fetch, notes: &mut dyn FnMut(String)) -> Res<Outcome> {
        // (The plan's tree: MariaDB's EXPLAIN gives the table.)
        let tree = "EXPLAIN FORMAT=TREE ";
        let plain;
        let sql = if self.maria && sql.len() > tree.len() && sql[..tree.len()].eq_ignore_ascii_case(tree) {
            plain = format!("EXPLAIN {}", &sql[tree.len()..]);
            plain.as_str()
        } else {
            sql
        };
        let id = self.conn.connection_id();
        let opts = self.opts.clone();
        self.stop.store(false, std::sync::atomic::Ordering::SeqCst);
        let mut table: Option<Table> = None;
        let mut binary: Vec<bool> = Vec::new();
        let mut changed: Option<u64> = None;
        let mut cut = false;
        let mut stopped = false;
        let mut warnings = 0u16;
        let result: Result<(), mysql::Error> = (|| {
            let mut res = self.conn.query_iter(sql)?;
            // (A procedure's CALL may give several sets: the first with
            // rows is shown, the rest read past.)
            while let Some(set) = res.iter() {
                if table.is_some() || set.columns().as_ref().is_empty() {
                    let n = set.affected_rows();
                    warnings = warnings.saturating_add(set.warnings());
                    for r in set {
                        r?;
                    }
                    if table.is_none() {
                        changed = Some(changed.unwrap_or(0) + n);
                    }
                    continue;
                }
                let cols: Vec<Col> = set.columns().as_ref().iter().map(|c| Col { name: c.name_str().into_owned(), ty: type_name(c), numeric: false }).collect();
                binary = set.columns().as_ref().iter().map(|c| c.character_set() == 63 && !c.column_type().is_numeric_type()).collect();
                let mut t = Table { cols, ..Default::default() };
                let mut set = set;
                while let Some(r) = set.next() {
                    let r = match r {
                        Ok(r) => r,
                        // The KILL QUERY we sent once there were enough.
                        Err(e) if cut && code_of(&e) == Some(1317) => {
                            stopped = true;
                            break;
                        }
                        Err(e) => return Err(e),
                    };
                    if cut {
                        continue;
                    }
                    if !fetch.room(&mut t) {
                        // Enough: the server stops it (else the rest would
                        // be read through to drop the result).
                        cut = true;
                        kill_query(&opts, id);
                        continue;
                    }
                    t.rows.push((0..r.len()).map(|i| r.as_ref(i).and_then(|v| value(v, &t.cols[i].ty, binary[i]))).collect());
                }
                table = Some(t);
            }
            Ok(())
        })();
        // The KILL may come after the query ended: it's taken by a probe,
        // not by the next statement.
        if cut && !stopped {
            for _ in 0..3 {
                match self.conn.query_drop("DO 0") {
                    Err(e) if code_of(&e) == Some(1317) => {}
                    _ => break,
                }
            }
        }
        if let Err(e) = result {
            // Stopped by our KILL after the rows were taken: the rows stand.
            if !(cut && code_of(&e) == Some(1317)) {
                let mut f = fail(e);
                f.at = place_in(sql, &f.message);
                return Err(f);
            }
        }
        // (A set's own count is lost once its rows are read: the last's.)
        if !cut {
            warnings = warnings.max(self.conn.warnings());
        }
        if self.stop.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(Failure::new("ERROR 1317 (70100): Query execution was interrupted"));
        }
        if warnings > 0 {
            if let Ok(w) = self.rows("SHOW WARNINGS", &[]) {
                for r in w {
                    notes(format!("{} {}: {}", r.first().map_or("", |s| s.as_str()).to_uppercase(), r.get(1).map_or("", |s| s.as_str()), r.get(2).map_or("", |s| s.as_str())));
                }
            }
        }
        match table {
            Some(mut t) => {
                for c in t.cols.iter_mut() {
                    c.numeric = is_numeric_type(&c.ty) && c.ty != "year";
                }
                t.guess_numeric();
                Ok(Outcome::Rows(t))
            }
            None => Ok(Outcome::Done(changed.filter(|_| matches!(verb(sql).as_str(), "insert" | "update" | "delete" | "replace" | "load")))),
        }
    }

    fn children(&mut self, path: &[String]) -> Res<Vec<Obj>> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let leaf = |rows: Vec<Vec<String>>, kind: ObjKind, leaf: bool| rows.into_iter().map(|r| obj(r[0].clone(), kind, r.get(1).cloned().unwrap_or_default(), leaf)).collect::<Vec<_>>();
        Ok(match p.as_slice() {
            [] => leaf(
                self.rows(&format!("SELECT schema_name, '' FROM information_schema.schemata ORDER BY schema_name = database() DESC, schema_name IN ({}), schema_name", sys_list()), &[])?,
                ObjKind::Schema,
                false,
            ),
            [_] => ["tables", "views", "functions", "procedures", "triggers", "events"].iter().map(|f| folder(f)).collect(),
            [s, "tables"] => leaf(
                self.rows(
                    "SELECT table_name, CASE WHEN table_comment <> '' THEN table_comment WHEN table_rows IS NOT NULL THEN concat('~', table_rows, ' rows') ELSE '' END
                       FROM information_schema.tables WHERE table_schema = ? AND table_type IN ('BASE TABLE', 'SYSTEM VERSIONED') ORDER BY 1",
                    &[s],
                )?,
                ObjKind::Table,
                false,
            ),
            [s, "views"] => leaf(self.rows("SELECT table_name, '' FROM information_schema.views WHERE table_schema = ? ORDER BY 1", &[s])?, ObjKind::View, false),
            [s, f @ ("functions" | "procedures")] => {
                let (ty, kind) = if *f == "functions" { ("FUNCTION", ObjKind::Function) } else { ("PROCEDURE", ObjKind::Procedure) };
                leaf(self.rows("SELECT routine_name, coalesce(dtd_identifier, '') FROM information_schema.routines WHERE routine_schema = ? AND routine_type = ? ORDER BY 1", &[s, ty])?, kind, true)
            }
            [s, "triggers"] => leaf(self.rows("SELECT trigger_name, concat(action_timing, ' ', event_manipulation, ' ', event_object_table) FROM information_schema.triggers WHERE trigger_schema = ? ORDER BY 1", &[s])?, ObjKind::Trigger, true),
            [s, "events"] => leaf(
                self.rows("SELECT event_name, concat_ws(' ', status, coalesce(concat('every ', interval_value, ' ', interval_field), execute_at)) FROM information_schema.events WHERE event_schema = ? ORDER BY 1", &[s])?,
                ObjKind::Job,
                true,
            ),
            [_, "tables", _] => ["columns", "keys", "indexes", "triggers"].iter().map(|f| folder(f)).collect(),
            [s, _, t] | [s, _, t, "columns"] => leaf(
                self.rows(
                    "SELECT column_name, concat(column_type, CASE WHEN is_nullable = 'NO' THEN ' not null' ELSE '' END, CASE WHEN column_key = 'PRI' THEN ' pk' ELSE '' END)
                       FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position",
                    &[s, t],
                )?,
                ObjKind::Column,
                true,
            ),
            [s, _, t, "keys"] => leaf(
                self.rows(
                    "SELECT c.constraint_name, concat(c.constraint_type, ' (', group_concat(k.column_name ORDER BY k.ordinal_position SEPARATOR ', '), ')',
                            coalesce(concat(' → ', max(k.referenced_table_name), ' (', group_concat(k.referenced_column_name ORDER BY k.ordinal_position SEPARATOR ', '), ')'), ''))
                       FROM information_schema.table_constraints c
                       LEFT JOIN information_schema.key_column_usage k ON k.constraint_schema = c.constraint_schema AND k.table_name = c.table_name AND k.constraint_name = c.constraint_name
                      WHERE c.table_schema = ? AND c.table_name = ? GROUP BY c.constraint_name, c.constraint_type ORDER BY c.constraint_type = 'PRIMARY KEY' DESC, 1",
                    &[s, t],
                )?,
                ObjKind::Key,
                true,
            ),
            [s, _, t, "indexes"] => leaf(
                self.rows(
                    "SELECT index_name, concat(CASE WHEN non_unique = 0 THEN 'UNIQUE ' ELSE '' END, index_type, ' (', group_concat(coalesce(column_name, expression) ORDER BY seq_in_index SEPARATOR ', '), ')')
                       FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? GROUP BY index_name, non_unique, index_type ORDER BY index_name = 'PRIMARY' DESC, 1",
                    &[s, t],
                )
                .or_else(|_| {
                    // (MariaDB and MySQL 5.7: no expression column.)
                    self.rows(
                        "SELECT index_name, concat(CASE WHEN non_unique = 0 THEN 'UNIQUE ' ELSE '' END, index_type, ' (', group_concat(column_name ORDER BY seq_in_index SEPARATOR ', '), ')')
                           FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? GROUP BY index_name, non_unique, index_type ORDER BY index_name = 'PRIMARY' DESC, 1",
                        &[s, t],
                    )
                })?,
                ObjKind::Index,
                true,
            ),
            [s, _, t, "triggers"] => leaf(self.rows("SELECT trigger_name, concat(action_timing, ' ', event_manipulation) FROM information_schema.triggers WHERE trigger_schema = ? AND event_object_table = ? ORDER BY 1", &[s, t])?, ObjKind::Trigger, true),
            _ => Vec::new(),
        })
    }

    fn source_quick(&mut self, path: &[String], kind: ObjKind) -> Res<String> {
        // (A table being altered is locked till that's over.)
        self.conn.query_drop("SET @zapros_wait = @@SESSION.lock_wait_timeout, SESSION lock_wait_timeout = 2").ok();
        let r = self.source(path, kind);
        self.conn.query_drop("SET SESSION lock_wait_timeout = @zapros_wait").ok();
        r
    }

    fn source(&mut self, path: &[String], kind: ObjKind) -> Res<String> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        match (p.as_slice(), kind) {
            ([s, _, t, _, name], ObjKind::Index) => {
                let r = self.rows(
                    "SELECT max(non_unique), max(index_type), group_concat(concat('`', column_name, '`', CASE WHEN sub_part IS NOT NULL THEN concat('(', sub_part, ')') ELSE '' END, CASE WHEN collation = 'D' THEN ' DESC' ELSE '' END) ORDER BY seq_in_index SEPARATOR ', ')
                       FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? AND index_name = ?",
                    &[s, t, name],
                )?;
                let r = r.first().ok_or_else(|| Failure::new("no such index"))?;
                let rel = format!("{}.{}", ident(s), ident(t));
                if *name == "PRIMARY" {
                    return Ok(format!("ALTER TABLE {rel} ADD PRIMARY KEY ({});\n", r[2]));
                }
                let how = match r[1].as_str() {
                    "FULLTEXT" => "FULLTEXT ",
                    "SPATIAL" => "SPATIAL ",
                    _ if r[0] == "0" => "UNIQUE ",
                    _ => "",
                };
                Ok(format!("CREATE {how}INDEX {} ON {rel} ({});\n", ident(name), r[2]))
            }
            ([s, _, _, _, name], ObjKind::Trigger) => self.show_create("TRIGGER", s, name, 2),
            ([s, _, t, _, ..], _) => self.show_create("TABLE", s, t, 1),
            ([s, _, name], ObjKind::Table) => self.show_create("TABLE", s, name, 1),
            ([s, _, name], ObjKind::View) => self.show_create("VIEW", s, name, 1),
            ([s, _, name], ObjKind::Function) => self.show_create("FUNCTION", s, name, 2),
            ([s, _, name], ObjKind::Procedure) => self.show_create("PROCEDURE", s, name, 2),
            ([s, _, name], ObjKind::Trigger) => self.show_create("TRIGGER", s, name, 2),
            ([s, _, name], ObjKind::Job) => self.show_create("EVENT", s, name, 3),
            _ => Err(Failure::new("nothing to show")),
        }
    }

    fn describe(&mut self, path: &[String], kind: ObjKind) -> Res<crate::design::ObjDef> {
        use crate::design::{Column, IndexDef, ObjDef, TableDef};
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let ([s, "tables", t], ObjKind::Table) = (p.as_slice(), kind) else {
            return Err(Failure::new(crate::i18n::t("Конструктор для этого объекта здесь не поддерживается", "No designer for this object here")));
        };
        let cols = self.rows(
            "SELECT column_name, column_type, is_nullable, coalesce(column_default, ''), column_comment, column_key, extra, data_type
               FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position",
            &[s, t],
        )?;
        let cols = cols
            .into_iter()
            .map(|r| {
                // Defaults as they'd be written: strings quoted, expressions as they are.
                let textual = matches!(r[7].as_str(), "char" | "varchar" | "text" | "tinytext" | "mediumtext" | "longtext" | "enum" | "set" | "date" | "datetime" | "time" | "binary" | "varbinary");
                let default = if r[3].is_empty() && r[2] == "YES" {
                    String::new()
                } else if r[6].contains("DEFAULT_GENERATED") || !textual || r[3].eq_ignore_ascii_case("CURRENT_TIMESTAMP") {
                    r[3].clone()
                } else {
                    literal(&r[3])
                };
                let mut ty = r[1].clone();
                if r[6].contains("auto_increment") {
                    ty += " AUTO_INCREMENT";
                }
                Column { name: r[0].clone(), ty, nullable: r[2] == "YES", default, comment: r[4].clone(), pk: r[5] == "PRI" }
            })
            .collect();
        let comment = self.one("SELECT table_comment FROM information_schema.tables WHERE table_schema = ? AND table_name = ?", &[s, t])?;
        let info = self
            .rows(
                "SELECT c.constraint_name, concat(c.constraint_type, ' (', group_concat(k.column_name ORDER BY k.ordinal_position SEPARATOR ', '), ')',
                        coalesce(concat(' REFERENCES ', max(k.referenced_table_name), ' (', group_concat(k.referenced_column_name ORDER BY k.ordinal_position SEPARATOR ', '), ')'), ''))
                   FROM information_schema.table_constraints c
                   LEFT JOIN information_schema.key_column_usage k ON k.constraint_schema = c.constraint_schema AND k.table_name = c.table_name AND k.constraint_name = c.constraint_name
                  WHERE c.table_schema = ? AND c.table_name = ? GROUP BY c.constraint_name, c.constraint_type ORDER BY c.constraint_type = 'PRIMARY KEY' DESC, 1",
                &[s, t],
            )?
            .into_iter()
            .map(|r| (r[0].clone(), r[1].clone()))
            .collect();
        let indexes = self
            .rows(
                "SELECT index_name, group_concat(concat('`', column_name, '`', CASE WHEN collation = 'D' THEN ' DESC' ELSE '' END) ORDER BY seq_in_index SEPARATOR ', '), max(non_unique), max(index_type)
                   FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? GROUP BY index_name ORDER BY index_name = 'PRIMARY' DESC, 1",
                &[s, t],
            )?
            .into_iter()
            .map(|r| {
                let constraint = r[0] == "PRIMARY";
                IndexDef { name: r[0].clone(), cols: r[1].replace('`', ""), unique: r[2] == "0", method: r[3].clone(), filter: String::new(), constraint, ..Default::default() }
            })
            .collect();
        Ok(ObjDef::Table(TableDef { schema: s.to_string(), name: t.to_string(), cols, comment, info, indexes }))
    }

    fn locate(&mut self, schema: Option<&str>, name: &str, call: bool) -> Res<Option<(Vec<String>, ObjKind)>> {
        let s = schema.unwrap_or("");
        let rel = |me: &mut Self| -> Res<Option<(Vec<String>, ObjKind)>> {
            let r = me.rows(
                "SELECT table_schema, table_name, table_type FROM information_schema.tables
                  WHERE table_name = ? AND (table_schema = ? OR (? = '' AND table_schema = database())) LIMIT 1",
                &[name, s, s],
            )?;
            Ok(r.into_iter().next().map(|r| if r[2] == "VIEW" { (vec![r[0].clone(), "views".into(), r[1].clone()], ObjKind::View) } else { (vec![r[0].clone(), "tables".into(), r[1].clone()], ObjKind::Table) }))
        };
        let func = |me: &mut Self| -> Res<Option<(Vec<String>, ObjKind)>> {
            let r = me.rows("SELECT routine_schema, routine_name, routine_type FROM information_schema.routines WHERE routine_name = ? AND (routine_schema = ? OR (? = '' AND routine_schema = database())) LIMIT 1", &[name, s, s])?;
            Ok(r.into_iter().next().map(|r| if r[2] == "PROCEDURE" { (vec![r[0].clone(), "procedures".into(), r[1].clone()], ObjKind::Procedure) } else { (vec![r[0].clone(), "functions".into(), r[1].clone()], ObjKind::Function) }))
        };
        if call {
            if let Some(f) = func(self)? {
                return Ok(Some(f));
            }
            return rel(self);
        }
        if let Some(r) = rel(self)? {
            return Ok(Some(r));
        }
        func(self)
    }

    fn find_objects(&mut self, q: &str, shown: &SchemaFilter) -> Res<Vec<Found>> {
        let sys = sys_list();
        let max = super::FIND_MAX + 1;
        // (The likeliest first; the text's "?" is one: the rest by its place.)
        let tail = |schema: &str, name: &str| format!("{} ORDER BY char_length({name}) > {}, locate(lower({}), lower({name})) > 1, 1, 2 LIMIT {max}", super::shown_sql(schema, shown, literal), q.chars().count(), literal(&q.replace('?', "_")));
        let mut out = self.found(
            &format!("SELECT table_schema, table_name, CASE table_type WHEN 'VIEW' THEN 'VIEW' ELSE 'TABLE' END FROM information_schema.tables WHERE locate(lower(?), lower(table_name)) > 0 AND table_schema NOT IN ({sys}){}", tail("table_schema", "table_name")),
            q,
            false,
        )?;
        out.extend(self.found(&format!("SELECT routine_schema, routine_name, routine_type FROM information_schema.routines WHERE locate(lower(?), lower(routine_name)) > 0 AND routine_schema NOT IN ({sys}){}", tail("routine_schema", "routine_name")), q, false)?);
        out.extend(self.found(&format!("SELECT trigger_schema, trigger_name, 'TRIGGER' FROM information_schema.triggers WHERE locate(lower(?), lower(trigger_name)) > 0 AND trigger_schema NOT IN ({sys}){}", tail("trigger_schema", "trigger_name")), q, false)?);
        out.extend(self.found(&format!("SELECT event_schema, event_name, 'EVENT' FROM information_schema.events WHERE locate(lower(?), lower(event_name)) > 0 AND event_schema NOT IN ({sys}){}", tail("event_schema", "event_name")), q, false)?);
        Ok(out)
    }

    fn search_code(&mut self, q: &str) -> Res<Vec<Found>> {
        let sys = sys_list();
        let mut out = self.found(
            &format!("SELECT routine_schema, routine_name, routine_type, routine_definition FROM information_schema.routines WHERE locate(lower(?), lower(routine_definition)) > 0 AND routine_schema NOT IN ({sys}) ORDER BY 1, 2 LIMIT 200"),
            q,
            true,
        )?;
        out.extend(self.found(&format!("SELECT table_schema, table_name, 'VIEW', view_definition FROM information_schema.views WHERE locate(lower(?), lower(view_definition)) > 0 AND table_schema NOT IN ({sys}) ORDER BY 1, 2 LIMIT 200"), q, true)?);
        out.extend(self.found(&format!("SELECT trigger_schema, trigger_name, 'TRIGGER', action_statement FROM information_schema.triggers WHERE locate(lower(?), lower(action_statement)) > 0 AND trigger_schema NOT IN ({sys}) ORDER BY 1, 2 LIMIT 100"), q, true)?);
        out.extend(self.found(&format!("SELECT event_schema, event_name, 'EVENT', event_definition FROM information_schema.events WHERE locate(lower(?), lower(event_definition)) > 0 AND event_schema NOT IN ({sys}) ORDER BY 1, 2 LIMIT 100"), q, true)?);
        Ok(out)
    }

    fn relations(&mut self, schemas: &[String]) -> Res<Vec<Relation>> {
        let current = self.one("SELECT coalesce(database(), '')", &[])?;
        let cond = if schemas.is_empty() { format!("c.table_schema NOT IN ({})", sys_list()) } else { format!("c.table_schema IN ({})", schemas.iter().map(|s| literal(s)).collect::<Vec<_>>().join(", ")) };
        let rows = self.rows(&format!("SELECT c.table_schema, c.table_name, c.column_name, c.column_type FROM information_schema.columns c WHERE {cond} ORDER BY 1, 2, c.ordinal_position"), &[])?;
        Ok(qualify(super::pg::group_relations(rows), &[current]))
    }

    fn partitions(&mut self, schema: Option<&str>, table: &str) -> Res<Vec<super::Part>> {
        let db = match schema {
            Some(s) => literal(s),
            None => "database()".to_string(),
        };
        let rows = self.rows(
            &format!(
                "SELECT partition_name, coalesce(subpartition_name, ''), coalesce(partition_description, '') FROM information_schema.partitions
                  WHERE table_schema = {db} AND table_name = {} AND partition_name IS NOT NULL ORDER BY partition_ordinal_position DESC, subpartition_ordinal_position DESC",
                literal(table)
            ),
            &[],
        )?;
        let mut out: Vec<super::Part> = Vec::new();
        for r in rows {
            let [p, sp, d] = <[String; 3]>::try_from(r).unwrap_or_default();
            if !out.iter().any(|x| !x.sub && x.name == p) {
                out.push(super::Part { name: p, sub: false, bound: d.clone() });
            }
            if !sp.is_empty() {
                out.push(super::Part { name: sp, sub: true, bound: d });
            }
        }
        // Partitions first, their subpartitions after.
        out.sort_by_key(|x| x.sub);
        Ok(out)
    }

    fn routines(&mut self) -> Res<Vec<Routine>> {
        let rows = self.rows(
            &format!(
                "SELECT r.routine_schema, r.routine_name, coalesce(p.parameter_name, ''), coalesce(p.dtd_identifier, ''), coalesce(p.parameter_mode, '')
                   FROM information_schema.routines r
                   LEFT JOIN information_schema.parameters p ON p.specific_schema = r.routine_schema AND p.specific_name = r.specific_name AND p.ordinal_position > 0
                  WHERE r.routine_schema NOT IN ({})
                  ORDER BY 1, 2, p.ordinal_position",
                sys_list()
            ),
            &[],
        )?;
        let mut out: Vec<Routine> = Vec::new();
        for r in rows {
            if out.last().is_none_or(|l| l.schema != r[0] || l.name != r[1]) {
                out.push(Routine { ret: String::new(), schema: r[0].clone(), package: String::new(), name: r[1].clone(), args: Vec::new() });
            }
            if !r[2].is_empty() {
                out.last_mut().unwrap().args.push(Arg { name: r[2].clone(), ty: r[3].clone(), mode: r[4].clone(), default: false });
            }
        }
        Ok(out)
    }

    fn about(&mut self, schema: &str, table: &str) -> Res<super::About> {
        let cols = self
            .rows(
                "SELECT column_name, column_type, is_nullable, coalesce(column_default, ''), column_comment, extra
                   FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position",
                &[schema, table],
            )?
            .into_iter()
            .map(|r| crate::design::Column { name: r[0].clone(), ty: if r[5].contains("auto_increment") { format!("{} AUTO_INCREMENT", r[1]) } else { r[1].clone() }, nullable: r[2] == "YES", default: r[3].clone(), comment: r[4].clone(), pk: false })
            .collect();
        let r = self
            .rows(
                "SELECT table_type, coalesce(table_rows, ''), coalesce(data_length + index_length, ''), coalesce(table_comment, ''),
                        (SELECT count(*) FROM information_schema.partitions p WHERE p.table_schema = t.table_schema AND p.table_name = t.table_name AND p.partition_name IS NOT NULL)
                   FROM information_schema.tables t WHERE table_schema = ? AND table_name = ?",
                &[schema, table],
            )?
            .into_iter()
            .next()
            .unwrap_or_else(|| vec![String::new(); 5]);
        let view = r[0].contains("VIEW");
        // (A view's comment is just "VIEW".)
        Ok(super::About { view, cols, comment: if view { String::new() } else { r[3].clone() }, rows: r[1].parse().ok(), exact: false, bytes: r[2].parse().ok(), parts: r[4].parse().unwrap_or(0), when: String::new() })
    }

    fn edit_target(&mut self, schema: Option<&str>, table: &str) -> Res<crate::edit::Target> {
        use crate::i18n::t;
        let db = match schema {
            Some(s) => s.to_string(),
            None => self.one("SELECT DATABASE()", &[])?,
        };
        let Some(r) = self.rows("SELECT table_schema, table_name, table_type FROM information_schema.tables WHERE table_schema = ? AND table_name = ? ORDER BY BINARY table_name = ? DESC LIMIT 1", &[&db, table, table])?.into_iter().next() else {
            return Err(Failure::new(format!("{}: {table}", t("Таблица не найдена (временные здесь не меняются)", "The table isn't found (temporary ones aren't changed here)"))));
        };
        if !r[2].contains("BASE TABLE") && !r[2].contains("SYSTEM VERSIONED") {
            return Err(Failure::new(format!("{table} — {}", t("не таблица (представление), её строки здесь не меняются", "isn't a table (a view): its rows aren't changed here"))));
        }
        // (A session told to only read, or a replica.)
        let ro = self.one("SELECT @@SESSION.transaction_read_only", &[]).or_else(|_| self.one("SELECT @@SESSION.tx_read_only", &[])).unwrap_or_default();
        if ro == "1" || self.one("SELECT @@GLOBAL.read_only", &[]).is_ok_and(|v| !matches!(v.as_str(), "0" | "OFF" | "")) {
            return Err(Failure::new(t("Сервер или сессия только для чтения — изменений не примет", "The server or the session is read-only: it takes no changes")));
        }
        let (db, name) = (r[0].clone(), r[1].clone());
        let cols = self
            .rows("SELECT column_name, column_type, is_nullable, column_default IS NOT NULL, extra, privileges FROM information_schema.columns WHERE table_schema = ? AND table_name = ? ORDER BY ordinal_position", &[&db, &name])?
            .into_iter()
            .map(|c| {
                let extra = c[4].to_lowercase();
                let free = !(extra.contains("virtual") || extra.contains("stored") || extra.contains("persistent") || extra.contains("generated always"));
                let auto = extra.contains("auto_increment");
                let may = |p: &str| c[5].split(',').any(|x| x.trim().eq_ignore_ascii_case(p));
                crate::edit::TCol { name: c[0].clone(), ty: c[1].clone(), nullable: c[2] == "YES", default: c[3] == "1" || extra.contains("default_generated") || !free, auto, ins: free && may("insert"), upd: free && may("update") }
            })
            .collect::<Vec<_>>();
        let mut keys: Vec<(String, Vec<String>, bool)> = Vec::new();
        for k in self.rows("SELECT index_name, coalesce(column_name, ''), nullable, coalesce(sub_part, '') FROM information_schema.statistics WHERE table_schema = ? AND table_name = ? AND non_unique = 0 ORDER BY index_name <> 'PRIMARY', index_name, seq_in_index", &[&db, &name])? {
            if keys.last().is_none_or(|x| x.0 != k[0]) {
                keys.push((k[0].clone(), Vec::new(), true));
            }
            let x = keys.last_mut().unwrap();
            x.2 &= !k[1].is_empty() && k[2] != "YES" && k[3].is_empty();
            x.1.push(k[1].clone());
        }
        let key = keys.into_iter().find(|k| k.2).map(|k| k.1).unwrap_or_default();
        // DELETE: for the user over everything, the database or the table
        // (with a role on it may come from there: the server tells).
        let who = "CONCAT('''', REPLACE(CURRENT_USER(), '@', '''@'''), '''')";
        let delete = self
            .one(
                &format!(
                    "SELECT (SELECT count(*) FROM information_schema.user_privileges WHERE grantee = {who} AND privilege_type = 'DELETE')
                          + (SELECT count(*) FROM information_schema.schema_privileges WHERE grantee = {who} AND privilege_type = 'DELETE' AND ? LIKE table_schema)
                          + (SELECT count(*) FROM information_schema.table_privileges WHERE grantee = {who} AND privilege_type = 'DELETE' AND table_schema = ? AND table_name = ?)"
                ),
                &[&db, &db, &name],
            )
            .map_or(true, |n| n != "0")
            || self.one("SELECT CURRENT_ROLE()", &[]).is_ok_and(|r| !r.is_empty() && r != "NONE");
        Ok(crate::edit::Target { schema: db, table: name, key, insert: cols.iter().any(|c| c.ins), update: cols.iter().any(|c| c.upd), delete, cols })
    }

    fn keys(&mut self) -> Res<Vec<Constraint>> {
        let rows = self.rows(
            &format!(
                "SELECT IF(k.constraint_name = 'PRIMARY', 'p', 'f'), k.table_schema, k.table_name, k.constraint_name, k.column_name,
                        coalesce(k.referenced_table_schema, ''), coalesce(k.referenced_table_name, ''), coalesce(k.referenced_column_name, '')
                   FROM information_schema.key_column_usage k
                  WHERE k.table_schema NOT IN ({}) AND (k.constraint_name = 'PRIMARY' OR k.referenced_table_name IS NOT NULL)
                  ORDER BY 2, 3, 4, k.ordinal_position",
                sys_list()
            ),
            &[],
        )?;
        Ok(super::group_keys(rows))
    }

    fn server_id(&mut self) -> Option<String> {
        Some(self.conn.connection_id().to_string())
    }

    fn kill(&mut self, id: &str) -> Res<()> {
        let id: u32 = id.parse().map_err(|_| Failure::new("bad connection id"))?;
        self.exec(&format!("KILL {id}"))
    }

    fn canceller(&self) -> Canceller {
        let (opts, id, stop) = (self.opts.clone(), self.conn.connection_id(), self.stop.clone());
        Arc::new(move || {
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            kill_query(&opts, id);
        })
    }

    fn password(&mut self) -> Res<crate::pw::Info> {
        let told = |s: String| crate::pw::Info { left: s.parse().ok(), known: true, term: false };
        if self.maria {
            // (11.5 and later show a user its own.)
            let r = self.rows("SELECT TIMESTAMPDIFF(SECOND, NOW(), PASSWORD_EXPIRATION_TIME) FROM information_schema.USERS WHERE REPLACE(USER, '\\'', '') = CURRENT_USER()", &[]);
            return Ok(r.ok().and_then(|r| r.into_iter().next()?.into_iter().next()).map(told).unwrap_or_default());
        }
        // (Days from the last change: in a table few may read.)
        let sql = "SELECT IF(COALESCE(password_lifetime, @@default_password_lifetime) = 0, NULL, TIMESTAMPDIFF(SECOND, NOW(), password_last_changed + INTERVAL COALESCE(password_lifetime, @@default_password_lifetime) DAY)) FROM mysql.user WHERE CONCAT(user, '@', host) = CURRENT_USER()";
        if let Ok(r) = self.rows(sql, &[]) {
            return Ok(r.into_iter().next().and_then(|r| r.into_iter().next()).map(told).unwrap_or_default());
        }
        // The rest see only whether it runs out at all.
        let made = self.one("SHOW CREATE USER CURRENT_USER()", &[])?.to_uppercase();
        let never = made.contains("PASSWORD EXPIRE NEVER") || made.contains("PASSWORD EXPIRE DEFAULT") && self.one("SELECT @@default_password_lifetime", &[])? == "0";
        Ok(crate::pw::Info { left: None, known: never, term: false })
    }
    fn version(&mut self) -> String {
        let v = self.one("SELECT version()", &[]).unwrap_or_default();
        let name = if v.to_lowercase().contains("mariadb") { "MariaDB" } else { "MySQL" };
        format!("{name} {}", v.split('-').next().unwrap_or(&v))
    }

    fn ping(&mut self) -> bool {
        self.conn.ping().is_ok()
    }

    fn tx_after(&mut self, sql: &str, ok: bool) {
        if !ok {
            return;
        }
        match tx_stmt(sql) {
            TxStmt::End => self.dirty = false,
            TxStmt::Begin => {}
            _ if implicit_commit(sql) => self.dirty = false,
            _ if !returns_rows(sql) && !matches!(verb(sql).as_str(), "set" | "use" | "do" | "savepoint" | "release") => self.dirty = true,
            _ if verb(sql) == "call" => self.dirty = true,
            _ => {}
        }
    }

    fn set_auto(&mut self, on: bool) {
        // (Turned on, the server commits what's open.)
        if self.exec(if on { "SET autocommit = 1" } else { "SET autocommit = 0" }).is_ok() {
            self.auto = on;
            if on {
                self.dirty = false;
            }
        }
    }

    fn finish(&mut self, commit: bool) -> Res<()> {
        self.exec(if commit { "COMMIT" } else { "ROLLBACK" })?;
        self.dirty = false;
        Ok(())
    }

    fn pending(&mut self) -> bool {
        // (By what ran: InnoDB's own list lags by up to 0.1 s. A CALL
        // counts as a change: what it did isn't known.)
        !self.auto && self.dirty
    }
}

/// Stops the query connection `id` runs (from a connection of its own).
fn kill_query(opts: &Opts, id: u32) {
    let o: Opts = OptsBuilder::from_opts(opts.clone()).tcp_connect_timeout(Some(std::time::Duration::from_secs(5))).init(Vec::<String>::new()).into();
    if let Ok(mut c) = Conn::new(o) {
        c.query_drop(format!("KILL QUERY {id}")).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binds_and_quotes() {
        assert_eq!(bind("a = ? and b = ?", &["x'y", "c\\d"]), "a = 'x''y' and b = 'c\\\\d'");
        assert_eq!(ident("a`b"), "`a``b`");
        assert!(implicit_commit("create table t (a int)"));
        assert!(!implicit_commit("create temporary table t (a int)"));
        assert!(!implicit_commit("insert into t values (1)"));
        assert_eq!(binary_text(&[0, 1], "bit"), "1");
        assert_eq!(binary_text(&[0xde, 0xad], "blob"), "0xDEAD");
        assert_eq!(binary_text(b"hi", "blob"), "hi");
    }
}
