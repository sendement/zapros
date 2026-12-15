//! Changing a result's rows: which results can be changed (one table's
//! plain rows, with its key among the columns), what's been changed so far
//! (nothing goes to the server before a commit), and the statements a
//! commit sends.

use std::collections::{BTreeMap, BTreeSet};

use crate::db::{Col, Kind};
use crate::i18n::t;
use crate::sql::Dialect;
use crate::sql::lex::{self, Tk, Tok};

/// A column of a SELECT's list.
#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Star,
    /// A column as the catalog has it (folded unless quoted).
    Col(String),
    /// ROWID / ctid: the row's own address.
    Addr,
    /// An expression: shown, not changed.
    Other,
}

/// One table's plain rows: `SELECT … FROM one_table [WHERE …]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Plain {
    pub schema: Option<String>,
    pub table: String,
    pub items: Vec<Item>,
}

/// A name as the database keeps it.
fn folded(text: &str, quoted: bool, d: Dialect) -> String {
    let s = crate::sql::unquote_any(text);
    match d {
        _ if quoted => s.replace("\"\"", "\"").replace("``", "`"),
        Dialect::Postgres => s.to_lowercase(),
        Dialect::Oracle => s.to_uppercase(),
        _ => s.to_string(),
    }
}

fn is_name(x: &Tok) -> bool {
    matches!(x.kind, Tk::Word | Tk::Keyword | Tk::Quoted)
}

/// What a statement reads, when its rows are one table's own; else why
/// they can't be changed.
pub fn plain(sql: &str, d: Dialect) -> Result<Plain, String> {
    let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|x| !x.trivia() && x.kind != Tk::Semi && x.kind != Tk::Slash).collect();
    let only_select = || t("Менять можно только результат простого SELECT из одной таблицы", "Only a plain SELECT's result from one table can be changed").to_string();
    if !toks.first().is_some_and(|x| x.is_word(sql, "SELECT")) {
        return Err(only_select());
    }
    // Words at the statement's own level (not inside brackets).
    let mut depth = 0i32;
    let mut from = None;
    let mut level = Vec::with_capacity(toks.len());
    for (k, x) in toks.iter().enumerate() {
        if x.kind == Tk::Close {
            depth -= 1;
        }
        level.push(depth);
        if x.kind == Tk::Open {
            depth += 1;
        }
        if depth == 0 && from.is_none() && x.is_word(sql, "FROM") {
            from = Some(k);
        }
    }
    for (k, x) in toks.iter().enumerate().filter(|(k, _)| level[*k] == 0) {
        let w = x.text(sql).to_ascii_uppercase();
        if !matches!(x.kind, Tk::Word | Tk::Keyword) || k > 0 && toks[k - 1].kind == Tk::Dot {
            continue;
        }
        let what = match w.as_str() {
            "DISTINCT" | "UNIQUE" if k == 1 => "DISTINCT",
            "GROUP" | "HAVING" if from.is_some_and(|f| k > f) => "GROUP BY",
            "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" => "UNION / EXCEPT",
            "JOIN" => "JOIN",
            "CONNECT" | "PIVOT" | "UNPIVOT" | "MODEL" | "WINDOW" | "FINAL" | "SAMPLE" if from.is_some_and(|f| k > f + 1) => "",
            _ => continue,
        };
        return Err(match what {
            "" => only_select(),
            "JOIN" => t("В запросе несколько таблиц (JOIN) — строку результата не привязать к одной строке таблицы", "The statement reads several tables (JOIN): a row of the result isn't one table's row").to_string(),
            w => format!("{} ({w})", t("Строки результата собраны из нескольких строк таблицы — менять нечего", "The result's rows are made of several rows of the table: there's nothing to change")),
        });
    }
    let Some(from) = from else { return Err(only_select()) };
    // The table: name[.name[.name]], perhaps with an alias.
    let mut k = from + 1;
    let mut names: Vec<String> = Vec::new();
    loop {
        match toks.get(k) {
            Some(x) if is_name(x) => names.push(folded(x.text(sql), x.kind == Tk::Quoted, d)),
            _ => return Err(t("Во FROM не таблица, а подзапрос или функция", "FROM has a subquery or a function, not a table").to_string()),
        }
        k += 1;
        if toks.get(k).is_some_and(|x| x.kind == Tk::Dot) {
            k += 1;
        } else {
            break;
        }
    }
    if names.len() > 2 || toks.get(k).is_some_and(|x| x.kind == Tk::Open) {
        return Err(t("Во FROM не таблица, а подзапрос или функция", "FROM has a subquery or a function, not a table").to_string());
    }
    let ends = |x: &Tok| ["WHERE", "ORDER", "LIMIT", "OFFSET", "FETCH", "FOR", "PREWHERE", "SETTINGS"].iter().any(|w| x.is_word(sql, w));
    if toks.get(k).is_some_and(|x| x.is_word(sql, "AS")) {
        k += 1;
    }
    let mut alias = None;
    if let Some(x) = toks.get(k).filter(|x| is_name(x) && !ends(x)) {
        alias = Some(folded(x.text(sql), x.kind == Tk::Quoted, d));
        k += 1;
    }
    match toks.get(k) {
        None => {}
        Some(x) if ends(x) => {}
        Some(x) if x.kind == Tk::Comma => return Err(t("В запросе несколько таблиц — строку результата не привязать к одной строке таблицы", "The statement reads several tables: a row of the result isn't one table's row").to_string()),
        Some(_) => return Err(only_select()),
    }
    let table = names.pop().unwrap_or_default();
    let schema = names.pop();
    // The list, cut at its commas.
    let mut items = Vec::new();
    let list = &toks[1..from];
    let mut a = 0;
    for b in 0..=list.len() {
        if b < list.len() && !(list[b].kind == Tk::Comma && level[b + 1] == 0) {
            continue;
        }
        let mut part = &list[a..b];
        a = b + 1;
        if items.is_empty() && part.first().is_some_and(|x| x.is_word(sql, "ALL")) && part.len() > 1 {
            part = &part[1..];
        }
        items.push(item(sql, part, d, &table, alias.as_deref()));
    }
    Ok(Plain { schema, table, items })
}

fn item(sql: &str, part: &[Tok], d: Dialect, table: &str, alias: Option<&str>) -> Item {
    // `t.` in front is this table's.
    let part = match part {
        [a, dot, rest @ ..] if dot.kind == Tk::Dot && is_name(a) => {
            let n = folded(a.text(sql), a.kind == Tk::Quoted, d);
            if !n.eq_ignore_ascii_case(alias.unwrap_or(table)) {
                return Item::Other;
            }
            rest
        }
        p => p,
    };
    let Some((x, rest)) = part.split_first() else { return Item::Other };
    if x.text(sql) == "*" {
        return if rest.is_empty() { Item::Star } else { Item::Other };
    }
    let named = match rest {
        [] => true,
        [n] => is_name(n),
        [a, n] => a.is_word(sql, "AS") && is_name(n),
        _ => false,
    };
    if !named || !is_name(x) {
        return Item::Other;
    }
    let up = x.text(sql).to_ascii_uppercase();
    if x.kind != Tk::Quoted {
        match d {
            Dialect::Oracle | Dialect::Sqlite if up == "ROWID" => return Item::Addr,
            Dialect::Postgres if up == "CTID" => return Item::Addr,
            _ if matches!(up.as_str(), "NULL" | "TRUE" | "FALSE" | "SYSDATE" | "SYSTIMESTAMP" | "CURRENT_DATE" | "CURRENT_TIMESTAMP" | "CURRENT_TIME" | "USER" | "CURRENT_USER" | "ROWNUM" | "LEVEL") => return Item::Other,
            _ => {}
        }
    }
    Item::Col(folded(x.text(sql), x.kind == Tk::Quoted, d))
}

/// A table's column, as its changes need it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TCol {
    pub name: String,
    pub ty: String,
    pub nullable: bool,
    /// Left out of an INSERT, it gets a value (a default).
    pub default: bool,
    /// Its value makes itself (identity, serial, auto_increment).
    pub auto: bool,
    /// May be given in an INSERT / changed by an UPDATE.
    pub ins: bool,
    pub upd: bool,
}

/// The table behind a result, as the server sees it for this user.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Target {
    pub schema: String,
    pub table: String,
    pub cols: Vec<TCol>,
    /// The columns telling a row from the others (none: no key).
    pub key: Vec<String>,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
}

/// Where a result's column comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Src {
    /// The table's column (by its place in `Target::cols`).
    Col(usize),
    Addr,
    Other,
}

/// What can be done with a result's rows.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub kind: Kind,
    pub target: Target,
    /// Each of the result's columns.
    pub src: Vec<Src>,
    pub insert: bool,
    pub update: bool,
    pub delete: bool,
    /// What can't be, and why.
    pub notes: Vec<String>,
}

/// A column of bytes (changed through the contents' window; not Oracle's
/// BFILE and LONG RAW).
pub fn bytes_col(ty: &str) -> bool {
    let x = ty.to_ascii_lowercase();
    crate::blob::binary_type(ty) && !x.starts_with("bfile") && !x.starts_with("long raw")
}

/// Types shown not as they are (or that a text can't stand for).
fn opaque(kind: Kind, ty: &str) -> bool {
    if bytes_col(ty) && kind != Kind::ClickHouse {
        return false;
    }
    let x = ty.to_ascii_lowercase();
    match kind {
        Kind::Oracle => ["blob", "bfile", "long", "xmltype", "rowid", "urowid", "json", "vector", "sdo_geometry", "anydata"].iter().any(|w| x.starts_with(w)) || x.contains('.'),
        Kind::MySql => ["blob", "tinyblob", "mediumblob", "longblob", "binary", "varbinary", "geometry", "point", "polygon", "linestring", "multi", "vector"].iter().any(|w| x.starts_with(w)),
        Kind::ClickHouse => {
            let core = ch_core(&x);
            !["int", "uint", "float", "decimal", "string", "fixedstring", "date", "bool", "uuid", "enum", "ipv"].iter().any(|w| core.starts_with(w))
        }
        Kind::Postgres | Kind::Sqlite => false,
    }
}

/// `Nullable(LowCardinality(String))` → `string)`…
fn ch_core(ty: &str) -> &str {
    let mut x = ty;
    while let Some(r) = x.strip_prefix("nullable(").or_else(|| x.strip_prefix("lowcardinality(")) {
        x = r;
    }
    x
}

pub fn is_number(kind: Kind, ty: &str) -> bool {
    let x = ty.to_ascii_lowercase();
    let x = if kind == Kind::ClickHouse { ch_core(&x) } else { &x };
    if x.contains("interval") || x.contains("range") || x.ends_with("[]") || x.starts_with("point") {
        return false;
    }
    ["int", "uint", "bigint", "smallint", "tinyint", "mediumint", "integer", "number", "numeric", "decimal", "real", "float", "double", "binary_double", "binary_float"].iter().any(|w| x.starts_with(w))
}

pub fn is_text(kind: Kind, ty: &str) -> bool {
    let x = ty.to_ascii_lowercase();
    let x = if kind == Kind::ClickHouse { ch_core(&x) } else { &x };
    if x.ends_with("[]") {
        return false;
    }
    x.contains("char") || x.contains("text") || x.contains("clob") || x.starts_with("string") || x.starts_with("fixedstring") || kind == Kind::Sqlite && x.is_empty()
}

fn is_date(ty: &str) -> bool {
    let x = ty.to_ascii_lowercase();
    let x = ch_core(&x);
    (x.starts_with("date") || x.starts_with("timestamp")) && !x.contains("range") && !x.ends_with("[]")
}

/// A value shown in place of one that can't be shown (bytes, cut short).
pub fn stand_in(v: &str) -> bool {
    v.starts_with('<') && v.ends_with(" bytes>") || v.starts_with("0x") && v.ends_with(" bytes)") || v == "<BLOB>"
}

/// Columns that can be compared with the value shown.
fn comparable(kind: Kind, ty: &str) -> bool {
    let x = ty.to_ascii_lowercase();
    // (Bytes: too big to match a row by.)
    if bytes_col(ty) && kind != Kind::Postgres {
        return false;
    }
    match kind {
        Kind::Postgres => !["json", "xml", "point", "box", "polygon", "lseg", "path", "circle", "line"].iter().any(|w| x == *w || x == format!("{w}[]")),
        Kind::Oracle => !opaque(kind, ty) && !x.contains("clob") && !x.starts_with("binary_float"),
        Kind::MySql => !opaque(kind, ty) && !x.starts_with("float") && !x.starts_with("json"),
        Kind::ClickHouse => !opaque(kind, ty),
        Kind::Sqlite => true,
    }
}

/// The result's columns matched with the table's, and what can be done.
pub fn fit(kind: Kind, p: &Plain, cols: &[Col], target: Target) -> Result<Fit, String> {
    let find = |n: &str| target.cols.iter().position(|c| c.name == n).or_else(|| target.cols.iter().position(|c| c.name.eq_ignore_ascii_case(n)));
    let mut src = Vec::new();
    for it in &p.items {
        match it {
            Item::Star => src.extend((0..target.cols.len()).map(Src::Col)),
            Item::Col(n) => src.push(find(n).map_or(Src::Other, Src::Col)),
            Item::Addr => src.push(Src::Addr),
            Item::Other => src.push(Src::Other),
        }
    }
    // (`*` gives what the table had when it ran: told apart by the names.)
    let same = src.len() == cols.len() && (!p.items.contains(&Item::Star) || src.iter().zip(cols).all(|(s, c)| !matches!(s, Src::Col(k) if p.items.len() == 1 && !target.cols[*k].name.eq_ignore_ascii_case(&c.name))));
    if !same {
        return Err(t("Колонки результата не сходятся с колонками таблицы — она могла измениться, выполните запрос снова", "The result's columns don't match the table's: it may have changed, run the statement again").into());
    }
    let has = |k: usize| src.contains(&Src::Col(k));
    let mut notes = Vec::new();
    let mut known = true;
    if !src.contains(&Src::Addr) {
        if target.key.is_empty() {
            // No key: every column together tells the row.
            if let Some(c) = target.cols.iter().enumerate().find(|(k, c)| !has(*k) && comparable(kind, &c.ty)).map(|(_, c)| &c.name) {
                known = false;
                notes.push(format!("{} ({c})", t("У таблицы нет первичного ключа, а в выборке не все её колонки — строку не опознать. Выберите все колонки", "The table has no primary key and the result lacks some of its columns: a row can't be told. Select every column")));
            }
        } else {
            let lost: Vec<&str> = target.key.iter().filter(|n| find(n).is_none_or(|k| !has(k))).map(String::as_str).collect();
            if !lost.is_empty() {
                known = false;
                notes.push(format!("{}: {}", t("Чтобы менять и удалять строки, добавьте в SELECT колонки ключа", "To change and delete rows, add the key's columns to the SELECT"), lost.join(", ")));
            }
        }
    }
    let update = known && target.update && target.cols.iter().enumerate().any(|(k, c)| c.upd && has(k));
    let delete = known && target.delete;
    let insert = target.insert && target.cols.iter().enumerate().any(|(k, c)| c.ins && has(k));
    if known {
        for (ok, right, what) in [(target.update, "UPDATE", t("менять строки нельзя", "rows can't be changed")), (target.delete, "DELETE", t("удалять строки нельзя", "rows can't be deleted"))] {
            if !ok {
                notes.push(format!("{} {right} — {what}", t("Нет права", "No right to")));
            }
        }
    }
    if !target.insert {
        notes.push(format!("{} INSERT — {}", t("Нет права", "No right to"), t("добавлять строки нельзя", "rows can't be added")));
    }
    if !(insert || update || delete) {
        return Err(notes.join("\n"));
    }
    Ok(Fit { kind, target, src, insert, update, delete, notes })
}

/// A new row's cell.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum New {
    /// Not given: the table's default, or NULL.
    #[default]
    Unset,
    Null,
    Text(String),
}

/// Changes not sent yet.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Drafts {
    /// (row, column) of the result → its new value.
    pub cells: BTreeMap<(usize, usize), Option<String>>,
    pub gone: BTreeSet<usize>,
    pub new: Vec<Vec<New>>,
}

impl Drafts {
    /// Rows changed, deleted, added.
    pub fn counts(&self) -> (usize, usize, usize) {
        let rows: BTreeSet<usize> = self.cells.keys().map(|k| k.0).filter(|r| !self.gone.contains(r)).collect();
        (rows.len(), self.gone.len(), self.filled().count())
    }

    /// New rows with something in them.
    fn filled(&self) -> impl Iterator<Item = (usize, &Vec<New>)> {
        self.new.iter().enumerate().filter(|(_, r)| r.iter().any(|c| *c != New::Unset))
    }

    pub fn count(&self) -> usize {
        let (a, b, c) = self.counts();
        a + b + c
    }
}

/// The cell being typed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Old(usize, usize),
    New(usize, usize),
}

#[derive(Clone, Debug)]
pub struct Typing {
    pub at: Place,
    pub text: String,
    /// As it was when the typing began.
    pub was: String,
    /// In a window of its own (text of several lines).
    pub window: bool,
    /// Not shown yet: takes the keys.
    pub first: bool,
}

/// A result being changed (its lock off, or coming off).
pub struct Edit {
    pub id: u64,
    pub conn: String,
    pub seat: String,
    /// None: the server's being asked.
    pub fit: Option<Fit>,
    pub drafts: Drafts,
    pub undo: Vec<Drafts>,
    pub typing: Option<Typing>,
    /// The focus is in the new rows: (row, column).
    pub at_new: Option<(usize, usize)>,
    /// New rows scrolled by so many.
    pub new_from: usize,
    /// Sent, since when.
    pub sent: Option<std::time::Instant>,
    /// What each statement sent was about.
    pub plan: Vec<About>,
    /// Why the last commit failed, and at what.
    pub error: Option<(Option<About>, String)>,
}

/// What a statement's about: a row of the result, or a new one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum About {
    Gone(usize),
    Changed(usize),
    Added(usize),
}

impl Edit {
    pub fn new(id: u64, conn: String, seat: String) -> Self {
        Self { id, conn, seat, fit: None, drafts: Drafts::default(), undo: Vec::new(), typing: None, at_new: None, new_from: 0, sent: None, plan: Vec::new(), error: None }
    }

    /// Open for changes (checked, nothing on its way).
    pub fn open(&self) -> bool {
        self.fit.is_some() && self.sent.is_none()
    }

    /// Before a change: what Ctrl+Z goes back to.
    pub fn keep(&mut self) {
        if self.undo.last() != Some(&self.drafts) {
            self.undo.push(self.drafts.clone());
            if self.undo.len() > 100 {
                self.undo.remove(0);
            }
        }
        self.error = None;
    }

    pub fn back(&mut self) {
        while let Some(d) = self.undo.pop() {
            if d != self.drafts {
                self.drafts = d;
                break;
            }
        }
        self.error = None;
        let n = self.drafts.new.len();
        self.at_new = self.at_new.filter(|_| n > 0).map(|(k, c)| (k.min(n - 1), c));
    }

    pub fn col(&self, c: usize) -> Option<&TCol> {
        let f = self.fit.as_ref()?;
        match f.src.get(c)? {
            Src::Col(k) => f.target.cols.get(*k),
            _ => None,
        }
    }

    /// Whether the result's column `c` can be changed in its rows / given
    /// in a new one.
    pub fn can(&self, c: usize, new: bool) -> bool {
        let Some(f) = &self.fit else { return false };
        self.col(c).is_some_and(|x| !opaque(f.kind, &x.ty) && if new { f.insert && x.ins } else { f.update && x.upd })
    }

    /// Why it can't.
    pub fn why_not(&self, c: usize, new: bool) -> String {
        let Some(f) = &self.fit else { return String::new() };
        let Some(x) = self.col(c) else { return t("Это выражение, а не колонка таблицы", "It's an expression, not the table's column").into() };
        if new && !f.insert || !new && !f.update {
            return f.notes.join("\n");
        }
        if opaque(f.kind, &x.ty) {
            return format!("{} {}", t("Значения такого типа здесь не меняются:", "Values of this type aren't changed here:"), x.ty);
        }
        t("Эту колонку сервер менять не даёт (вычисляемая, часть ключа хранения или нет права)", "The server doesn't let this column be changed (computed, part of the storage key, or no right)").into()
    }

    /// A value typed (or pasted) in a row of the result whose value was
    /// `orig`.
    pub fn set_old(&mut self, r: usize, c: usize, orig: &Option<String>, v: Option<String>) {
        if v == *orig {
            self.drafts.cells.remove(&(r, c));
        } else {
            self.drafts.cells.insert((r, c), v);
        }
    }

    /// Text typed in a cell: an empty one is an empty string in a text
    /// column, NULL in others.
    pub fn read(&self, c: usize, text: &str) -> Option<String> {
        let (Some(x), Some(f)) = (self.col(c), &self.fit) else { return None };
        if text.is_empty() && (f.kind == Kind::Oracle || !is_text(f.kind, &x.ty)) { None } else { Some(text.to_string()) }
    }

    pub fn add_row(&mut self, cols: usize) -> usize {
        self.drafts.new.push(vec![New::Unset; cols]);
        self.drafts.new.len() - 1
    }

    /// Cells put in the new rows from row `k`, column `at` (as shown:
    /// `view`) on; rows are made as needed. A whole row's own values: those
    /// that make themselves (an identity) are left to the table.
    pub fn put_new(&mut self, k: usize, at: usize, view: &[usize], grid: &[Vec<Option<String>>], raw: bool) {
        let whole = view.len() > 1 && grid.iter().all(|r| r.len() == view.len());
        let at = if whole { 0 } else { at };
        for (n, row) in grid.iter().enumerate() {
            while self.drafts.new.len() <= k + n {
                self.drafts.new.push(vec![New::Unset; view.len()]);
            }
            for (m, v) in row.iter().enumerate() {
                let Some(&c) = view.get(at + m) else { break };
                if !self.can(c, true) || whole && self.col(c).is_some_and(|x| x.auto) {
                    continue;
                }
                let cell = match v {
                    Some(s) if stand_in(s) => New::Unset,
                    Some(s) if s.is_empty() && !raw => New::Unset,
                    Some(s) => New::Text(s.clone()),
                    None => New::Null,
                };
                self.drafts.new[k + n][c] = cell;
            }
        }
    }

    /// What's wrong with a value before the server's asked.
    pub fn fault(&self, c: usize, v: Option<&str>) -> Option<String> {
        let (x, f) = (self.col(c)?, self.fit.as_ref()?);
        match v {
            None if !x.nullable => Some(format!("{} {}", x.name, t("не может быть NULL", "can't be NULL"))),
            Some(s) if f.kind != Kind::Sqlite && is_number(f.kind, &x.ty) && crate::import::number(s).is_none() && s.trim().parse::<f64>().is_err() && !matches!(s.to_ascii_lowercase().as_str(), "true" | "false") => Some(format!("{}: «{}» {}", x.name, crate::app::head(s, 40), t("— не число", "isn't a number"))),
            _ => None,
        }
    }

    /// As `fault`, for a new row's cell.
    pub fn new_fault(&self, c: usize, v: &New) -> Option<String> {
        match v {
            New::Unset => self.col(c).filter(|x| x.ins && !x.nullable && !x.default && !x.auto).map(|x| format!("{}: {}", x.name, t("нужно значение", "needs a value"))),
            New::Null => self.fault(c, None),
            New::Text(s) => self.fault(c, Some(s)),
        }
    }

    /// Columns a new row must have that the result doesn't show.
    pub fn missing(&self) -> Vec<String> {
        let Some(f) = &self.fit else { return Vec::new() };
        f.target.cols.iter().enumerate().filter(|(k, c)| !c.nullable && !c.default && !c.auto && !f.src.contains(&Src::Col(*k))).map(|(_, c)| c.name.clone()).collect()
    }

    /// The first thing wrong in what's to be sent.
    pub fn check(&self) -> Option<(About, String)> {
        for (&(r, c), v) in self.drafts.cells.iter().filter(|(k, _)| !self.drafts.gone.contains(&k.0)) {
            if let Some(m) = self.fault(c, v.as_deref()) {
                return Some((About::Changed(r), m));
            }
        }
        for (k, row) in self.drafts.filled() {
            if let Some(m) = row.iter().enumerate().find_map(|(c, v)| self.new_fault(c, v)) {
                return Some((About::Added(k), m));
            }
            let lost = self.missing();
            if !lost.is_empty() {
                return Some((About::Added(k), format!("{}: {}", t("В выборке нет обязательных колонок таблицы — новую строку не добавить", "The result lacks columns the table must have: a new row can't be added"), lost.join(", "))));
            }
        }
        None
    }
}

/// A statement of a commit.
#[derive(Clone, Debug, PartialEq)]
pub struct Op {
    pub sql: String,
    /// Asked before it: how many rows it's about (databases that don't
    /// tell, or tell only of those that became different).
    pub probe: Option<String>,
    pub back: Back,
    pub insert: bool,
}

/// How the row's read again once it's written.
#[derive(Clone, Debug, PartialEq)]
pub enum Back {
    No,
    /// The statement gives it itself (RETURNING).
    Itself,
    Select(String),
    /// Oracle: by the new row's address, put at the end.
    Rowid(String),
}

pub fn ident(kind: Kind, s: &str) -> String {
    match kind {
        Kind::MySql => format!("`{}`", s.replace('`', "``")),
        Kind::ClickHouse => format!("`{}`", s.replace('\\', "\\\\").replace('`', "\\`")),
        _ => format!("\"{}\"", s.replace('"', "\"\"")),
    }
}

/// A value for its column's type.
pub fn literal(kind: Kind, ty: &str, v: Option<&str>) -> String {
    let Some(v) = v else { return "NULL".into() };
    let low = ty.to_ascii_lowercase();
    let quote = |v: &str| match kind {
        Kind::ClickHouse => crate::db::ch::literal(v),
        Kind::MySql => crate::db::my::literal(v),
        _ => format!("'{}'", v.replace('\'', "''")),
    };
    if is_number(kind, ty) || kind == Kind::Sqlite && low.is_empty() {
        if let Some(n) = crate::import::number(v) {
            return if kind == Kind::Postgres { quote(&n) } else { n };
        }
        if let ("true" | "false", true) = (v.to_ascii_lowercase().as_str(), kind != Kind::Postgres && !low.is_empty()) {
            return if v.eq_ignore_ascii_case("true") { "1" } else { "0" }.into();
        }
        return quote(v);
    }
    if is_date(ty) {
        // "01.03.2024" is the first of March, whatever the server thinks.
        let iso = v.len() > 4 && v.as_bytes()[..4].iter().all(u8::is_ascii_digit);
        let zone = v.rfind(['+', '-']).is_some_and(|k| k > 10);
        let v = if iso { v.replacen('T', " ", 1) } else { crate::import::date(v).map_or_else(|| v.to_string(), |(d, _)| d) };
        if kind == Kind::Oracle && v.as_bytes().first().is_some_and(u8::is_ascii_digit) {
            let time = v.contains(':');
            let secs = v.matches(':').count() - usize::from(zone && v.matches(':').count() > 2);
            let hms = if secs >= 2 { " HH24:MI:SS" } else { " HH24:MI" };
            return match (low.starts_with("date"), time, zone) {
                (true, false, _) => format!("TO_DATE('{v}', 'YYYY-MM-DD')"),
                (true, true, _) => format!("TO_DATE('{v}', 'YYYY-MM-DD{hms}')"),
                (false, false, _) => format!("TO_TIMESTAMP('{v}', 'YYYY-MM-DD')"),
                (false, true, z) => format!("{}('{v}', 'YYYY-MM-DD{hms}{}{}')", if z { "TO_TIMESTAMP_TZ" } else { "TO_TIMESTAMP" }, if v.contains('.') { ".FF9" } else { "" }, if z { " TZH:TZM" } else { "" }),
            };
        }
        return quote(&v);
    }
    match kind {
        Kind::ClickHouse if ch_core(&low).starts_with("bool") => {
            if matches!(low_bool(v), Some(true)) { "true".into() } else if low_bool(v) == Some(false) { "false".into() } else { quote(v) }
        }
        Kind::MySql if low.starts_with("bit") && v.parse::<u64>().is_ok() => v.to_string(),
        // (Bytes shown as 0x…)
        Kind::MySql if (low.contains("binary") || low.contains("blob")) && v.strip_prefix("0x").is_some_and(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_hexdigit())) => v.to_string(),
        Kind::Sqlite if low.contains("blob") && v.strip_prefix("0x").is_some_and(|h| h.len() % 2 == 0 && h.chars().all(|c| c.is_ascii_hexdigit())) => format!("X'{}'", &v[2..]),
        Kind::Oracle if low.starts_with("raw") => format!("HEXTORAW({})", quote(v)),
        // (A literal holds 4000 characters: a bigger one is put together
        // in a PL/SQL block around the statement, see `with_lobs`.)
        Kind::Oracle if low == "blob" && v.len() % 2 == 0 && v.chars().all(|c| c.is_ascii_hexdigit()) => {
            if v.is_empty() {
                "EMPTY_BLOB()".into()
            } else if v.len() <= 4000 {
                format!("TO_BLOB(HEXTORAW('{v}'))")
            } else {
                format!("{LOB_MARK}{v}{LOB_END}")
            }
        }
        Kind::Oracle if low.contains("clob") => {
            // (A literal holds 4000 bytes.)
            let cs: Vec<char> = v.chars().collect();
            cs.chunks(900).map(|c| format!("TO_CLOB({})", quote(&c.iter().collect::<String>()))).collect::<Vec<_>>().join(" || ")
        }
        Kind::Oracle if low.starts_with('n') => format!("N{}", quote(v)),
        _ => quote(v),
    }
}

const LOB_MARK: &str = "ZQBLOB_";
const LOB_END: &str = "_ZQ";

/// Oracle: a statement with big BLOBs in it, in a PL/SQL block that puts
/// them together from pieces first (unchanged when there are none).
pub fn with_lobs(sql: &str) -> String {
    if !sql.contains(LOB_MARK) {
        return sql.to_string();
    }
    let mut decl = String::new();
    let mut fill = String::new();
    let mut body = String::new();
    let mut rest = sql;
    let mut n = 0;
    while let Some(a) = rest.find(LOB_MARK) {
        let Some(len) = rest[a + LOB_MARK.len()..].find(LOB_END) else { break };
        let hex = &rest[a + LOB_MARK.len()..a + LOB_MARK.len() + len];
        n += 1;
        body.push_str(&rest[..a]);
        body.push_str(&format!("zq_b{n}"));
        decl.push_str(&format!("  zq_b{n} BLOB;\n"));
        fill.push_str(&format!("  DBMS_LOB.CREATETEMPORARY(zq_b{n}, TRUE);\n"));
        for piece in hex.as_bytes().chunks(32000) {
            fill.push_str(&format!("  DBMS_LOB.APPEND(zq_b{n}, TO_BLOB(HEXTORAW('{}')));\n", std::str::from_utf8(piece).unwrap_or("")));
        }
        rest = &rest[a + LOB_MARK.len() + len + LOB_END.len()..];
    }
    body.push_str(rest);
    format!("DECLARE\n{decl}BEGIN\n{fill}  {body};\nEND;")
}

fn low_bool(v: &str) -> Option<bool> {
    match v.trim().to_ascii_lowercase().as_str() {
        "true" | "t" | "1" => Some(true),
        "false" | "f" | "0" => Some(false),
        _ => None,
    }
}

/// `col = value`.
fn same(kind: Kind, c: &TCol, v: Option<&str>) -> String {
    let n = ident(kind, &c.name);
    let low = c.ty.to_ascii_lowercase();
    match (v, kind) {
        (None, _) => format!("{n} IS NULL"),
        (Some(v), Kind::ClickHouse) if ch_core(&low).starts_with("float") => format!("toString({n}) = {}", crate::db::ch::literal(v)),
        // (No type, no conversion in a comparison.)
        (Some(v), Kind::Sqlite) if low.is_empty() || low.contains("blob") => format!("CAST({n} AS TEXT) = '{}'", v.replace('\'', "''")),
        (Some(v), _) => format!("{n} = {}", literal(kind, &c.ty, Some(v))),
    }
}

fn addr(kind: Kind) -> &'static str {
    if kind == Kind::Postgres { "ctid" } else { "ROWID" }
}

impl Fit {
    fn name(&self) -> String {
        let t = ident(self.kind, &self.target.table);
        if self.target.schema.is_empty() { t } else { format!("{}.{t}", ident(self.kind, &self.target.schema)) }
    }

    /// The result's columns that come from the table: (place, how it's
    /// written in SQL).
    pub fn back_cols(&self) -> Vec<(usize, String)> {
        self.src
            .iter()
            .enumerate()
            .filter_map(|(i, s)| match s {
                Src::Col(k) => Some((i, ident(self.kind, &self.target.cols[*k].name))),
                Src::Addr => Some((i, addr(self.kind).to_string())),
                Src::Other => None,
            })
            .collect()
    }

    /// WHERE for a row with these values.
    fn at(&self, row: &[Option<String>]) -> String {
        let val = |i: usize| row.get(i).and_then(|v| v.as_deref());
        if let Some(i) = self.src.iter().position(|s| *s == Src::Addr) {
            let v = val(i).unwrap_or("");
            return if self.kind == Kind::Sqlite { format!("ROWID = {}", v.parse::<i64>().unwrap_or(-1)) } else { format!("{} = '{}'", addr(self.kind), v.replace('\'', "''")) };
        }
        let of = |k: usize| self.src.iter().position(|s| *s == Src::Col(k));
        let key: Vec<usize> = self.target.key.iter().filter_map(|n| self.target.cols.iter().position(|c| c.name == *n)).collect();
        let parts: Vec<String> = if key.is_empty() {
            self.target.cols.iter().enumerate().filter(|(_, c)| comparable(self.kind, &c.ty)).filter_map(|(k, c)| Some((c, val(of(k)?)))).filter(|(_, v)| v.is_none_or(|v| !stand_in(v))).map(|(c, v)| same(self.kind, c, v)).collect()
        } else {
            key.iter().filter_map(|&k| Some(same(self.kind, &self.target.cols[k], val(of(k)?)))).collect()
        };
        if parts.is_empty() { "1 = 0".into() } else { parts.join(" AND ") }
    }

    /// The statements for the drafts: rows deleted, changed, added — so a
    /// value freed by one can be taken by the next.
    pub fn ops(&self, rows: &[Vec<Option<String>>], d: &Drafts) -> Vec<(About, Op)> {
        let kind = self.kind;
        let tn = self.name();
        let list = self.back_cols().into_iter().map(|c| c.1).collect::<Vec<_>>().join(", ");
        let itself = matches!(kind, Kind::Postgres | Kind::Sqlite);
        let returning = if itself && !list.is_empty() { format!(" RETURNING {list}") } else { String::new() };
        // (MySQL tells of the rows that became different, ClickHouse of none.)
        let probe = |w: &str| matches!(kind, Kind::MySql | Kind::ClickHouse).then(|| format!("SELECT count(*) FROM {tn} WHERE {w}"));
        let mut out = Vec::new();
        for &r in &d.gone {
            let Some(row) = rows.get(r) else { continue };
            let w = self.at(row);
            let sql = match kind {
                Kind::ClickHouse => format!("ALTER TABLE {tn} DELETE WHERE {w} SETTINGS mutations_sync = 1"),
                _ => format!("DELETE FROM {tn} WHERE {w}"),
            };
            out.push((About::Gone(r), Op { sql, probe: probe(&w), back: Back::No, insert: false }));
        }
        let mut by_row: BTreeMap<usize, Vec<(usize, &Option<String>)>> = BTreeMap::new();
        for (&(r, c), v) in d.cells.iter().filter(|(k, _)| !d.gone.contains(&k.0)) {
            by_row.entry(r).or_default().push((c, v));
        }
        for (r, cells) in by_row {
            let Some(row) = rows.get(r) else { continue };
            let mut after = row.clone();
            let mut sets = Vec::new();
            for (c, v) in cells {
                let Some(Src::Col(k)) = self.src.get(c) else { continue };
                let col = &self.target.cols[*k];
                // (A column shown twice: once.)
                let set = format!("{} = {}", ident(kind, &col.name), literal(kind, &col.ty, v.as_deref()));
                for (i, s) in self.src.iter().enumerate() {
                    if *s == Src::Col(*k) {
                        after[i] = v.clone();
                    }
                }
                let head = format!("{} = ", ident(kind, &col.name));
                sets.retain(|s: &String| !s.starts_with(&head));
                sets.push(set);
            }
            if sets.is_empty() {
                continue;
            }
            let w = self.at(row);
            let sets = sets.join(", ");
            let sql = match kind {
                Kind::ClickHouse => format!("ALTER TABLE {tn} UPDATE {sets} WHERE {w} SETTINGS mutations_sync = 1"),
                _ => format!("UPDATE {tn} SET {sets} WHERE {w}{returning}"),
            };
            let back = if itself { Back::Itself } else { Back::Select(format!("SELECT {list} FROM {tn} WHERE {}", self.at(&after))) };
            let sql = if kind == Kind::Oracle { with_lobs(&sql) } else { sql };
            out.push((About::Changed(r), Op { sql, probe: probe(&w), back, insert: false }));
        }
        for (n, row) in d.filled() {
            let mut names = Vec::new();
            let mut vals = Vec::new();
            let mut after: Vec<Option<String>> = vec![None; self.src.len()];
            let mut given = BTreeSet::new();
            for (c, v) in row.iter().enumerate() {
                let Some(Src::Col(k)) = self.src.get(c) else { continue };
                let v = match v {
                    New::Unset => continue,
                    New::Null => None,
                    New::Text(s) => Some(s.as_str()),
                };
                if !given.insert(*k) {
                    continue;
                }
                let col = &self.target.cols[*k];
                names.push(ident(kind, &col.name));
                vals.push(literal(kind, &col.ty, v));
                after[c] = v.map(str::to_string);
            }
            let sql = format!("INSERT INTO {tn} ({}) VALUES ({}){returning}", names.join(", "), vals.join(", "));
            let key: Vec<usize> = self.target.key.iter().filter_map(|n| self.target.cols.iter().position(|c| c.name == *n)).collect();
            let select = |w: String| format!("SELECT {list} FROM {tn} WHERE {w}");
            let back = match kind {
                _ if itself => Back::Itself,
                _ if list.is_empty() => Back::No,
                Kind::Oracle => Back::Rowid(select("ROWID = ".into())),
                Kind::MySql if !key.is_empty() && key.iter().all(|k| given.contains(k)) => Back::Select(select(self.at(&after))),
                Kind::MySql if key.len() == 1 && self.target.cols[key[0]].auto => Back::Select(select(format!("{} = LAST_INSERT_ID()", ident(kind, &self.target.cols[key[0]].name)))),
                _ => Back::No,
            };
            // (In a block the new row's ROWID isn't told.)
            let (sql, back) = if kind == Kind::Oracle && sql.contains(LOB_MARK) { (with_lobs(&sql), Back::No) } else { (sql, back) };
            out.push((About::Added(n), Op { sql, probe: None, back, insert: true }));
        }
        out
    }
}

/// Text from the clipboard as a grid.
pub fn grid(text: &str) -> Vec<Vec<Option<String>>> {
    let text = text.strip_suffix('\n').unwrap_or(text);
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l).split('\t').map(|c| Some(c.to_string())).collect()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(sql: &str, d: Dialect) -> Plain {
        plain(sql, d).unwrap_or_else(|e| panic!("{sql}: {e}"))
    }

    #[test]
    fn plain_selects() {
        let x = p("select * from Orders o where id in (select id from a, b) order by 1 limit 5;", Dialect::Postgres);
        assert_eq!((x.schema, x.table.as_str(), x.items), (None, "orders", vec![Item::Star]));
        let x = p("select t.rowid, t.id, upper(name) n, \"Mixed\" as m, 1 from shop.items t", Dialect::Oracle);
        assert_eq!((x.schema.as_deref(), x.table.as_str()), (Some("SHOP"), "ITEMS"));
        assert_eq!(x.items, vec![Item::Addr, Item::Col("ID".into()), Item::Other, Item::Col("Mixed".into()), Item::Other]);
        p("select id, count(*) over (partition by x) from t", Dialect::Postgres);
        p("select a -- b, c\n from t for update", Dialect::Postgres);
        for s in [
            "select a, count(*) from t group by a",
            "select distinct a from t",
            "select * from t join u on 1 = 1",
            "select * from t, u",
            "select * from t union all select * from t",
            "select * from (select 1) x",
            "select * from f(1)",
            "select 1",
            "with x as (select 1) select * from x",
            "update t set a = 1",
            "show tables",
        ] {
            assert!(plain(s, Dialect::Postgres).is_err(), "{s}");
        }
    }

    fn target(key: &[&str]) -> Target {
        let c = |n: &str, ty: &str, auto: bool| TCol { name: n.into(), ty: ty.into(), nullable: n != "id", default: auto, auto, ins: true, upd: true };
        Target { schema: "s".into(), table: "t".into(), cols: vec![c("id", "integer", true), c("name", "text", false), c("qty", "numeric(10,2)", false), c("day", "date", false)], key: key.iter().map(|k| k.to_string()).collect(), insert: true, update: true, delete: true }
    }

    fn cols(n: &[&str]) -> Vec<Col> {
        n.iter().map(|n| Col { name: n.to_string(), ..Default::default() }).collect()
    }

    #[test]
    fn what_can_be_changed() {
        let star = p("select * from t", Dialect::Postgres);
        let all = cols(&["id", "name", "qty", "day"]);
        let f = fit(Kind::Postgres, &star, &all, target(&["id"])).unwrap();
        assert!(f.insert && f.update && f.delete && f.notes.is_empty());
        // No key column in the result: only new rows.
        let part = p("select name, qty from t", Dialect::Postgres);
        let f = fit(Kind::Postgres, &part, &cols(&["name", "qty"]), target(&["id"])).unwrap();
        assert!(f.insert && !f.update && !f.delete && f.notes[0].contains("id"), "{:?}", f.notes);
        // No key at all: every column's needed.
        assert!(fit(Kind::Postgres, &star, &all, target(&[])).unwrap().update);
        assert!(!fit(Kind::Postgres, &part, &cols(&["name", "qty"]), target(&[])).unwrap().update);
        // No rights: told at once.
        let none = Target { insert: false, update: false, delete: false, ..target(&["id"]) };
        let e = fit(Kind::Postgres, &star, &all, none).unwrap_err();
        assert!(e.contains("UPDATE") && e.contains("INSERT") && e.contains("DELETE"), "{e}");
        // The table's changed since.
        assert!(fit(Kind::Postgres, &star, &cols(&["id", "name"]), target(&["id"])).is_err());
    }

    fn edit(kind: Kind, key: &[&str]) -> Edit {
        let mut e = Edit::new(1, "c".into(), String::new());
        e.fit = Some(fit(kind, &p("select * from t", kind.dialect()), &cols(&["id", "name", "qty", "day"]), target(key)).unwrap());
        e
    }

    fn row(v: &[Option<&str>]) -> Vec<Option<String>> {
        v.iter().map(|x| x.map(str::to_string)).collect()
    }

    #[test]
    fn statements_of_a_commit() {
        let rows = vec![row(&[Some("1"), Some("it's"), Some("2.5"), None]), row(&[Some("2"), None, None, Some("2024-03-01")])];
        let mut e = edit(Kind::Postgres, &["id"]);
        e.set_old(0, 1, &rows[0][1], e.read(1, ""));
        e.set_old(0, 2, &rows[0][2], Some("1 234,5".into()));
        e.drafts.gone.insert(1);
        let k = e.add_row(4);
        e.drafts.new[k][1] = New::Text("новая".into());
        e.drafts.new[k][3] = New::Text("01.02.2024".into());
        e.add_row(4);
        assert_eq!(e.drafts.counts(), (1, 1, 1));
        let f = e.fit.as_ref().unwrap();
        let ops: Vec<String> = f.ops(&rows, &e.drafts).into_iter().map(|o| o.1.sql).collect();
        let ret = "RETURNING \"id\", \"name\", \"qty\", \"day\"";
        assert_eq!(ops[0], "DELETE FROM \"s\".\"t\" WHERE \"id\" = '2'");
        assert_eq!(ops[1], format!("UPDATE \"s\".\"t\" SET \"name\" = '', \"qty\" = '1234.5' WHERE \"id\" = '1' {ret}"));
        assert_eq!(ops[2], format!("INSERT INTO \"s\".\"t\" (\"name\", \"day\") VALUES ('новая', '2024-02-01') {ret}"));
        assert_eq!(ops.len(), 3, "an untouched new row isn't sent");
        // Put back as it was: not a change.
        e.set_old(0, 1, &rows[0][1], Some("it's".into()));
        assert!(!e.drafts.cells.contains_key(&(0, 1)));
        // No key: the row by all it has; a change of the key: by the old one.
        let mut e = edit(Kind::MySql, &[]);
        e.set_old(1, 0, &rows[1][0], Some("7".into()));
        let ops = e.fit.as_ref().unwrap().ops(&rows, &e.drafts);
        assert_eq!(ops[0].1.sql, "UPDATE `s`.`t` SET `id` = 7 WHERE `id` = 2 AND `name` IS NULL AND `qty` IS NULL AND `day` = '2024-03-01'");
        assert!(ops[0].1.probe.as_ref().unwrap().starts_with("SELECT count(*) FROM `s`.`t` WHERE `id` = 2"));
        assert!(matches!(&ops[0].1.back, Back::Select(s) if s.contains("`id` = 7")));
    }

    #[test]
    fn faults_told_before_sending() {
        let mut e = edit(Kind::Postgres, &["id"]);
        assert!(e.fault(2, Some("abc")).is_some() && e.fault(2, Some("1e5")).is_none() && e.fault(2, Some("NaN")).is_none());
        assert!(e.fault(0, None).is_some() && e.fault(1, None).is_none());
        e.drafts.cells.insert((0, 2), Some("x".into()));
        assert_eq!(e.check().unwrap().0, About::Changed(0));
        e.keep();
        e.drafts.cells.clear();
        e.back();
        assert_eq!(e.drafts.cells.len(), 1);
    }

    #[test]
    fn rows_pasted() {
        let mut e = edit(Kind::Postgres, &["id"]);
        let k = e.add_row(4);
        // A whole row: the identity makes itself.
        e.put_new(k, 2, &[0, 1, 2, 3], &[row(&[Some("1"), Some("a"), None, Some("")])], true);
        assert_eq!(e.drafts.new[0], vec![New::Unset, New::Text("a".into()), New::Null, New::Text(String::new())]);
        // Some cells, from where the focus is; more rows than there are.
        e.put_new(k, 1, &[0, 1, 2, 3], &grid("x\t5\ny\t\n"), false);
        assert_eq!(e.drafts.new[0][1..3], [New::Text("x".into()), New::Text("5".into())]);
        assert_eq!(e.drafts.new[1][1..3], [New::Text("y".into()), New::Unset]);
        assert_eq!(e.drafts.new.len(), 2);
    }

    #[test]
    fn values_for_their_types() {
        let l = |k, ty: &str, v: &str| literal(k, ty, Some(v));
        assert_eq!(l(Kind::Oracle, "DATE", "2024-03-01 10:20:30"), "TO_DATE('2024-03-01 10:20:30', 'YYYY-MM-DD HH24:MI:SS')");
        assert_eq!(l(Kind::Oracle, "DATE", "01.03.2024"), "TO_DATE('2024-03-01', 'YYYY-MM-DD')");
        assert_eq!(l(Kind::Oracle, "TIMESTAMP(6)", "2024-03-01 10:20:30.5"), "TO_TIMESTAMP('2024-03-01 10:20:30.5', 'YYYY-MM-DD HH24:MI:SS.FF9')");
        assert_eq!(l(Kind::Oracle, "TIMESTAMP(6) WITH TIME ZONE", "2024-03-01 10:20:30 +03:00"), "TO_TIMESTAMP_TZ('2024-03-01 10:20:30 +03:00', 'YYYY-MM-DD HH24:MI:SS TZH:TZM')");
        // (A zone stays: the server reads it.)
        assert_eq!(l(Kind::Postgres, "timestamp with time zone", "2024-03-01 10:20:30+03"), "'2024-03-01 10:20:30+03'");
        assert_eq!(l(Kind::Oracle, "NVARCHAR2(10)", "x"), "N'x'");
        assert_eq!(l(Kind::Oracle, "NUMBER(3)", "007"), "'007'");
        assert_eq!(l(Kind::MySql, "varchar(9)", "a\\b'"), "'a\\\\b'''");
        assert_eq!(l(Kind::ClickHouse, "Nullable(Bool)", "true"), "true");
        assert_eq!(l(Kind::Sqlite, "", "5"), "5");
        assert_eq!(l(Kind::Postgres, "integer[]", "{1,2}"), "'{1,2}'");
        assert!(stand_in("<12 bytes>") && !stand_in("<b>"));
    }
}
