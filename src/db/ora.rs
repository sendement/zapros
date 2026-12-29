//! Oracle through ODPI-C (the `oracle` crate): needs Oracle Instant Client
//! (libclntsh.so) at run time only. DBMS_OUTPUT is on and read after each
//! statement; break_execution stops a running one.

use std::sync::Arc;

use oracle::{Connection, Connector, StatementType};

use super::*;

pub struct Ora {
    conn: Arc<Connection>,
    meta_ready: bool,
    /// The row the last INSERT made.
    rowid: Option<String>,
    /// Commit after each statement (ODPI's own autocommit stays off: the
    /// connection is shared with the canceller and can't be changed).
    auto: bool,
}

fn fail(e: oracle::Error) -> Failure {
    let message = e.to_string();
    let at = e.db_error().map(|d| d.offset() as usize).filter(|&o| o > 0);
    let lost = ["ORA-03113", "ORA-03114", "ORA-03135", "ORA-02396", "ORA-01012", "ORA-12170", "ORA-12541", "ORA-28547", "DPI-1010", "DPI-1080"].iter().any(|c| message.contains(c));
    Failure { message, at, lost }
}

/// "//host:port/service", or the field as written when there's no host
/// (a TNS alias or a full descriptor).
fn connect_string(spec: &Spec) -> String {
    if spec.host.trim().is_empty() {
        spec.database.clone()
    } else {
        let (host, port, service) = (spec.host.trim(), if spec.port == 0 { 1521 } else { spec.port }, spec.database.trim());
        // A plain service name: a descriptor with EXPIRE_TIME — the client
        // probes the link each minute (a firewall or a VPN won't drop it
        // idle under a long query, and a dead one is told, not waited on).
        if !service.is_empty() && service.chars().all(|c| c.is_alphanumeric() || "._-$#".contains(c)) {
            format!("(DESCRIPTION=(EXPIRE_TIME=1)(ADDRESS=(PROTOCOL=TCP)(HOST={host})(PORT={port}))(CONNECT_DATA=(SERVICE_NAME={service})))")
        } else {
            format!("//{host}:{port}/{service}")
        }
    }
}

/// The login as the settings say.
fn connector(spec: &Spec, password: &str) -> Connector {
    let mut c = Connector::new(spec.user.as_str(), password, connect_string(spec));
    let mut user = spec.user.trim().to_string();
    // "sys as sysdba"
    let up = user.to_uppercase();
    if let Some(name) = up.strip_suffix(" AS SYSDBA") {
        user = spec.user[..name.len()].to_string();
        c = Connector::new(user.as_str(), password, connect_string(spec));
        c.privilege(oracle::Privilege::Sysdba);
    }
    c
}

/// A new password given at the login: the only way past an expired one
/// (ORA-28001), good for any other too. It goes to the server encrypted,
/// in no statement.
pub fn renew(spec: &Spec, old: &str, new: &str) -> Res<()> {
    if let Err(message) = crate::drivers::init_oracle() {
        return Err(Failure::new(format!("{message}\n\n{}", crate::drivers::hint())));
    }
    connector(spec, old).new_password(new).connect().map(|_| ()).map_err(fail)
}

/// A script's text without the "/" (and blank lines) at its end.
pub fn strip_slash(text: &str) -> String {
    let mut t = text.trim_end();
    while let Some(rest) = t.strip_suffix('/').filter(|r| r.is_empty() || r.ends_with('\n')) {
        t = rest.trim_end();
    }
    t.to_string()
}

fn kind_folder(f: &str) -> Option<(&'static str, ObjKind)> {
    Some(match f {
        "functions" => ("FUNCTION", ObjKind::Function),
        "procedures" => ("PROCEDURE", ObjKind::Procedure),
        "packages" => ("PACKAGE", ObjKind::Package),
        "sequences" => ("SEQUENCE", ObjKind::Sequence),
        "triggers" => ("TRIGGER", ObjKind::Trigger),
        "types" => ("TYPE", ObjKind::Type),
        "synonyms" => ("SYNONYM", ObjKind::Synonym),
        _ => return None,
    })
}

impl Ora {

    /// An object's DDL from the ALL_ views (what DBMS_METADATA won't give
    /// for another schema without SELECT_CATALOG_ROLE); None: nothing seen.
    fn source_by_hand(&mut self, schema: &str, name: &str, kind: ObjKind) -> Res<Option<String>> {
        let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let one = |rows: Vec<Vec<String>>| rows.into_iter().next();
        let full = format!("{}.{}", q(schema), q(name));
        Ok(match kind {
            ObjKind::Function | ObjKind::Procedure | ObjKind::Package | ObjKind::Type | ObjKind::Trigger => {
                let rows = self.rows("SELECT type, text FROM all_source WHERE owner = :1 AND name = :2 ORDER BY DECODE(type, 'PACKAGE BODY', 1, 'TYPE BODY', 1, 0), line", &[&schema, &name])?;
                if rows.is_empty() {
                    return Ok(None);
                }
                // Each unit (a spec, a body) on its own, "/" between them.
                let mut units: Vec<(String, String)> = Vec::new();
                for r in rows {
                    match units.last_mut() {
                        Some(u) if u.0 == r[0] => u.1.push_str(&r[1]),
                        _ => units.push((r[0].clone(), r[1].clone())),
                    }
                }
                let parts: Vec<String> = units.into_iter().map(|(ty, text)| format!("CREATE OR REPLACE {}", qualify_unit(text.trim_end(), &ty, schema))).collect();
                Some(parts.join("\n/\n\n"))
            }
            ObjKind::View => one(self.rows("SELECT text FROM all_views WHERE owner = :1 AND view_name = :2", &[&schema, &name])?).map(|r| format!("CREATE OR REPLACE VIEW {full} AS\n{};", r[0].trim_end())),
            ObjKind::MatView => one(self.rows("SELECT query FROM all_mviews WHERE owner = :1 AND mview_name = :2", &[&schema, &name])?).map(|r| format!("CREATE MATERIALIZED VIEW {full} AS\n{};", r[0].trim_end())),
            ObjKind::Sequence => one(self.rows(
                "SELECT min_value, max_value, increment_by, last_number, cache_size, cycle_flag, order_flag FROM all_sequences WHERE sequence_owner = :1 AND sequence_name = :2",
                &[&schema, &name],
            )?)
            .map(|r| {
                let cache = if r[4] == "0" { "NOCACHE".to_string() } else { format!("CACHE {}", r[4]) };
                format!(
                    "CREATE SEQUENCE {full}\n  MINVALUE {} MAXVALUE {}\n  INCREMENT BY {} START WITH {}\n  {cache} {} {};",
                    r[0], r[1], r[2], r[3], if r[5] == "Y" { "CYCLE" } else { "NOCYCLE" }, if r[6] == "Y" { "ORDER" } else { "NOORDER" }
                )
            }),
            ObjKind::Synonym => one(self.rows("SELECT table_owner, table_name, db_link FROM all_synonyms WHERE owner = :1 AND synonym_name = :2", &[&schema, &name])?).map(|r| {
                let link = if r[2].is_empty() { String::new() } else { format!("@{}", r[2]) };
                let owner = if schema == "PUBLIC" { "PUBLIC SYNONYM ".to_string() } else { format!("SYNONYM {full}") };
                let owner = if schema == "PUBLIC" { format!("{owner}{}", q(name)) } else { owner };
                format!("CREATE OR REPLACE {owner} FOR {}.{}{link};", q(&r[0]), q(&r[1]))
            }),
            ObjKind::Table => {
                let def = match self.describe(&[schema.to_string(), "tables".into(), name.to_string()], ObjKind::Table)? {
                    crate::design::ObjDef::Table(t) => t,
                    _ => return Ok(None),
                };
                if def.cols.is_empty() {
                    return Ok(None);
                }
                let width = def.cols.iter().map(|c| q(&c.name).len()).max().unwrap_or(0);
                let mut lines: Vec<String> = def
                    .cols
                    .iter()
                    .map(|c| {
                        let mut l = format!("  {:width$} {}", q(&c.name), c.ty);
                        if !c.default.is_empty() {
                            l += &format!(" DEFAULT {}", c.default);
                        }
                        if !c.nullable {
                            l += " NOT NULL";
                        }
                        l
                    })
                    .collect();
                let pk: Vec<String> = def.cols.iter().filter(|c| c.pk).map(|c| q(&c.name)).collect();
                if !pk.is_empty() {
                    lines.push(format!("  PRIMARY KEY ({})", pk.join(", ")));
                }
                let mut out = format!("CREATE TABLE {full} (\n{}\n);", lines.join(",\n"));
                let lit = |s: &str| format!("'{}'", s.replace('\'', "''"));
                if !def.comment.is_empty() {
                    out += &format!("\n\nCOMMENT ON TABLE {full} IS {};", lit(&def.comment));
                }
                for c in def.cols.iter().filter(|c| !c.comment.is_empty()) {
                    out += &format!("\nCOMMENT ON COLUMN {full}.{} IS {};", q(&c.name), lit(&c.comment));
                }
                Some(out)
            }
            _ => None,
        })
    }
    pub fn open(spec: &Spec, password: &str) -> Res<Self> {
        if let Err(message) = crate::drivers::init_oracle() {
            return Err(Failure { message: format!("{message}\n\n{}", crate::drivers::hint()), at: None, lost: false });
        }
        let c = connector(spec, password);
        let mut conn = c.connect().map_err(|e| {
            let mut f = fail(e);
            if f.message.contains("DPI-1047") {
                f.message = format!("{}\n\n{}", f.message, crate::drivers::hint());
            }
            f
        })?;
        conn.set_autocommit(false);
        // NLS_LANG of its own: its language and territory for the session.
        // (Its charset aside: the client talks UTF-8, the server converts.)
        if let Some(n) = Nls::parse(&spec.nls_lang) {
            for sql in n.session() {
                conn.execute(&sql, &[]).map_err(|e| {
                    let mut f = fail(e);
                    f.message = format!("NLS_LANG «{}»: {}", spec.nls_lang.trim(), f.message);
                    f
                })?;
            }
        }
        conn.execute("BEGIN DBMS_OUTPUT.ENABLE(NULL); END;", &[]).ok();
        if spec.read_only {
            conn.execute("SET TRANSACTION READ ONLY", &[]).ok();
        }
        Ok(Self { conn: Arc::new(conn), meta_ready: false, rowid: None, auto: true })
    }

    fn rows(&self, sql: &str, params: &[&dyn oracle::sql_type::ToSql]) -> Res<Vec<Vec<String>>> {
        let rs = self.conn.query(sql, params).map_err(fail)?;
        let mut out = Vec::new();
        for r in rs {
            let r = r.map_err(fail)?;
            out.push((0..r.sql_values().len()).map(|i| r.get::<usize, Option<String>>(i).ok().flatten().unwrap_or_default()).collect());
        }
        Ok(out)
    }

    fn run_one(&mut self, sql: &str, fetch: &mut Fetch, notes: &mut dyn FnMut(String)) -> Res<Outcome> {
        let sql = tidy(sql);
        let mut st = self.conn.statement(&sql).fetch_array_size(500).build().map_err(fail)?;
        let r = if st.is_query() {
            let rs = st.query(&[]).map_err(fail)?;
            let cols: Vec<Col> = rs
                .column_info()
                .iter()
                .map(|c| {
                    let ty = c.oracle_type().to_string();
                    Col { name: c.name().to_string(), numeric: is_numeric_type(&ty), ty }
                })
                .collect();
            let mut t = Table { cols, ..Default::default() };
            for row in rs {
                if !fetch.room(&mut t) {
                    break;
                }
                let row = row.map_err(fail)?;
                t.rows.push(
                    (0..row.sql_values().len())
                        .map(|i| match row.get::<usize, Option<String>>(i) {
                            Ok(v) => v,
                            Err(_) => Some(format!("<{}>", row.column_info()[i].oracle_type())),
                        })
                        .collect(),
                );
            }
            Ok(Outcome::Rows(t))
        } else {
            st.execute(&[]).map_err(fail)?;
            let n = match st.statement_type() {
                StatementType::Insert | StatementType::Update | StatementType::Delete | StatementType::Merge => st.row_count().ok(),
                _ => None,
            };
            self.rowid = if st.statement_type() == StatementType::Insert { st.last_row_id().ok().flatten() } else { None };
            Ok(Outcome::Done(n))
        };
        self.output(notes);
        // CREATE PROCEDURE … with errors: Oracle only warns; show them.
        if r.is_ok() && matches!(st.statement_type(), StatementType::Create | StatementType::Alter) {
            if let Some((owner, ty, name)) = created_unit(&sql) {
                let q = "SELECT line || ':' || position || ' ' || text FROM all_errors WHERE attribute = 'ERROR' AND owner = NVL(:1, USER) AND type = :2 AND name = :3 ORDER BY sequence";
                if let Ok(errs) = self.rows(q, &[&owner, &ty, &name]) {
                    if !errs.is_empty() {
                        return Err(Failure::new(format!("{ty} {name}: compiled with errors\n{}", errs.into_iter().map(|e| e.join(" ")).collect::<Vec<_>>().join("\n"))));
                    }
                }
            }
        }
        r
    }

    fn output(&self, notes: &mut dyn FnMut(String)) {
        let Ok(mut st) = self.conn.statement("BEGIN DBMS_OUTPUT.GET_LINE(:1, :2); END;").build() else { return };
        for _ in 0..100_000 {
            if st.execute(&[&oracle::sql_type::OracleType::Varchar2(32767), &oracle::sql_type::OracleType::Number(0, 0)]).is_err() {
                return;
            }
            let status: i32 = st.bind_value(2).unwrap_or(1);
            if status != 0 {
                return;
            }
            let line: Option<String> = st.bind_value(1).unwrap_or(None);
            notes(line.unwrap_or_default());
        }
    }
}

/// What a CREATE makes: (owner, type as in ALL_ERRORS, name).
fn created_unit(sql: &str) -> Option<(Option<String>, String, String)> {
    use crate::sql::lex::{Tk, lex};
    let toks: Vec<_> = lex(sql, crate::sql::Dialect::Oracle).into_iter().filter(|t| !t.trivia()).collect();
    let w = |i: usize| toks.get(i).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    let mut i = 0;
    if !matches!(w(0).as_str(), "CREATE" | "ALTER") {
        return None;
    }
    i += 1;
    while matches!(w(i).as_str(), "OR" | "REPLACE" | "EDITIONABLE" | "NONEDITIONABLE") {
        i += 1;
    }
    let mut ty = w(i);
    if !matches!(ty.as_str(), "PROCEDURE" | "FUNCTION" | "PACKAGE" | "TRIGGER" | "TYPE" | "VIEW") {
        return None;
    }
    i += 1;
    if w(i) == "BODY" {
        ty += " BODY";
        i += 1;
    }
    let name = |t: &crate::sql::lex::Tok| if t.kind == Tk::Quoted { t.text(sql).trim_matches('"').to_string() } else { t.text(sql).to_ascii_uppercase() };
    let first = toks.get(i)?;
    if toks.get(i + 1).is_some_and(|t| t.kind == Tk::Dot) {
        Some((Some(name(first)), ty, name(toks.get(i + 2)?)))
    } else {
        Some((None, ty, name(first)))
    }
}

/// SQL ends without ";", PL/SQL keeps its END;.
fn tidy(sql: &str) -> String {
    let s = sql.trim();
    let s = s.strip_suffix('/').map(str::trim_end).unwrap_or(s);
    if crate::sql::is_plsql_block(s, crate::sql::Dialect::Oracle) { s.to_string() } else { s.trim_end_matches(';').trim_end().to_string() }
}

impl Session for Ora {
    fn run(&mut self, sql: &str, fetch: &mut Fetch, notes: &mut dyn FnMut(String)) -> Res<Outcome> {
        let r = self.run_one(sql, fetch, notes);
        if self.auto && r.is_ok() {
            self.conn.commit().map_err(fail)?;
        }
        r
    }

    fn set_auto(&mut self, on: bool) {
        if on && !self.auto {
            self.conn.commit().ok();
        }
        self.auto = on;
    }

    fn finish(&mut self, commit: bool) -> Res<()> {
        if commit { self.conn.commit() } else { self.conn.rollback() }.map_err(fail)
    }

    fn pending(&mut self) -> bool {
        self.rows("select dbms_transaction.local_transaction_id from dual", &[]).is_ok_and(|r| r.first().and_then(|r| r.first()).is_some_and(|v| !v.is_empty()))
    }

    fn children(&mut self, path: &[String]) -> Res<Vec<Obj>> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let list = |rows: Vec<Vec<String>>, kind: ObjKind, leaf: bool| rows.into_iter().map(|r| obj(r[0].clone(), kind, r.get(1).cloned().unwrap_or_default(), leaf)).collect::<Vec<_>>();
        Ok(match p.as_slice() {
            [] => list(
                self.rows("SELECT username, '' FROM all_users ORDER BY CASE WHEN username = USER THEN 0 ELSE 1 END, CASE WHEN oracle_maintained = 'Y' THEN 1 ELSE 0 END, username", &[])
                    .or_else(|_| self.rows("SELECT username, '' FROM all_users ORDER BY CASE WHEN username = USER THEN 0 ELSE 1 END, username", &[]))?,
                ObjKind::Schema,
                false,
            ),
            [_] => ["tables", "views", "matviews", "functions", "procedures", "packages", "sequences", "triggers", "types", "synonyms", "jobs"].iter().map(|f| folder(f)).collect(),
            [s, "tables"] => list(
                self.rows(
                    "SELECT t.table_name, NVL(c.comments, CASE WHEN t.num_rows IS NOT NULL THEN '~' || t.num_rows || ' rows' END) FROM all_tables t
                       LEFT JOIN all_tab_comments c ON c.owner = t.owner AND c.table_name = t.table_name
                      WHERE t.owner = :1 AND t.nested = 'NO' AND t.secondary = 'N' AND t.table_name NOT LIKE 'BIN$%' ORDER BY 1",
                    &[s],
                )?,
                ObjKind::Table,
                false,
            ),
            [s, "views"] => list(self.rows("SELECT view_name, '' FROM all_views WHERE owner = :1 ORDER BY 1", &[s])?, ObjKind::View, false),
            [s, "matviews"] => list(self.rows("SELECT mview_name, refresh_method || ' ' || refresh_mode FROM all_mviews WHERE owner = :1 ORDER BY 1", &[s])?, ObjKind::MatView, false),
            [s, "jobs"] => list(self.rows("SELECT job_name, enabled || ' · ' || state || ' · ' || repeat_interval FROM all_scheduler_jobs WHERE owner = :1 ORDER BY 1", &[s])?, ObjKind::Job, true),
            [s, f] => match kind_folder(f) {
                Some((ty, kind)) => list(self.rows("SELECT object_name, CASE WHEN status <> 'VALID' THEN status END FROM all_objects WHERE owner = :1 AND object_type = :2 ORDER BY 1", &[s, &ty])?, kind, true),
                None => Vec::new(),
            },
            [_, "tables", _] => ["columns", "keys", "indexes", "triggers"].iter().map(|f| folder(f)).collect(),
            [s, _, t] | [s, _, t, "columns"] => list(
                self.rows(
                    "SELECT column_name, data_type || CASE WHEN data_type IN ('VARCHAR2', 'CHAR', 'NVARCHAR2', 'RAW') THEN '(' || data_length || ')'
                            WHEN data_type = 'NUMBER' AND data_precision IS NOT NULL THEN '(' || data_precision || ',' || data_scale || ')' END
                            || CASE WHEN nullable = 'N' THEN ' not null' END
                       FROM all_tab_columns WHERE owner = :1 AND table_name = :2 ORDER BY column_id",
                    &[s, t],
                )?,
                ObjKind::Column,
                true,
            ),
            [s, _, t, "keys"] => list(
                self.rows("SELECT constraint_name, DECODE(constraint_type, 'P', 'primary key', 'U', 'unique', 'R', 'foreign key', 'C', 'check', constraint_type) FROM all_constraints WHERE owner = :1 AND table_name = :2 AND constraint_type IN ('P', 'U', 'R', 'C') AND NOT (constraint_type = 'C' AND constraint_name LIKE 'SYS_C%') ORDER BY 1", &[s, t])?,
                ObjKind::Key,
                true,
            ),
            [s, _, t, "indexes"] => list(self.rows("SELECT index_name, index_type || CASE WHEN uniqueness = 'UNIQUE' THEN ' unique' END FROM all_indexes WHERE table_owner = :1 AND table_name = :2 ORDER BY 1", &[s, t])?, ObjKind::Index, true),
            [s, _, t, "triggers"] => list(self.rows("SELECT trigger_name, trigger_type || ' ' || triggering_event FROM all_triggers WHERE table_owner = :1 AND table_name = :2 ORDER BY 1", &[s, t])?, ObjKind::Trigger, true),
            _ => Vec::new(),
        })
    }

    fn stamp(&mut self, path: &[String]) -> Option<String> {
        let (schema, name) = (path.first()?, path.last()?);
        let rows = self.rows("SELECT object_type, timestamp, TO_CHAR(last_ddl_time, 'YYYYMMDDHH24MISS') FROM all_objects WHERE owner = :1 AND object_name = :2 ORDER BY 1", &[schema, name]).ok()?;
        (!rows.is_empty()).then(|| rows.into_iter().map(|r| r.join(" ")).collect::<Vec<_>>().join("\n"))
    }

    fn source(&mut self, path: &[String], kind: ObjKind) -> Res<String> {
        if !self.meta_ready {
            self.conn
                .execute(
                    "BEGIN
                       DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'STORAGE', FALSE);
                       DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'SEGMENT_ATTRIBUTES', FALSE);
                       DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'SQLTERMINATOR', TRUE);
                       DBMS_METADATA.SET_TRANSFORM_PARAM(DBMS_METADATA.SESSION_TRANSFORM, 'PRETTY', TRUE);
                     END;",
                    &[],
                )
                .ok();
            self.meta_ready = true;
        }
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let (schema, name) = match p.as_slice() {
            [s, _, n] => (*s, *n),
            [s, _, _, _, n] => (*s, *n),
            _ => return Err(Failure::new("nothing to show")),
        };
        let ty = match kind {
            ObjKind::Table => "TABLE",
            ObjKind::View => "VIEW",
            ObjKind::MatView => "MATERIALIZED_VIEW",
            ObjKind::Function => "FUNCTION",
            ObjKind::Procedure => "PROCEDURE",
            ObjKind::Package => "PACKAGE",
            ObjKind::Sequence => "SEQUENCE",
            ObjKind::Trigger => "TRIGGER",
            ObjKind::Type => "TYPE",
            ObjKind::Synonym => "SYNONYM",
            ObjKind::Index => "INDEX",
            ObjKind::Job => "PROCOBJ",
            _ => return Err(Failure::new("nothing to show")),
        };
        let mut text = match self.rows("SELECT DBMS_METADATA.GET_DDL(:1, :2, :3) FROM dual", &[&ty, &name, &schema]) {
            Ok(r) => r.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default().trim().to_string(),
            // Another schema's object without SELECT_CATALOG_ROLE (ORA-31603
            // though the object's own grants let it be seen): put together
            // from what the dictionary's ALL_ views show.
            Err(e) => match self.source_by_hand(schema, name, kind) {
                Ok(Some(t)) => t,
                Ok(None) => return Err(e),
                Err(_) => return Err(e),
            },
        };
        // Letters lost: the source kept isn't in the database's encoding.
        // Put through a CLOB, "�" took quotes, spaces and line ends by it
        // too; ALL_SOURCE gives the code whole.
        if crate::sql::garble::lost(&text)
            && matches!(kind, ObjKind::Function | ObjKind::Procedure | ObjKind::Package | ObjKind::Trigger | ObjKind::Type)
            && let Ok(Some(t)) = self.source_by_hand(schema, name, kind)
        {
            text = t;
        }
        // Two PL/SQL units (a spec and its body): a "/" between them, for
        // running them as a script; none at the end (the last one runs to
        // the text's end).
        if matches!(kind, ObjKind::Function | ObjKind::Procedure | ObjKind::Package | ObjKind::Trigger | ObjKind::Type) {
            text = text.replace("\n  CREATE OR REPLACE", "\n/\n\nCREATE OR REPLACE");
            while text.contains("/\n/\n") {
                text = text.replace("/\n/\n", "/\n");
            }
        }
        Ok(strip_slash(&text) + "\n")
    }

    fn source_bytes(&mut self, path: &[String]) -> Res<[String; 2]> {
        let (Some(schema), Some(name)) = (path.first(), path.last()) else { return Err(Failure::new("nothing to show")) };
        let charset = self.rows("SELECT value FROM nls_database_parameters WHERE parameter = 'NLS_CHARACTERSET'", &[])?.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default();
        // (DUMP: the bytes as they are. Read as text they'd come changed,
        // and SUBSTRB puts spaces for a letter cut in two. 1200 of them take
        // 3600 characters of the 4000 there may be.)
        let rows = self.rows(
            "SELECT type, DUMP(text, 16, 1, 1200),
                    CASE WHEN LENGTHB(text) > 1200 THEN DUMP(text, 16, 1201, 1200) END,
                    CASE WHEN LENGTHB(text) > 2400 THEN DUMP(text, 16, 2401, 1200) END,
                    CASE WHEN LENGTHB(text) > 3600 THEN DUMP(text, 16, 3601, 1200) END
               FROM all_source WHERE owner = :1 AND name = :2 ORDER BY type, line",
            &[schema, name],
        )?;
        if rows.is_empty() {
            return Err(Failure::new(format!("ALL_SOURCE: {schema}.{name}?")));
        }
        let mut out = [String::new(), String::new()];
        let lines: Vec<(bool, Vec<u8>)> = rows.iter().map(|r| (r[0].ends_with(" BODY"), r[1..].iter().filter_map(|d| d.split_once(": ")).flat_map(|(_, b)| b.split(',').filter_map(|x| u8::from_str_radix(x.trim(), 16).ok())).collect())).collect();
        let page = crate::sql::garble::code_page(lines.iter().map(|(_, b)| b.as_slice()));
        for (body, bytes) in &lines {
            let Some(line) = crate::sql::garble::from_bytes(bytes, &charset, page) else {
                return Err(Failure::new(format!("NLS_CHARACTERSET = {charset}")));
            };
            let part = &mut out[*body as usize];
            part.push_str(line.trim_end_matches('\n'));
            part.push('\n');
        }
        Ok(out)
    }

    fn find_objects(&mut self, q: &str, shown: &SchemaFilter) -> Res<Vec<Found>> {
        let shown = super::shown_sql("owner", shown, |s| format!("'{}'", s.replace('\'', "''")));
        // (Cut after the ordering: ROWNUM beside the conditions takes
        // whichever rows come first.)
        let rows = self.rows(
            &format!("SELECT owner, object_name, object_type FROM (
             SELECT owner, object_name, object_type FROM all_objects
              WHERE INSTR(UPPER(object_name), UPPER(:1)) > 0
                AND object_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW', 'FUNCTION', 'PROCEDURE', 'PACKAGE', 'SEQUENCE', 'TRIGGER', 'TYPE', 'JOB', 'SYNONYM')
                AND owner IN (SELECT username FROM all_users WHERE oracle_maintained = 'N'){shown}
              ORDER BY CASE WHEN UPPER(object_name) = UPPER(:1) THEN 0 WHEN INSTR(UPPER(object_name), UPPER(:1)) = 1 THEN 1 ELSE 2 END, owner, object_name)
             WHERE ROWNUM <= {}", super::FIND_MAX + 1),
            &[&q],
        )?;
        Ok(rows
            .into_iter()
            .filter_map(|r| {
                let (folder, kind) = if r[2] == "SYNONYM" { ("synonyms", ObjKind::Synonym) } else { folder_of(&r[2])? };
                Some(Found { path: vec![r[0].clone(), folder.into(), r[1].clone()], kind, schema: r[0].clone(), name: r[1].clone(), lines: Vec::new() })
            })
            .collect())
    }

    fn search_code(&mut self, q: &str) -> Res<Vec<Found>> {
        let mut out: Vec<Found> = Vec::new();
        // PL/SQL: line by line in ALL_SOURCE (each unit once, its lines).
        let rows = self.rows(
            "SELECT owner, name, type, line, text FROM all_source
              WHERE INSTR(UPPER(text), UPPER(:1)) > 0
                AND owner IN (SELECT username FROM all_users WHERE oracle_maintained = 'N')
                AND ROWNUM <= 3000
              ORDER BY owner, name, type, line",
            &[&q],
        )?;
        for r in rows {
            let Some((folder, kind)) = folder_of(&r[2]) else { continue };
            let line = (r[3].parse().unwrap_or(0), around(r[4].trim(), q));
            match out.iter_mut().find(|f| f.schema == r[0] && f.name == r[1] && f.kind == kind) {
                Some(f) if f.lines.len() < 3 => f.lines.push(line),
                Some(_) => {}
                None => out.push(Found { path: vec![r[0].clone(), folder.into(), r[1].clone()], kind, schema: r[0].clone(), name: r[1].clone(), lines: vec![line] }),
            }
        }
        // Views (their first 4000 chars), jobs' actions.
        for r in self.rows("SELECT owner, view_name, text_vc FROM all_views WHERE INSTR(UPPER(text_vc), UPPER(:1)) > 0 AND owner IN (SELECT username FROM all_users WHERE oracle_maintained = 'N') AND ROWNUM <= 300", &[&q])? {
            out.push(Found { path: vec![r[0].clone(), "views".into(), r[1].clone()], kind: ObjKind::View, schema: r[0].clone(), name: r[1].clone(), lines: lines_with(&r[2], q, 3) });
        }
        for r in self.rows("SELECT owner, job_name, job_action FROM all_scheduler_jobs WHERE INSTR(UPPER(job_action), UPPER(:1)) > 0 AND owner IN (SELECT username FROM all_users WHERE oracle_maintained = 'N') AND ROWNUM <= 200", &[&q])? {
            out.push(Found { path: vec![r[0].clone(), "jobs".into(), r[1].clone()], kind: ObjKind::Job, schema: r[0].clone(), name: r[1].clone(), lines: lines_with(&r[2], q, 3) });
        }
        Ok(out)
    }

    fn locate(&mut self, schema: Option<&str>, name: &str, _call: bool) -> Res<Option<(Vec<String>, ObjKind)>> {
        let pick = |rows: Vec<Vec<String>>| -> Option<(Vec<String>, ObjKind)> {
            let r = rows.into_iter().next()?;
            let (folder, kind) = match r[2].as_str() {
                "TABLE" => ("tables", ObjKind::Table),
                "VIEW" => ("views", ObjKind::View),
                "MATERIALIZED VIEW" => ("matviews", ObjKind::MatView),
                "FUNCTION" => ("functions", ObjKind::Function),
                "PROCEDURE" => ("procedures", ObjKind::Procedure),
                "PACKAGE" | "PACKAGE BODY" => ("packages", ObjKind::Package),
                "SEQUENCE" => ("sequences", ObjKind::Sequence),
                "TRIGGER" => ("triggers", ObjKind::Trigger),
                "TYPE" | "TYPE BODY" => ("types", ObjKind::Type),
                "JOB" => ("jobs", ObjKind::Job),
                _ => return None,
            };
            Some((vec![r[0].clone(), folder.into(), r[1].clone()], kind))
        };
        let q = "SELECT owner, object_name, object_type FROM all_objects WHERE owner = NVL(:1, USER) AND object_name = :2
                  AND object_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW', 'FUNCTION', 'PROCEDURE', 'PACKAGE', 'SEQUENCE', 'TRIGGER', 'TYPE', 'JOB')
                  ORDER BY DECODE(object_type, 'TABLE', 0, 'MATERIALIZED VIEW', 1, 2)";
        let none: Option<&str> = None;
        if let Some(s) = schema {
            if let Some(f) = pick(self.rows(q, &[&s, &name])?) {
                return Ok(Some(f));
            }
            // pkg.member: the package (in the session's schema, or by a synonym).
            if let Some(f) = pick(self.rows(q, &[&none, &s])?) {
                return Ok(Some(f));
            }
            let syn = self.rows("SELECT table_owner, table_name FROM all_synonyms WHERE synonym_name = :1 AND owner IN (USER, 'PUBLIC') ORDER BY DECODE(owner, 'PUBLIC', 1, 0)", &[&s])?;
            if let Some(r) = syn.into_iter().next() {
                return Ok(pick(self.rows(q, &[&r[0], &r[1]])?));
            }
            return Ok(None);
        }
        if let Some(f) = pick(self.rows(q, &[&none, &name])?) {
            return Ok(Some(f));
        }
        let syn = self.rows("SELECT table_owner, table_name FROM all_synonyms WHERE synonym_name = :1 AND owner IN (USER, 'PUBLIC') ORDER BY DECODE(owner, 'PUBLIC', 1, 0)", &[&name])?;
        match syn.into_iter().next() {
            Some(r) => Ok(pick(self.rows(q, &[&r[0], &r[1]])?)),
            None => Ok(None),
        }
    }

    fn describe(&mut self, path: &[String], kind: ObjKind) -> Res<crate::design::ObjDef> {
        use crate::design::{Column, JobDef, ObjDef, TableDef};
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        match (p.as_slice(), kind) {
            ([s, "jobs", name], ObjKind::Job) => {
                let r = self.rows(
                    "SELECT job_name, NVL(repeat_interval, ''), NVL(job_action, NVL(program_name, '')), NVL(job_type, ''), enabled, NVL(comments, ''), state,
                            TO_CHAR(next_run_date, 'YYYY-MM-DD HH24:MI:SS'), TO_CHAR(last_start_date, 'YYYY-MM-DD HH24:MI:SS'), run_count, failure_count, NVL(schedule_name, '')
                       FROM all_scheduler_jobs WHERE owner = :1 AND job_name = :2",
                    &[s, name],
                )?;
                let r = r.into_iter().next().ok_or_else(|| Failure::new("no such job"))?;
                let t = crate::i18n::t;
                let mut info = vec![(t("состояние", "state").to_string(), r[6].clone()), (t("следующий запуск", "next run").to_string(), r[7].clone()), (t("последний запуск", "last run").to_string(), r[8].clone()), (t("запусков / сбоев", "runs / failures").to_string(), format!("{} / {}", r[9], r[10]))];
                if !r[11].is_empty() {
                    info.push((t("расписание (объект)", "schedule (object)").to_string(), r[11].clone()));
                }
                Ok(ObjDef::Job(JobDef { owner: s.to_string(), name: r[0].clone(), schedule: r[1].clone(), action: r[2].clone(), action_type: r[3].clone(), enabled: r[4] == "TRUE", comment: r[5].clone(), info, ..Default::default() }))
            }
            ([s, "tables", name], ObjKind::Table) => {
                let rows = self.rows(
                    "SELECT c.column_name,
                            CASE WHEN c.data_type IN ('VARCHAR2', 'NVARCHAR2', 'CHAR', 'NCHAR') THEN c.data_type || '(' || c.char_length || CASE WHEN c.char_used = 'C' AND c.data_type IN ('VARCHAR2', 'CHAR') THEN ' CHAR' END || ')'
                                 WHEN c.data_type = 'RAW' THEN 'RAW(' || c.data_length || ')'
                                 WHEN c.data_type = 'NUMBER' AND c.data_precision IS NOT NULL THEN 'NUMBER(' || c.data_precision || CASE WHEN c.data_scale <> 0 THEN ',' || c.data_scale END || ')'
                                 WHEN c.data_type = 'NUMBER' AND c.data_scale = 0 THEN 'INTEGER'
                                 ELSE c.data_type END,
                            c.nullable, c.data_default, NVL(m.comments, ''),
                            CASE WHEN EXISTS (SELECT 1 FROM all_constraints k JOIN all_cons_columns kc ON kc.owner = k.owner AND kc.constraint_name = k.constraint_name
                                               WHERE k.owner = c.owner AND k.table_name = c.table_name AND k.constraint_type = 'P' AND kc.column_name = c.column_name) THEN 'Y' ELSE 'N' END
                       FROM all_tab_columns c LEFT JOIN all_col_comments m ON m.owner = c.owner AND m.table_name = c.table_name AND m.column_name = c.column_name
                      WHERE c.owner = :1 AND c.table_name = :2 ORDER BY c.column_id",
                    &[s, name],
                )?;
                let cols = rows.into_iter().map(|r| Column { name: r[0].clone(), ty: r[1].clone(), nullable: r[2] == "Y", default: r[3].trim().to_string(), comment: r[4].clone(), pk: r[5] == "Y" }).collect();
                let comment = self.rows("SELECT NVL(comments, '') FROM all_tab_comments WHERE owner = :1 AND table_name = :2", &[s, name])?.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default();
                let info = self
                    .rows(
                        "SELECT constraint_name, DECODE(constraint_type, 'P', 'PRIMARY KEY', 'U', 'UNIQUE', 'R', 'FOREIGN KEY', 'C', 'CHECK', constraint_type) FROM all_constraints
                          WHERE owner = :1 AND table_name = :2 AND constraint_type IN ('P', 'U', 'R') ORDER BY DECODE(constraint_type, 'P', 0, 1), 1",
                        &[s, name],
                    )?
                    .into_iter()
                    .map(|r| (r[0].clone(), r[1].clone()))
                    .collect();
                let list = self.rows(
                    "SELECT i.index_name, i.uniqueness, i.index_type,
                            CASE WHEN EXISTS (SELECT 1 FROM all_constraints k WHERE k.owner = i.table_owner AND k.table_name = i.table_name AND k.index_name = i.index_name AND k.constraint_type IN ('P', 'U')) THEN 'Y' ELSE 'N' END
                       FROM all_indexes i WHERE i.table_owner = :1 AND i.table_name = :2 AND i.index_type NOT IN ('LOB', 'IOT - TOP', 'CLUSTER')
                      ORDER BY 4 DESC, 1",
                    &[s, name],
                )?;
                let ixcols = self.rows("SELECT index_name, column_name, descend, column_position FROM all_ind_columns WHERE table_owner = :1 AND table_name = :2 ORDER BY index_name, column_position", &[s, name])?;
                let exprs = self.rows("SELECT index_name, column_position, column_expression FROM all_ind_expressions WHERE table_owner = :1 AND table_name = :2", &[s, name])?;
                let indexes = list
                    .into_iter()
                    .map(|r| {
                        let on: Vec<String> = ixcols
                            .iter()
                            .filter(|c| c[0] == r[0])
                            .map(|c| {
                                let e = exprs.iter().find(|e| e[0] == r[0] && e[1] == c[3]).map(|e| e[2].trim().to_string());
                                let what = e.unwrap_or_else(|| crate::sql::complete::quote(&c[1], crate::sql::Dialect::Oracle));
                                if c[2] == "DESC" { format!("{what} DESC") } else { what }
                            })
                            .collect();
                        let method = if r[2].contains("BITMAP") { "BITMAP" } else { "NORMAL" };
                        crate::design::IndexDef { name: r[0].clone(), cols: on.join(", "), unique: r[1] == "UNIQUE", method: method.into(), constraint: r[3] == "Y", ..Default::default() }
                    })
                    .collect();
                Ok(ObjDef::Table(TableDef { schema: s.to_string(), name: name.to_string(), cols, comment, info, indexes }))
            }
            _ => Err(Failure::new(crate::i18n::t("Конструктор для этого объекта здесь не поддерживается", "No designer for this object here"))),
        }
    }

    fn relations(&mut self, schemas: &[String]) -> Res<Vec<Relation>> {
        let mut out = Vec::new();
        let me = self.rows("SELECT USER FROM dual", &[])?.remove(0).remove(0);
        // None asked for: the user's own and what others (not Oracle's own
        // schemas) let it see.
        let list: Vec<String> = if schemas.is_empty() {
            let mut l = vec![me.clone()];
            let others = self.rows(
                "SELECT DISTINCT t.owner FROM all_tables t JOIN all_users u ON u.username = t.owner
                  WHERE u.oracle_maintained = 'N' AND t.owner <> USER ORDER BY 1",
                &[],
            )?;
            l.extend(others.into_iter().filter_map(|r| r.into_iter().next()));
            l
        } else {
            schemas.to_vec()
        };
        for s in list {
            let rows = self.rows("SELECT owner, table_name, column_name, data_type FROM all_tab_columns WHERE owner = :1 AND table_name NOT LIKE 'BIN$%' ORDER BY table_name, column_id", &[&s])?;
            out.extend(super::pg::group_relations(rows));
        }
        Ok(qualify(out, &[me]))
    }

    fn partitions(&mut self, schema: Option<&str>, table: &str) -> Res<Vec<super::Part>> {
        let owner = match schema {
            Some(s) => s.to_string(),
            None => self.rows("SELECT USER FROM dual", &[])?.remove(0).remove(0),
        };
        let mut out = Vec::new();
        for (sql, sub) in [
            ("SELECT partition_name, high_value FROM all_tab_partitions WHERE table_owner = :1 AND table_name = :2 ORDER BY partition_position DESC", false),
            ("SELECT subpartition_name, high_value FROM all_tab_subpartitions WHERE table_owner = :1 AND table_name = :2 ORDER BY partition_name DESC, subpartition_position DESC", true),
        ] {
            for r in self.rows(sql, &[&owner, &table])? {
                let mut r = r.into_iter();
                out.push(super::Part { name: r.next().unwrap_or_default(), sub, bound: short_bound(&r.next().unwrap_or_default()) });
            }
        }
        Ok(out)
    }

    fn about(&mut self, schema: &str, table: &str) -> Res<super::About> {
        let cols = self
            .rows(
                "SELECT c.column_name,
                        CASE WHEN c.data_type IN ('VARCHAR2', 'NVARCHAR2', 'CHAR', 'NCHAR') THEN c.data_type || '(' || c.char_length || CASE WHEN c.char_used = 'C' AND c.data_type IN ('VARCHAR2', 'CHAR') THEN ' CHAR' END || ')'
                             WHEN c.data_type = 'RAW' THEN 'RAW(' || c.data_length || ')'
                             WHEN c.data_type = 'NUMBER' AND c.data_precision IS NOT NULL THEN 'NUMBER(' || c.data_precision || CASE WHEN c.data_scale <> 0 THEN ',' || c.data_scale END || ')'
                             WHEN c.data_type = 'NUMBER' AND c.data_scale = 0 THEN 'INTEGER'
                             ELSE c.data_type END,
                        c.nullable, c.data_default, NVL(m.comments, '')
                   FROM all_tab_columns c LEFT JOIN all_col_comments m ON m.owner = c.owner AND m.table_name = c.table_name AND m.column_name = c.column_name
                  WHERE c.owner = :1 AND c.table_name = :2 ORDER BY c.column_id",
                &[&schema, &table],
            )?
            .into_iter()
            .map(|r| crate::design::Column { name: r[0].clone(), ty: r[1].clone(), nullable: r[2] == "Y", default: r[3].trim().to_string(), comment: r[4].clone(), pk: false })
            .collect();
        let first = |v: Vec<Vec<String>>| v.into_iter().next();
        let comment = first(self.rows("SELECT NVL(comments, '') FROM all_tab_comments WHERE owner = :1 AND table_name = :2", &[&schema, &table]).unwrap_or_default()).map(|r| r[0].clone()).unwrap_or_default();
        let mut a = super::About { view: true, cols, comment, ..Default::default() };
        // (The statistics' blocks: another's segments aren't shown.)
        if let Some(r) = first(self.rows("SELECT TO_CHAR(num_rows), TO_CHAR(blocks * 8192), TO_CHAR(last_analyzed, 'YYYY-MM-DD'), partitioned FROM all_tables WHERE owner = :1 AND table_name = :2", &[&schema, &table])?) {
            a.view = false;
            a.rows = r[0].parse().ok();
            a.bytes = r[1].parse().ok();
            a.when = r[2].clone();
            if r[3] == "YES" {
                a.parts = first(self.rows("SELECT TO_CHAR(COUNT(*)) FROM all_tab_partitions WHERE table_owner = :1 AND table_name = :2", &[&schema, &table]).unwrap_or_default()).and_then(|r| r[0].parse().ok()).unwrap_or(0);
            }
            if let Some(b) = first(self.rows("SELECT TO_CHAR(SUM(bytes)) FROM user_segments WHERE segment_name = :2 AND USER = :1", &[&table, &schema]).unwrap_or_default()).and_then(|r| r[0].parse().ok()) {
                a.bytes = Some(b);
            }
        }
        Ok(a)
    }

    fn last_rowid(&mut self) -> Option<String> {
        self.rowid.clone()
    }

    fn edit_target(&mut self, schema: Option<&str>, table: &str) -> Res<crate::edit::Target> {
        use crate::i18n::t;
        let role = self.rows("SELECT SYS_CONTEXT('USERENV', 'DATABASE_ROLE') FROM dual", &[]).ok().and_then(|r| r.into_iter().next()).map(|r| r[0].clone()).unwrap_or_default();
        if role.contains("STANDBY") {
            return Err(Failure::new(t("База только для чтения (резервная)", "The database is read-only (a standby)")));
        }
        let me = self.rows("SELECT SYS_CONTEXT('USERENV', 'CURRENT_SCHEMA'), USER FROM dual", &[])?.into_iter().next().unwrap_or_else(|| vec![String::new(); 2]);
        let mut at = (schema.map_or(me[0].clone(), str::to_string), table.to_string());
        let mut public = schema.is_none();
        let mut kind = String::new();
        // (A synonym may lead to another.)
        for _ in 0..5 {
            let kinds = self.rows("SELECT object_type FROM all_objects WHERE owner = :1 AND object_name = :2 AND object_type IN ('TABLE', 'VIEW', 'MATERIALIZED VIEW', 'SYNONYM') ORDER BY DECODE(object_type, 'MATERIALIZED VIEW', 0, 1)", &[&at.0, &at.1])?;
            kind = kinds.first().map(|r| r[0].clone()).unwrap_or_default();
            let owner = match kind.as_str() {
                "SYNONYM" => at.0.clone(),
                "" if public => "PUBLIC".to_string(),
                _ => break,
            };
            public = false;
            let Some(s) = self.rows("SELECT table_owner, table_name, db_link FROM all_synonyms WHERE owner = :1 AND synonym_name = :2", &[&owner, &at.1])?.into_iter().next() else { break };
            if !s[2].is_empty() {
                return Err(Failure::new(t("Таблица на другом сервере (DB link) — здесь её строки не меняются", "The table's on another server (a DB link): its rows aren't changed here")));
            }
            at = (s[0].clone(), s[1].clone());
        }
        match kind.as_str() {
            "TABLE" => {}
            "" | "SYNONYM" => return Err(Failure::new(format!("{}: {table}", t("Таблица не найдена", "The table isn't found")))),
            _ => return Err(Failure::new(format!("{table} — {}", t("не таблица (представление), её строки здесь не меняются", "isn't a table (a view): its rows aren't changed here")))),
        }
        let (owner, name) = at;
        // Rights: its owner's, ANY, granted to the user, a role or all.
        let mine = owner == me[1];
        let mut rights: Vec<String> = Vec::new();
        let mut by_col: Vec<Vec<String>> = Vec::new();
        if !mine {
            let who = "(grantee IN (USER, 'PUBLIC') OR grantee IN (SELECT role FROM session_roles))";
            rights.extend(self.rows(&format!("SELECT DISTINCT privilege FROM all_tab_privs WHERE table_schema = :1 AND table_name = :2 AND {who}"), &[&owner, &name])?.into_iter().map(|r| r[0].clone()));
            rights.extend(self.rows("SELECT REPLACE(privilege, ' ANY TABLE') FROM session_privs WHERE privilege IN ('INSERT ANY TABLE', 'UPDATE ANY TABLE', 'DELETE ANY TABLE')", &[])?.into_iter().filter(|_| owner != "SYS").map(|r| r[0].clone()));
            // (From 23 on: over a whole schema.)
            rights.extend(self.rows("SELECT REPLACE(privilege, ' ANY TABLE') FROM session_schema_privs WHERE schema = :1 AND privilege IN ('INSERT ANY TABLE', 'UPDATE ANY TABLE', 'DELETE ANY TABLE')", &[&owner]).unwrap_or_default().into_iter().map(|r| r[0].clone()));
            by_col = self.rows(&format!("SELECT column_name, privilege FROM all_col_privs WHERE table_schema = :1 AND table_name = :2 AND {who}"), &[&owner, &name]).unwrap_or_default();
        }
        let may = |p: &str| mine || rights.iter().any(|r| r == p);
        let cols = self
            .rows(
                "SELECT c.column_name, c.data_type || CASE WHEN c.data_type IN ('VARCHAR2', 'CHAR', 'NVARCHAR2', 'NCHAR') THEN '(' || c.char_length || ')' WHEN c.data_type = 'RAW' THEN '(' || c.data_length || ')'
                             WHEN c.data_type = 'NUMBER' AND c.data_precision IS NOT NULL THEN '(' || c.data_precision || ',' || c.data_scale || ')' END,
                        c.nullable, CASE WHEN c.data_default IS NOT NULL THEN 1 ELSE 0 END, c.virtual_column, NVL(i.generation_type, ' ')
                   FROM (SELECT owner, table_name, column_name, data_type, char_length, data_length, data_precision, data_scale, nullable, default_length AS data_default, virtual_column, column_id FROM all_tab_cols WHERE hidden_column = 'NO') c
                   LEFT JOIN all_tab_identity_cols i ON i.owner = c.owner AND i.table_name = c.table_name AND i.column_name = c.column_name
                  WHERE c.owner = :1 AND c.table_name = :2 ORDER BY c.column_id",
                &[&owner, &name],
            )?
            .into_iter()
            .map(|c| {
                let free = c[4] != "YES" && c[5] != "ALWAYS";
                let one = |p: &str| may(p) || by_col.iter().any(|r| r[0] == c[0] && r[1] == p);
                let auto = !c[5].trim().is_empty();
                crate::edit::TCol { name: c[0].clone(), ty: c[1].clone(), nullable: c[2] == "Y", default: c[3] == "1" || !free, auto, ins: free && one("INSERT"), upd: free && one("UPDATE") }
            })
            .collect::<Vec<_>>();
        let mut keys: Vec<(String, Vec<String>)> = Vec::new();
        for k in self.rows("SELECT c.constraint_name, cc.column_name FROM all_constraints c JOIN all_cons_columns cc ON cc.owner = c.owner AND cc.constraint_name = c.constraint_name AND cc.table_name = c.table_name WHERE c.owner = :1 AND c.table_name = :2 AND c.constraint_type IN ('P', 'U') AND c.status = 'ENABLED' ORDER BY DECODE(c.constraint_type, 'P', 0, 1), c.constraint_name, cc.position", &[&owner, &name])? {
            match keys.last_mut() {
                Some(x) if x.0 == k[0] => x.1.push(k[1].clone()),
                _ => keys.push((k[0].clone(), vec![k[1].clone()])),
            }
        }
        let key = keys.into_iter().map(|k| k.1).find(|k| k.iter().all(|n| cols.iter().any(|c| c.name == *n && !c.nullable))).unwrap_or_default();
        Ok(crate::edit::Target { schema: owner, table: name, key, insert: cols.iter().any(|c| c.ins), update: cols.iter().any(|c| c.upd), delete: may("DELETE"), cols })
    }

    fn keys(&mut self) -> Res<Vec<Constraint>> {
        let rows = self.rows(
            "SELECT DECODE(c.constraint_type, 'P', 'p', 'f'), c.owner, c.table_name, c.constraint_name, cc.column_name,
                    NVL(r.owner, ' '), NVL(r.table_name, ' '), NVL(rc.column_name, ' ')
               FROM all_constraints c JOIN all_users u ON u.username = c.owner
               JOIN all_cons_columns cc ON cc.owner = c.owner AND cc.constraint_name = c.constraint_name AND cc.table_name = c.table_name
               LEFT JOIN all_constraints r ON r.owner = c.r_owner AND r.constraint_name = c.r_constraint_name
               LEFT JOIN all_cons_columns rc ON rc.owner = r.owner AND rc.constraint_name = r.constraint_name AND rc.position = cc.position
              WHERE c.constraint_type IN ('P', 'R') AND u.oracle_maintained = 'N' AND c.table_name NOT LIKE 'BIN$%'
              ORDER BY 2, 3, 4, cc.position",
            &[],
        )?;
        Ok(super::group_keys(rows))
    }

    fn routines(&mut self) -> Res<Vec<Routine>> {
        // The user's own and others' it may run (not Oracle's own schemas).
        let rows = self.rows(
            "SELECT a.owner, NVL(a.package_name, ' '), a.object_name, NVL(a.overload, ' '), a.argument_name, a.data_type, a.in_out, a.defaulted
               FROM all_arguments a JOIN all_users u ON u.username = a.owner
              WHERE u.oracle_maintained = 'N' AND a.data_level = 0
              ORDER BY a.owner, a.package_name, a.object_name, a.overload, a.position",
            &[],
        )?;
        let mut out: Vec<Routine> = Vec::new();
        let mut last = (String::new(), String::new(), String::new(), String::new());
        for r in rows {
            let mut r = r.into_iter();
            let (owner, pkg, name, overload, arg, ty, mode, def) = (r.next().unwrap_or_default(), r.next().unwrap_or_default(), r.next().unwrap_or_default(), r.next().unwrap_or_default(), r.next().unwrap_or_default(), r.next().unwrap_or_default(), r.next().unwrap_or_default(), r.next().unwrap_or_default());
            let key = (owner.clone(), pkg.clone(), name.clone(), overload);
            if key != last || out.is_empty() {
                out.push(Routine { ret: String::new(), schema: owner, package: pkg.trim().to_string(), name, args: Vec::new() });
                last = key;
            }
            // (No name: a function's result, or a procedure without any.)
            if !arg.is_empty() {
                out.last_mut().unwrap().args.push(Arg { name: arg, ty, mode: mode.replace('/', " "), default: def == "Y" });
            } else if mode == "OUT" && !ty.is_empty() {
                out.last_mut().unwrap().ret = ty;
            }
        }
        Ok(out)
    }

    fn server_id(&mut self) -> Option<String> {
        // (DBMS_DEBUG_JDWP's are open to every user; v$session often isn't.)
        self.rows("SELECT DBMS_DEBUG_JDWP.CURRENT_SESSION_ID || ',' || DBMS_DEBUG_JDWP.CURRENT_SESSION_SERIAL FROM dual", &[]).ok()?.into_iter().next()?.into_iter().next().filter(|s| s.len() > 2)
    }

    fn kill(&mut self, id: &str) -> Res<()> {
        if !id.chars().all(|c| c.is_ascii_digit() || c == ',') {
            return Err(Failure::new("bad session id"));
        }
        self.conn.execute(&format!("ALTER SYSTEM KILL SESSION '{id}' IMMEDIATE"), &[]).map_err(fail)?;
        Ok(())
    }

    fn canceller(&self) -> Canceller {
        let c = self.conn.clone();
        Arc::new(move || {
            c.break_execution().ok();
        })
    }

    fn password(&mut self) -> Res<crate::pw::Info> {
        let r = self.rows("SELECT TO_CHAR(ROUND((expiry_date - SYSDATE) * 86400)) FROM user_users", &[])?;
        Ok(crate::pw::Info { left: r.first().and_then(|r| r[0].parse().ok()), known: !r.is_empty(), term: false })
    }
    fn version(&mut self) -> String {
        self.conn.server_version().map(|(v, banner)| banner.lines().next().map(str::to_string).unwrap_or_else(|| format!("Oracle {v}"))).unwrap_or_default()
    }

    fn alive(&mut self) -> bool {
        self.conn.status().is_ok_and(|s| s == oracle::ConnStatus::Normal)
    }

    fn ping(&mut self) -> bool {
        // (Timed out, the client waits as long again on its break: half.)
        self.conn.set_call_timeout(Some(super::PING_WAIT / 2)).ok();
        let ok = self.conn.ping().is_ok();
        self.conn.set_call_timeout(None).ok();
        ok
    }
}

#[cfg(test)]
mod slash_tests {
    #[test]
    fn no_slash_at_the_end() {
        assert_eq!(super::strip_slash("create function f return number is begin return 1; end;\n/\n"), "create function f return number is begin return 1; end;");
        assert_eq!(super::strip_slash("begin null; end;\n/\n/\n"), "begin null; end;");
        assert_eq!(super::strip_slash("select 4/2 from dual"), "select 4/2 from dual");
    }
}

/// A unit's source as ALL_SOURCE keeps it ("PACKAGE BODY pkg AS …"), its
/// name given the schema: "PACKAGE BODY "S"."PKG" AS …".
fn qualify_unit(text: &str, ty: &str, schema: &str) -> String {
    let lead = text.len() - text.trim_start().len();
    let rest = &text[lead..];
    // The unit's keywords ("PACKAGE BODY", "TYPE", …), as many words as `ty`.
    let mut at = 0;
    for _ in ty.split_whitespace() {
        let r = &rest[at..];
        let skip = r.len() - r.trim_start().len();
        let w = r[skip..].find(|c: char| c.is_whitespace()).unwrap_or(r.len() - skip);
        at += skip + w;
    }
    let after = &rest[at..];
    let gap = after.len() - after.trim_start().len();
    let name_at = at + gap;
    let tail = &rest[name_at..];
    // Already qualified ("S".pkg / s.pkg): as it is.
    let end = if tail.starts_with('"') { tail[1..].find('"').map_or(tail.len(), |i| i + 2) } else { tail.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$' || c == '#')).unwrap_or(tail.len()) };
    if tail[end..].starts_with('.') || end == 0 {
        return rest.to_string();
    }
    format!("{}\"{}\".{}", &rest[..name_at], schema.replace('"', "\"\""), tail)
}

/// A partition's HIGH_VALUE made short: `TO_DATE(' 2027-01-01 00:00:00',
/// 'SYYYY-MM-DD…')` (or a TIMESTAMP) → `< 2027-01-01`; dates in a list as
/// dates; MAXVALUE, numbers and the rest as they are (a range's with `<`).
pub fn short_bound(v: &str) -> String {
    let v = v.trim();
    let mut out = String::new();
    let mut rest = v;
    let mut dates = 0;
    while let Some(i) = rest.find("TO_DATE(' ").or_else(|| rest.find("TIMESTAMP' ")) {
        let after = &rest[i..];
        let q = after.find('\'').unwrap_or(0) + 1;
        let body = &after[q..];
        let Some(e) = body.find('\'') else { break };
        let d = body[..e].trim();
        let d = d.strip_suffix(" 00:00:00").unwrap_or(d);
        out += &rest[..i];
        out += d;
        dates += 1;
        // Past the call's bracket (TO_DATE) or the literal.
        let tail = &body[e + 1..];
        rest = if after.starts_with("TO_DATE") { tail.find(')').map_or("", |c| &tail[c + 1..]) } else { tail };
    }
    out += rest;
    let one = dates == 1 && !out.contains(',');
    if one || out.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '-') && !out.is_empty() || out == "MAXVALUE" { format!("< {out}") } else { out }
}

#[cfg(test)]
mod bound_tests {
    #[test]
    fn bounds_made_short() {
        assert_eq!(super::short_bound("TO_DATE(' 2027-01-01 00:00:00', 'SYYYY-MM-DD HH24:MI:SS', 'NLS_CALENDAR=GREGORIAN')"), "< 2027-01-01");
        assert_eq!(super::short_bound("TIMESTAMP' 2026-12-01 06:00:00'"), "< 2026-12-01 06:00:00");
        assert_eq!(super::short_bound("202612"), "< 202612");
        assert_eq!(super::short_bound("MAXVALUE"), "< MAXVALUE");
        assert_eq!(super::short_bound("'RU', 'KZ'"), "'RU', 'KZ'");
        assert_eq!(super::short_bound(""), "");
    }
}
