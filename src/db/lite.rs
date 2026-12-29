//! SQLite files (rusqlite, the library built in).

use std::sync::Arc;

use rusqlite::{Connection, OpenFlags, types::ValueRef};

use super::*;

pub struct Lite {
    conn: Connection,
    /// The last statement only read.
    read_only: bool,
    /// The open transaction changed something.
    dirty: bool,
}

fn fail(e: rusqlite::Error) -> Failure {
    let at = match &e {
        rusqlite::Error::SqlInputError { offset, .. } if *offset >= 0 => Some(*offset as usize),
        _ => None,
    };
    // The code's name on a line of its own (shown, copied).
    let ffi = match &e {
        rusqlite::Error::SqlInputError { error, .. } => Some(error),
        e => e.sqlite_error(),
    };
    let code = ffi.map(|x| match x.extended_code {
        2067 => "SQLITE_CONSTRAINT_UNIQUE",
        1555 => "SQLITE_CONSTRAINT_PRIMARYKEY",
        1299 => "SQLITE_CONSTRAINT_NOTNULL",
        787 => "SQLITE_CONSTRAINT_FOREIGNKEY",
        275 => "SQLITE_CONSTRAINT_CHECK",
        c if c & 0xff == 19 => "SQLITE_CONSTRAINT",
        c if c & 0xff == 5 => "SQLITE_BUSY",
        c if c & 0xff == 6 => "SQLITE_LOCKED",
        c if c & 0xff == 8 => "SQLITE_READONLY",
        c if c & 0xff == 20 => "SQLITE_MISMATCH",
        c if c & 0xff == 9 => "SQLITE_INTERRUPT",
        _ => "SQLITE_ERROR",
    });
    let message = match code {
        Some(c) => format!("{e}\n[{c}]"),
        None => e.to_string(),
    };
    Failure { message, at, lost: false }
}

fn text(v: ValueRef) -> Option<String> {
    match v {
        ValueRef::Null => None,
        ValueRef::Integer(i) => Some(i.to_string()),
        ValueRef::Real(f) => Some(fmt_float(f)),
        ValueRef::Text(t) => Some(String::from_utf8_lossy(t).into_owned()),
        ValueRef::Blob(b) => {
            // As hex (whole up to a limit: the contents' window reads it).
            let mut s = "0x".to_string() + &crate::blob::hex(&b[..b.len().min(crate::blob::MAX)]);
            if b.len() > crate::blob::MAX {
                s += &format!("… ({} bytes)", b.len());
            }
            Some(s)
        }
    }
}

impl Lite {
    pub fn open(spec: &Spec) -> Res<Self> {
        let path = crate::config::expand(&spec.database);
        let flags = if spec.read_only { OpenFlags::SQLITE_OPEN_READ_ONLY } else { OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE } | OpenFlags::SQLITE_OPEN_URI | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let conn = Connection::open_with_flags(path, flags).map_err(fail)?;
        conn.busy_timeout(std::time::Duration::from_secs(5)).ok();
        Ok(Self { conn, read_only: true, dirty: false })
    }

    fn rows(&self, sql: &str, params: &[&str]) -> Res<Vec<Vec<String>>> {
        let mut st = self.conn.prepare(sql).map_err(fail)?;
        let n = st.column_count();
        let mut rows = st.query(rusqlite::params_from_iter(params.iter())).map_err(fail)?;
        let mut out = Vec::new();
        while let Some(r) = rows.next().map_err(fail)? {
            out.push((0..n).map(|i| r.get_ref(i).ok().and_then(text).unwrap_or_default()).collect());
        }
        Ok(out)
    }
}

impl Lite {
    /// Objects of sqlite_master matching `cond` (?1: what's looked for); `max` -1: all.
    fn master_hits(&self, cond: &str, q: &str, max: i64) -> Res<Vec<Found>> {
        Ok(self
            .rows(&format!("SELECT name, type FROM sqlite_master WHERE {cond} AND name NOT LIKE 'sqlite_%' ORDER BY name LIMIT {max}"), &[q])?
            .into_iter()
            .filter_map(|r| {
                let (folder, kind) = match r[1].as_str() {
                    "table" => ("tables", ObjKind::Table),
                    "view" => ("views", ObjKind::View),
                    "index" => ("indexes", ObjKind::Index),
                    "trigger" => ("triggers", ObjKind::Trigger),
                    _ => return None,
                };
                Some(Found { path: vec![folder.into(), r[0].clone()], kind, schema: String::new(), name: r[0].clone(), lines: Vec::new() })
            })
            .collect())
    }
}

impl Session for Lite {
    fn run(&mut self, sql: &str, fetch: &mut Fetch, _notes: &mut dyn FnMut(String)) -> Res<Outcome> {
        let mut st = self.conn.prepare(sql).map_err(fail)?;
        self.read_only = st.readonly();
        let n = st.column_count();
        if n == 0 {
            let changed = st.execute([]).map_err(fail)?;
            let w = crate::sql::first_word(sql).to_lowercase();
            return Ok(Outcome::Done(matches!(w.as_str(), "insert" | "update" | "delete" | "replace").then_some(changed as u64)));
        }
        let cols: Vec<Col> = st.columns().iter().map(|c| Col { name: c.name().to_string(), ty: c.decl_type().unwrap_or("").to_string(), numeric: false }).collect();
        let mut t = Table { cols, ..Default::default() };
        let mut rows = st.query([]).map_err(fail)?;
        while let Some(r) = rows.next().map_err(fail)? {
            if !fetch.room(&mut t) {
                break;
            }
            t.rows.push((0..n).map(|i| r.get_ref(i).ok().and_then(text)).collect());
        }
        for c in t.cols.iter_mut() {
            c.numeric = is_numeric_type(&c.ty);
        }
        t.guess_numeric();
        Ok(Outcome::Rows(t))
    }

    fn children(&mut self, path: &[String]) -> Res<Vec<Obj>> {
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let master = |this: &Self, ty: &str, kind: ObjKind, leaf: bool| -> Res<Vec<Obj>> {
            Ok(this.rows("SELECT name, coalesce(tbl_name, '') FROM sqlite_master WHERE type = ?1 AND name NOT LIKE 'sqlite_%' ORDER BY name", &[ty])?.into_iter().map(|r| obj(r[0].clone(), kind, if ty == "table" { String::new() } else { r[1].clone() }, leaf)).collect())
        };
        Ok(match p.as_slice() {
            [] => ["tables", "views", "indexes", "triggers"].iter().map(|f| folder(f)).collect(),
            ["tables"] => master(self, "table", ObjKind::Table, false)?,
            ["views"] => master(self, "view", ObjKind::View, false)?,
            ["indexes"] => master(self, "index", ObjKind::Index, true)?,
            ["triggers"] => master(self, "trigger", ObjKind::Trigger, true)?,
            [_, t] => self
                .rows(&format!("SELECT name, type || CASE WHEN \"notnull\" THEN ' not null' ELSE '' END || CASE WHEN pk > 0 THEN ' · PK' ELSE '' END FROM pragma_table_info(?1)"), &[t])?
                .into_iter()
                .map(|r| obj(r[0].clone(), ObjKind::Column, r[1].clone(), true))
                .collect(),
            _ => Vec::new(),
        })
    }

    fn source(&mut self, path: &[String], _kind: ObjKind) -> Res<String> {
        let name = path.last().ok_or_else(|| Failure::new("nothing to show"))?;
        let r = self.rows("SELECT sql FROM sqlite_master WHERE name = ?1", &[name])?;
        Ok(r.into_iter().next().and_then(|r| r.into_iter().next()).map(|s| s + ";\n").unwrap_or_default())
    }

    fn find_objects(&mut self, q: &str, _shown: &SchemaFilter) -> Res<Vec<Found>> {
        // (Its lower() knows Latin letters only: the case is met here.)
        let low = q.to_lowercase();
        Ok(self.master_hits("?1 = ?1", q, -1)?.into_iter().filter(|f| f.name.to_lowercase().contains(&low)).collect())
    }

    fn search_code(&mut self, q: &str) -> Res<Vec<Found>> {
        let mut v = self.master_hits("type IN ('view', 'trigger') AND instr(lower(sql), lower(?1)) > 0", q, 500)?;
        for f in v.iter_mut() {
            let sql = self.rows("SELECT sql FROM sqlite_master WHERE name = ?1", &[&f.name])?.into_iter().next().and_then(|r| r.into_iter().next()).unwrap_or_default();
            f.lines = lines_with(&sql, q, 3);
        }
        Ok(v)
    }

    fn locate(&mut self, _schema: Option<&str>, name: &str, _call: bool) -> Res<Option<(Vec<String>, ObjKind)>> {
        let r = self.rows("SELECT name, type FROM sqlite_master WHERE name = ?1 COLLATE NOCASE AND name NOT LIKE 'sqlite_%' LIMIT 1", &[name])?;
        Ok(r.into_iter().next().and_then(|r| {
            let (folder, kind) = match r[1].as_str() {
                "table" => ("tables", ObjKind::Table),
                "view" => ("views", ObjKind::View),
                "index" => ("indexes", ObjKind::Index),
                "trigger" => ("triggers", ObjKind::Trigger),
                _ => return None,
            };
            Some((vec![folder.to_string(), r[0].clone()], kind))
        }))
    }

    fn describe(&mut self, path: &[String], kind: ObjKind) -> Res<crate::design::ObjDef> {
        use crate::design::{Column, ObjDef, TableDef};
        let p: Vec<&str> = path.iter().map(String::as_str).collect();
        let (["tables", t], ObjKind::Table) = (p.as_slice(), kind) else {
            return Err(Failure::new(crate::i18n::t("Конструктор для этого объекта здесь не поддерживается", "No designer for this object here")));
        };
        let cols = self
            .rows("SELECT name, type, CASE WHEN \"notnull\" THEN 'N' ELSE 'Y' END, coalesce(dflt_value, ''), CASE WHEN pk > 0 THEN 'Y' ELSE 'N' END FROM pragma_table_info(?1) ORDER BY cid", &[t])?
            .into_iter()
            .map(|r| Column { name: r[0].clone(), ty: r[1].clone(), nullable: r[2] == "Y", default: r[3].clone(), comment: String::new(), pk: r[4] == "Y" })
            .collect();
        // (Indexes have a section of their own.)
        let info = Vec::new();
        let mut indexes = Vec::new();
        for r in self.rows("SELECT name, CASE WHEN \"unique\" THEN 'Y' ELSE 'N' END, origin FROM pragma_index_list(?1) ORDER BY origin = 'c', name", &[t])? {
            let sql = self.rows("SELECT coalesce(sql, '') FROM sqlite_master WHERE type = 'index' AND name = ?1", &[&r[0]])?.into_iter().next().and_then(|v| v.into_iter().next()).unwrap_or_default();
            let (cols, filter) = match index_body(&sql) {
                Some(b) => b,
                None => (self.rows("SELECT name || CASE WHEN \"desc\" THEN ' DESC' ELSE '' END FROM pragma_index_xinfo(?1) WHERE key ORDER BY seqno", &[&r[0]])?.into_iter().map(|v| v[0].clone()).collect::<Vec<_>>().join(", "), String::new()),
            };
            indexes.push(crate::design::IndexDef { name: r[0].clone(), cols, unique: r[1] == "Y", filter, constraint: r[2] != "c", ..Default::default() });
        }
        Ok(ObjDef::Table(TableDef { schema: String::new(), name: t.to_string(), cols, comment: String::new(), info, indexes }))
    }

    fn relations(&mut self, _schemas: &[String]) -> Res<Vec<Relation>> {
        let rows = self.rows(
            "SELECT 'main', m.name, p.name, p.type FROM sqlite_master m, pragma_table_info(m.name) p WHERE m.type IN ('table', 'view') AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, p.cid",
            &[],
        )?;
        Ok(super::pg::group_relations(rows))
    }

    fn about(&mut self, _schema: &str, table: &str) -> Res<super::About> {
        let cols = self
            .rows("SELECT name, type, CASE WHEN \"notnull\" THEN 'N' ELSE 'Y' END, coalesce(dflt_value, '') FROM pragma_table_info(?1) ORDER BY cid", &[table])?
            .into_iter()
            .map(|r| crate::design::Column { name: r[0].clone(), ty: r[1].clone(), nullable: r[2] == "Y", default: r[3].clone(), ..Default::default() })
            .collect();
        let view = self.rows("SELECT 1 FROM sqlite_master WHERE type = 'view' AND name = ?1 COLLATE NOCASE", &[table])?.first().is_some();
        // (Counted only while it's quick.)
        let q = format!("SELECT count(*) FROM (SELECT 1 FROM {} LIMIT 200001)", crate::sql::complete::quote(table, crate::sql::Dialect::Sqlite));
        let rows = if view { None } else { self.rows(&q, &[])?.first().and_then(|r| r[0].parse().ok()).filter(|&n: &u64| n <= 200_000) };
        Ok(super::About { view, cols, rows, exact: true, ..Default::default() })
    }

    fn edit_target(&mut self, schema: Option<&str>, table: &str) -> Res<crate::edit::Target> {
        use crate::i18n::t;
        let dbs: Vec<String> = match schema {
            Some(s) => vec![s.to_string()],
            // (As a bare name's looked for: the temporary ones first.)
            None => {
                let mut v: Vec<String> = self.rows("SELECT name FROM pragma_database_list ORDER BY seq", &[])?.into_iter().map(|r| r[0].clone()).filter(|n| n != "temp").collect();
                v.insert(0, "temp".into());
                v
            }
        };
        let mut found = None;
        for db in dbs {
            let q = format!("SELECT type, name FROM {}.sqlite_master WHERE type IN ('table', 'view') AND name = ?1 COLLATE NOCASE", crate::edit::ident(Kind::Sqlite, &db));
            if let Some(r) = self.rows(&q, &[table])?.into_iter().next() {
                found = Some((db, r));
                break;
            }
        }
        let Some((db, r)) = found else {
            return Err(Failure::new(format!("{}: {table}", t("Таблица не найдена", "The table isn't found"))));
        };
        if r[0] == "view" {
            return Err(Failure::new(format!("{table} — {}", t("не таблица (представление), её строки здесь не меняются", "isn't a table (a view): its rows aren't changed here"))));
        }
        if self.conn.is_readonly(db.as_str()).unwrap_or(false) || self.rows("SELECT query_only FROM pragma_query_only", &[]).is_ok_and(|r| r.first().is_some_and(|r| r[0] == "1")) {
            return Err(Failure::new(t("Файл базы открыт только для чтения", "The database file is open read-only")));
        }
        // (hidden: 2, 3 — generated, 1 — a virtual table's own.)
        let rows = self.rows("SELECT name, type, \"notnull\", dflt_value IS NOT NULL, pk, hidden FROM pragma_table_xinfo(?1, ?2) WHERE hidden <> 1 ORDER BY cid", &[&r[1], &db])?;
        let mut key: Vec<(usize, String)> = rows.iter().filter(|c| c[4] != "0").map(|c| (c[4].parse().unwrap_or(0), c[0].clone())).collect();
        key.sort();
        let cols = rows
            .iter()
            .map(|c| {
                let auto = key.len() == 1 && c[4] != "0" && c[1].eq_ignore_ascii_case("integer");
                let free = c[5] == "0";
                crate::edit::TCol { name: c[0].clone(), ty: c[1].clone(), nullable: c[2] == "0" && c[4] == "0", default: c[3] == "1" || !free, auto, ins: free, upd: free }
            })
            .collect();
        Ok(crate::edit::Target { schema: db, table: r[1].clone(), cols, key: key.into_iter().map(|k| k.1).collect(), insert: true, update: true, delete: true })
    }

    fn keys(&mut self) -> Res<Vec<Constraint>> {
        let mut rows = self.rows("SELECT 'p', 'main', m.name, 'primary key', p.name, '', '', '' FROM sqlite_master m, pragma_table_info(m.name) p WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' AND p.pk > 0 ORDER BY m.name, p.pk", &[])?;
        rows.extend(self.rows("SELECT 'f', 'main', m.name, 'fk' || f.id, f.\"from\", 'main', f.\"table\", coalesce(f.\"to\", '') FROM sqlite_master m, pragma_foreign_key_list(m.name) f WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, f.id, f.seq", &[])?);
        let mut keys = super::group_keys(rows);
        // (REFERENCES t without columns: t's primary key.)
        let pks: Vec<Constraint> = keys.iter().filter(|c| !c.is_fk()).cloned().collect();
        for k in keys.iter_mut().filter(|c| c.is_fk() && c.ref_cols.is_empty()) {
            if let Some(p) = pks.iter().find(|p| p.table.eq_ignore_ascii_case(&k.ref_table)) {
                k.ref_cols = p.cols.clone();
            }
        }
        Ok(keys)
    }

    fn canceller(&self) -> Canceller {
        let h = self.conn.get_interrupt_handle();
        Arc::new(move || h.interrupt())
    }

    fn version(&mut self) -> String {
        format!("SQLite {}", rusqlite::version())
    }

    fn tx_before(&mut self, sql: &str) -> Res<()> {
        let plain = tx_stmt(sql) == TxStmt::Other && !matches!(verb(sql).as_str(), "vacuum" | "attach" | "detach" | "pragma");
        if plain && self.conn.is_autocommit() {
            self.conn.execute_batch("BEGIN").map_err(fail)?;
        }
        Ok(())
    }

    fn tx_after(&mut self, sql: &str, ok: bool) {
        if tx_stmt(sql) == TxStmt::End {
            self.dirty = false;
        }
        // Changed something, or a BEGIN of the script's own: kept open.
        if ok && (!self.read_only && tx_stmt(sql) == TxStmt::Other || tx_stmt(sql) == TxStmt::Begin) {
            self.dirty = true;
        }
        // Only read: the transaction ends (no lock held on the file).
        if !self.dirty && !self.conn.is_autocommit() {
            self.conn.execute_batch("COMMIT").ok();
        }
    }

    fn set_auto(&mut self, on: bool) {
        if on && !self.conn.is_autocommit() {
            self.conn.execute_batch("COMMIT").ok();
        }
    }

    fn finish(&mut self, commit: bool) -> Res<()> {
        if !self.conn.is_autocommit() {
            self.conn.execute_batch(if commit { "COMMIT" } else { "ROLLBACK" }).map_err(fail)?;
        }
        self.dirty = false;
        Ok(())
    }

    fn pending(&mut self) -> bool {
        !self.conn.is_autocommit() && self.dirty
    }
}


/// A CREATE INDEX's columns and WHERE (None: not one).
fn index_body(sql: &str) -> Option<(String, String)> {
    let up = sql.to_ascii_uppercase();
    let on = up.find(" ON ")?;
    let open = on + sql[on..].find('(')?;
    let mut depth = 0;
    let mut close = None;
    for (i, c) in sql[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    close = Some(open + i);
                    break;
                }
            }
            _ => {}
        }
    }
    let close = close?;
    let rest = sql[close + 1..].trim();
    let filter = if rest.len() > 5 && rest[..5].eq_ignore_ascii_case("WHERE") { rest[5..].trim().trim_end_matches(';').to_string() } else { String::new() };
    Some((sql[open + 1..close].trim().to_string(), filter))
}
