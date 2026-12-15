//! A procedure's own names — variables, constants, parameters, cursors,
//! loops' records and counters, types, exceptions, local routines — in
//! PL/SQL, PL/pgSQL (the $$ body and its function's header) and MySQL's
//! routines: what each is declared as, for the card under the pointer and
//! for the hints.

use std::ops::Range;

use super::Dialect;
use super::lex::{self, Tk, Tok};
use crate::db::Relation;

#[derive(Clone, Debug, PartialEq)]
pub enum Sort {
    Variable,
    Constant,
    /// Its mode (IN, OUT, IN OUT…), empty when not given.
    Param(String),
    Cursor,
    /// A loop's record (FOR r IN cursor / (SELECT …)).
    Record,
    /// A loop's counter (FOR i IN 1..10).
    Counter,
    Type,
    Exception,
    Routine,
}

#[derive(Clone, Debug)]
pub struct Var {
    pub name: String,
    pub sort: Sort,
    /// As declared: the type ("orders.total%TYPE"), a cursor's query, what
    /// a loop goes over, a type's body, a routine's parameters.
    pub ty: String,
    /// %TYPE worked out: the column's or the variable's type.
    pub real: Option<String>,
    /// %ROWTYPE, a cursor's or a loop's record: its fields.
    pub row: Option<Relation>,
    pub default: Option<String>,
    pub not_null: bool,
    /// Where it's declared (bytes of the text) and its line (from 1).
    pub at: Range<usize>,
    pub line: usize,
    /// The routine it's in (None: the package's or the block's own).
    pub owner: Option<String>,
    /// The comment after it on its line.
    pub note: Option<String>,
}

impl Var {
    /// One line for the hints: its type and what it is.
    pub fn detail(&self) -> String {
        let what = self.what();
        let ty = self.real.as_deref().unwrap_or(&self.ty);
        match self.sort {
            Sort::Variable | Sort::Constant | Sort::Param(_) if !ty.is_empty() => format!("{} · {what}", cut(ty, 40)),
            _ => what,
        }
    }

    /// What it is, in words.
    pub fn what(&self) -> String {
        use crate::i18n::t;
        match &self.sort {
            Sort::Variable => t("переменная", "variable").into(),
            Sort::Constant => t("константа", "constant").into(),
            Sort::Param(m) if m.is_empty() => t("параметр", "parameter").into(),
            Sort::Param(m) => format!("{} {m}", t("параметр", "parameter")),
            Sort::Cursor => t("курсор", "cursor").into(),
            Sort::Record => t("запись цикла", "loop's record").into(),
            Sort::Counter => t("счётчик цикла", "loop's counter").into(),
            Sort::Type => t("тип", "type").into(),
            Sort::Exception => t("исключение", "exception").into(),
            Sort::Routine => t("подпрограмма", "subprogram").into(),
        }
    }
}

fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n { s.chars().take(n - 1).chain(['…']).collect() } else { s.to_string() }
}

/// Words a variable's or a parameter's name is followed by.
const TYPED: &[&str] = &[
    "CONSTANT", "NUMBER", "INTEGER", "INT", "PLS_INTEGER", "BINARY_INTEGER", "SIMPLE_INTEGER", "NATURAL", "NATURALN", "POSITIVE", "POSITIVEN", "SIGNTYPE", "VARCHAR2", "VARCHAR", "NVARCHAR2", "CHAR", "NCHAR",
    "CHARACTER", "DATE", "TIMESTAMP", "TIMESTAMPTZ", "TIME", "BOOLEAN", "BOOL", "CLOB", "NCLOB", "BLOB", "BFILE", "RAW", "LONG", "SYS_REFCURSOR", "TEXT", "BIGINT", "SMALLINT", "TINYINT", "MEDIUMINT", "NUMERIC",
    "DECIMAL", "DEC", "REAL", "FLOAT", "DOUBLE", "BINARY_FLOAT", "BINARY_DOUBLE", "RECORD", "JSON", "JSONB", "UUID", "INTERVAL", "XMLTYPE", "ROWID", "UROWID", "REFCURSOR", "SERIAL", "BIGSERIAL", "MONEY",
    "BYTEA", "INET", "CIDR", "MACADDR", "DATETIME", "YEAR", "BIT", "BINARY", "VARBINARY", "TINYTEXT", "MEDIUMTEXT", "LONGTEXT", "TINYBLOB", "MEDIUMBLOB", "LONGBLOB", "ENUM", "SET", "UNSIGNED", "ANYELEMENT",
    "VOID", "CURSOR",
];

const MODES: &[&str] = &["IN", "OUT", "INOUT", "NOCOPY", "VARIADIC"];

/// Where the names are looked for: the PL/pgSQL body the place is in (and
/// its function's header before it), else the place's statement when it
/// has a procedure's code.
fn scope(src: &str, at: usize, d: Dialect, blank_lines: bool) -> Option<Vec<Range<usize>>> {
    if d == Dialect::Postgres {
        let toks = lex::lex(src, d);
        if let Some(b) = toks.iter().find(|t| t.kind == Tk::Str && t.start < at && at < t.end && src[t.start..].starts_with('$')) {
            let s = &src[b.start..b.end];
            let tag = &s[..s[1..].find('$').map_or(1, |i| i + 2)];
            let inner = b.start + tag.len()..if s.len() >= 2 * tag.len() && s.ends_with(tag) { b.end - tag.len() } else { b.end };
            let stmt = super::statement_at(src, b.start, d, false).unwrap_or(b.start..b.start);
            return Some(vec![stmt.start..b.start, inner]);
        }
        // The header of a function: its parameters.
        let stmt = super::statement_at(src, at, d, blank_lines)?;
        return routine_head(&src[stmt.clone()]).then(|| vec![stmt]);
    }
    let stmt = super::statement_at(src, at, d, blank_lines)?;
    let text = &src[stmt.clone()];
    let code = match d {
        Dialect::Oracle => super::is_plsql_block(text.trim(), d) || routine_head(text),
        Dialect::MySql => super::is_routine_body(text, d) || routine_head(text),
        _ => false,
    };
    code.then(|| vec![stmt])
}

/// CREATE [OR REPLACE] FUNCTION / PROCEDURE …
fn routine_head(text: &str) -> bool {
    let words: Vec<String> = text.split_whitespace().take(6).map(|w| w.to_ascii_uppercase()).collect();
    words.first().is_some_and(|w| w == "CREATE") && words.iter().any(|w| w.starts_with("FUNCTION") || w.starts_with("PROCEDURE"))
}

fn key(s: &str) -> String {
    super::unquote_any(s).to_lowercase()
}

/// The text of `toks[a..b]` as written, comments out, spaces one.
fn spaced(src: &str, toks: &[Tok]) -> String {
    let mut out = String::new();
    let mut last: Option<usize> = None;
    for t in toks {
        if last.is_some_and(|e| e < t.start) && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(t.text(src));
        last = Some(t.end);
    }
    out
}

/// Every name declared in the parts (in order).
fn declared(src: &str, parts: &[Range<usize>], d: Dialect, rels: &[Relation]) -> Vec<Var> {
    let mut out: Vec<Var> = Vec::new();
    for part in parts {
        let toks: Vec<Tok> = lex::lex(&src[part.clone()], d).into_iter().filter(|t| !t.trivia()).map(|t| Tok { start: t.start + part.start, end: t.end + part.start, ..t }).collect();
        scan(src, &toks, &mut out);
    }
    // %TYPE and %ROWTYPE worked out, rows of cursors and loops.
    let all = out.clone();
    for v in &mut out {
        work_out(v, &all, d, rels, 0);
    }
    out
}

fn scan(src: &str, toks: &[Tok], out: &mut Vec<Var>) {
    let up = |j: usize| toks.get(j).filter(|t| matches!(t.kind, Tk::Word | Tk::Keyword)).map(|t| t.text(src).to_ascii_uppercase());
    let kind = |j: usize| toks.get(j).map(|t| t.kind);
    let is = |j: usize, s: &str| toks.get(j).is_some_and(|t| t.text(src).eq_ignore_ascii_case(s));
    // The bracket each one's in (its index).
    let mut open_of: Vec<Option<usize>> = vec![None; toks.len()];
    let mut stack: Vec<usize> = Vec::new();
    for (j, t) in toks.iter().enumerate() {
        open_of[j] = stack.last().copied();
        match t.kind {
            Tk::Open => stack.push(j),
            Tk::Close => {
                stack.pop();
            }
            _ => {}
        }
    }
    // The routine a place is in: the last header before it.
    let mut owner: Option<String> = None;
    let starts: Vec<usize> = src.match_indices('\n').map(|(i, _)| i).collect();
    let line = |p: usize| starts.partition_point(|&i| i < p) + 1;
    let note = |p: usize| -> Option<String> {
        let end = src[p..].find('\n').map_or(src.len(), |i| p + i);
        let rest = &src[p..end];
        let c = rest.find("--")?;
        let n = rest[c + 2..].trim();
        (!n.is_empty()).then(|| n.to_string())
    };
    // Up to the declaration's end: ";" at its level (or "," / ")" for a
    // parameter), stopping before `stop` words too.
    let till = |from: usize, param: bool, stop: &[&str]| -> usize {
        let mut depth = 0i32;
        let mut j = from;
        while j < toks.len() {
            match toks[j].kind {
                Tk::Open => depth += 1,
                Tk::Close if depth == 0 => return j,
                Tk::Close => depth -= 1,
                Tk::Semi if depth == 0 => return j,
                Tk::Comma if depth == 0 && param => return j,
                _ if depth == 0 && up(j).is_some_and(|w| stop.contains(&w.as_str())) => return j,
                _ => {}
            }
            j += 1;
        }
        j
    };
    for j in 0..toks.len() {
        let t = toks[j];
        if !matches!(t.kind, Tk::Word | Tk::Quoted) {
            continue;
        }
        let prev = j.checked_sub(1).and_then(up);
        let next = up(j + 1);
        let name = super::unquote_any(t.text(src)).to_string();
        let mut v = Var { name, sort: Sort::Variable, ty: String::new(), real: None, row: None, default: None, not_null: false, at: t.start..t.end, line: line(t.start), owner: owner.clone(), note: None };
        let after_end = j >= 2 && up(j - 2).as_deref() == Some("END");
        match prev.as_deref() {
            Some("FUNCTION" | "PROCEDURE") if !after_end => {
                // (A dotted name: schema.name — the last part's the routine.)
                let mut k = j;
                while kind(k + 1) == Some(Tk::Dot) && matches!(kind(k + 2), Some(Tk::Word | Tk::Quoted)) {
                    k += 2;
                }
                let name = super::unquote_any(toks[k].text(src)).to_string();
                owner = Some(name.clone());
                let e = till(k + 1, false, &["IS", "AS", "BEGIN", "LANGUAGE"]);
                v = Var { name, sort: Sort::Routine, ty: spaced(src, &toks[k + 1..e]), at: toks[k].start..toks[k].end, line: line(toks[k].start), owner: None, ..v };
                out.push(v);
                continue;
            }
            Some("CURSOR") if !is(j + 1, "%") => {
                let e = till(j + 1, false, &[]);
                let body = &toks[j + 1..e];
                let is_at = body.iter().position(|t| matches!(t.text(src).to_ascii_uppercase().as_str(), "IS" | "FOR"));
                let (args, query) = match is_at {
                    Some(i) => (spaced(src, &body[..i]), spaced(src, &body[i + 1..])),
                    None => (String::new(), spaced(src, body)),
                };
                v.sort = Sort::Cursor;
                v.ty = if args.is_empty() { query } else { format!("{args} {query}") };
                v.note = note(toks[e.min(toks.len() - 1)].end);
                out.push(v);
                continue;
            }
            Some("TYPE" | "SUBTYPE") if j >= 2 && !is(j - 2, "%") && matches!(next.as_deref(), Some("IS" | "AS")) => {
                let e = till(j + 2, false, &[]);
                v.sort = Sort::Type;
                v.ty = spaced(src, &toks[j + 2..e]);
                out.push(v);
                continue;
            }
            Some("FOR") if next.as_deref() == Some("IN") => {
                let e = till(j + 2, false, &["LOOP"]);
                let over = &toks[j + 2..e];
                let text = spaced(src, over);
                let counter = text.contains("..");
                v.sort = if counter { Sort::Counter } else { Sort::Record };
                v.ty = text;
                out.push(v);
                continue;
            }
            _ => {}
        }
        // MySQL: DECLARE c CURSOR FOR …; DECLARE x CONDITION FOR …
        if prev.as_deref() == Some("DECLARE") && next.as_deref() == Some("CURSOR") {
            let e = till(j + 2, false, &[]);
            v.sort = Sort::Cursor;
            v.ty = spaced(src, &toks[(j + 3).min(e)..e]);
            out.push(v);
            continue;
        }
        let after_decl = j == 0 || matches!(kind(j - 1), Some(Tk::Semi | Tk::Open | Tk::Comma)) || matches!(prev.as_deref(), Some("DECLARE" | "IS" | "AS"));
        // PostgreSQL's and MySQL's parameters: the mode first (IN p_id INT).
        let mode_first = prev.as_deref().is_some_and(|p| MODES.contains(&p)) && j >= 2 && matches!(kind(j - 2), Some(Tk::Open | Tk::Comma));
        if next.as_deref() == Some("EXCEPTION") && after_decl && is(j + 2, ";") {
            v.sort = Sort::Exception;
            out.push(v);
            continue;
        }
        let typed = next.as_deref().is_some_and(|n| TYPED.contains(&n) || MODES.contains(&n))
            || (matches!(kind(j + 1), Some(Tk::Word | Tk::Quoted)) && (is(j + 2, "%") || (kind(j + 2) == Some(Tk::Dot) && is(j + 4, "%"))))
            // A type of one's own: "v t_list;" "v pkg.t_rec := …"
            || (prev.as_deref().is_some_and(|p| matches!(p, "DECLARE" | "IS" | "AS")) || kind(j.wrapping_sub(1)) == Some(Tk::Semi)) && matches!(kind(j + 1), Some(Tk::Word | Tk::Quoted)) && {
                let mut k = j + 2;
                while kind(k) == Some(Tk::Dot) {
                    k += 2;
                }
                is(k, ";") || is(k, ":=")
            };
        if !(typed && (after_decl || mode_first)) || prev.as_deref() == Some("SELECT") {
            continue;
        }
        // In brackets: a routine's or a cursor's parameter (a record's
        // fields aren't variables).
        let mut param = false;
        if let Some(o) = open_of[j] {
            let before = |k: usize| o.checked_sub(k).and_then(up);
            let named = before(2).is_some_and(|w| matches!(w.as_str(), "FUNCTION" | "PROCEDURE" | "CURSOR")) || (kind(o.wrapping_sub(2)) == Some(Tk::Dot) && before(4).is_some_and(|w| matches!(w.as_str(), "FUNCTION" | "PROCEDURE")));
            if !named {
                continue;
            }
            param = true;
        }
        let e = till(j + 1, param, &[]);
        let body = &toks[j + 1..e];
        // The mode, CONSTANT; then the type up to := / DEFAULT.
        let mut k = 0;
        let mut mode: Vec<String> = Vec::new();
        if mode_first {
            mode.push(prev.clone().unwrap_or_default());
        }
        let mut constant = false;
        while let Some(w) = body.get(k).map(|t| t.text(src).to_ascii_uppercase()) {
            if MODES.contains(&w.as_str()) {
                if w != "NOCOPY" {
                    mode.push(w);
                }
            } else if w == "CONSTANT" {
                constant = true;
            } else {
                break;
            }
            k += 1;
        }
        let rest = &body[k.min(body.len())..];
        let split = rest.iter().position(|t| t.text(src) == ":=" || t.text(src).eq_ignore_ascii_case("DEFAULT"));
        let ty_toks = &rest[..split.unwrap_or(rest.len())];
        let mut ty = spaced(src, ty_toks);
        let upper = ty.to_ascii_uppercase();
        if let Some(i) = upper.find(" NOT NULL").or_else(|| upper.starts_with("NOT NULL").then_some(0)) {
            v.not_null = true;
            ty = format!("{}{}", &ty[..i], &ty[i + if i == 0 { 8 } else { 9 }..]).trim().to_string();
        }
        v.ty = ty;
        v.default = split.map(|s| spaced(src, &rest[s + 1..])).filter(|s| !s.is_empty());
        v.sort = if param || mode_first { Sort::Param(mode.join(" ")) } else if constant { Sort::Constant } else { Sort::Variable };
        let end_at = toks.get(e).map_or(t.end, |x| x.end);
        v.note = note(end_at);
        out.push(v);
    }
}

/// %TYPE / %ROWTYPE and the rows of cursors and loops, from the tables
/// and the other names.
fn work_out(v: &mut Var, all: &[Var], d: Dialect, rels: &[Relation], depth: usize) {
    if depth > 3 {
        return;
    }
    let upper = v.ty.to_ascii_uppercase();
    let find_rel = |name: &str| -> Option<&Relation> {
        let parts: Vec<&str> = name.split('.').map(str::trim).collect();
        let (schema, table) = match parts.as_slice() {
            [t] => (None, *t),
            [s, t] => (Some(*s), *t),
            _ => return None,
        };
        let t = key(table);
        rels.iter().find(|r| key(&r.name) == t && schema.is_none_or(|s| key(&r.schema) == key(s)))
    };
    let others = |name: &str| -> Option<Var> {
        let k = key(name);
        let mut o = all.iter().filter(|x| key(&x.name) == k && x.at != v.at).min_by_key(|x| (x.owner != v.owner, x.at.start > v.at.start))?.clone();
        work_out(&mut o, all, d, rels, depth + 1);
        Some(o)
    };
    let query_row = |q: &str, title: &str| -> Option<Relation> {
        let cols = super::complete::query_columns_in(q, d, &[rels]);
        (!cols.is_empty()).then(|| Relation { schema: String::new(), name: title.to_string(), cols, ..Default::default() })
    };
    match v.sort {
        Sort::Variable | Sort::Constant | Sort::Param(_) => {
            if let Some(base) = upper.strip_suffix("%TYPE").map(|_| v.ty[..v.ty.len() - 5].trim().to_string()) {
                if let Some((t, c)) = base.rsplit_once('.') {
                    if let Some(r) = find_rel(t) {
                        v.real = r.cols.iter().find(|(n, _)| key(n) == key(c)).map(|(_, ty)| ty.clone());
                    }
                }
                if v.real.is_none() && !base.contains('.') {
                    v.real = others(&base).map(|o| o.real.unwrap_or(o.ty));
                }
            } else if let Some(base) = upper.strip_suffix("%ROWTYPE").map(|_| v.ty[..v.ty.len() - 8].trim().to_string()) {
                v.row = find_rel(&base).cloned().or_else(|| others(&base).and_then(|c| c.row.or_else(|| (c.sort == Sort::Cursor).then(|| query_row(&c.ty, &c.name)).flatten())));
            }
        }
        Sort::Cursor => {
            let q = v.ty.find(|c: char| c.is_ascii_alphabetic()).map_or("", |i| &v.ty[i..]);
            let q = ["SELECT", "WITH"].iter().filter_map(|w| upper.find(w)).min().map_or(q, |i| &v.ty[i..]);
            v.row = query_row(q, &v.name);
        }
        Sort::Record => {
            let over = v.ty.trim();
            if over.starts_with('(') {
                v.row = query_row(over.trim_start_matches('(').trim_end_matches(')'), &v.name);
            } else if upper.starts_with("SELECT") || upper.starts_with("WITH") {
                v.row = query_row(over, &v.name);
            } else {
                let cursor = over.split(|c: char| c == '(' || c.is_whitespace()).next().unwrap_or("");
                v.row = others(cursor).and_then(|c| c.row);
            }
        }
        _ => {}
    }
}

/// The routine (its header's name) a place is in.
fn owner_at(vars: &[Var], at: usize) -> Option<String> {
    vars.iter().filter(|v| v.sort == Sort::Routine && v.at.start <= at).max_by_key(|v| v.at.start).map(|v| v.name.clone())
}

/// The name at `at` when it's one declared in its procedure.
pub fn at(src: &str, at: usize, d: Dialect, rels: &[Relation], blank_lines: bool) -> Option<(Range<usize>, Var)> {
    if src.len() > 2_000_000 {
        return None;
    }
    let parts = scope(src, at, d, blank_lines)?;
    // (Inside a $$ body the whole is one string: its own words then.)
    let word = |r: &Range<usize>| {
        let s = &src[r.clone()];
        let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '#';
        let a = s[..at - r.start].char_indices().rev().take_while(|(_, c)| is_word(*c)).last().map_or(at, |(i, _)| r.start + i);
        let z = s[at - r.start..].char_indices().find(|(_, c)| !is_word(*c)).map_or(r.end, |(i, _)| at + i);
        (a < z).then_some(a..z)
    };
    let part = parts.iter().find(|p| p.start <= at && at <= p.end)?;
    let range = word(part)?;
    // Not in a string or a comment of the code, nor after a dot.
    let inner: Vec<Tok> = lex::lex(&src[part.clone()], d).into_iter().map(|t| Tok { start: t.start + part.start, end: t.end + part.start, ..t }).collect();
    let here = inner.iter().find(|t| t.start <= range.start && range.start < t.end)?;
    if !matches!(here.kind, Tk::Word | Tk::Quoted | Tk::Keyword) || inner.iter().rev().find(|t| t.end <= range.start && !t.trivia()).is_some_and(|t| t.kind == Tk::Dot) {
        return None;
    }
    let vars = declared(src, &parts, d, rels);
    let name = key(&src[range.clone()]);
    let mine = owner_at(&vars, range.start);
    let found = vars.iter().filter(|v| key(&v.name) == name).min_by_key(|v| {
        // Its own routine's first, then the block's or package's; the
        // nearest before it.
        let own = if v.owner == mine && v.owner.is_some() { 0 } else if v.owner.is_none() { 1 } else { 2 };
        (own, v.at.start > range.start, if v.at.start <= range.start { range.start - v.at.start } else { v.at.start - range.start })
    })?;
    // (Another routine's own: not seen here.)
    if found.owner.is_some() && found.owner != mine && found.sort != Sort::Routine {
        return None;
    }
    Some((range, found.clone()))
}

/// The names seen at `at` (its routine's and the block's), for the hints.
pub fn seen(src: &str, at: usize, d: Dialect, rels: &[Relation], blank_lines: bool) -> Vec<Var> {
    if src.len() > 2_000_000 {
        return Vec::new();
    }
    let Some(parts) = scope(src, at, d, blank_lines) else { return Vec::new() };
    let vars = declared(src, &parts, d, rels);
    let mine = owner_at(&vars, at);
    let mut out: Vec<Var> = Vec::new();
    for v in vars.into_iter().filter(|v| v.at.end < at && (v.owner.is_none() || v.owner == mine)) {
        // (The later of the same name hides the earlier.)
        out.retain(|o| key(&o.name) != key(&v.name));
        out.push(v);
    }
    out
}

/// Whether `at` is in a PL/pgSQL body (a $$ string).
pub fn in_body(src: &str, at: usize, d: Dialect) -> bool {
    d == Dialect::Postgres && lex::lex(src, d).iter().any(|t| t.kind == Tk::Str && t.start < at && at < t.end && src[t.start..].starts_with('$'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(name: &str, cols: &[(&str, &str)]) -> Relation {
        Relation { schema: "shop".into(), name: name.into(), cols: cols.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), ..Default::default() }
    }

    fn var(src: &str, word: &str, nth: usize, d: Dialect) -> Option<Var> {
        let at = src.match_indices(word).nth(nth).unwrap().0 + 1;
        let rels = vec![rel("orders", &[("id", "NUMBER(10)"), ("total", "NUMBER(12,2)"), ("note", "VARCHAR2(200)")])];
        super::at(src, at, d, &rels, true).map(|x| x.1)
    }

    const PKG: &str = "create or replace package body shop.orders_api is
  g_count pls_integer := 0; -- calls so far
  e_none exception;
  cursor c_big(p_min number) is select id, total from orders where total > p_min;
  type t_ids is table of number index by pls_integer;

  procedure add_order(p_id in number, p_total in out nocopy orders.total%type, p_note varchar2 default 'x') is
    v_total orders.total%type := 0;
    c_max constant number(10) not null := 100;
    v_row orders%rowtype;
    v_copy v_total%type;
    v_ids t_ids;
  begin
    for r in c_big(10) loop
      v_total := v_total + r.total;
    end loop;
    for i in 1 .. 10 loop
      null;
    end loop;
    g_count := g_count + p_id + c_max;
    v_ids(1) := 1;
  end add_order;

  function other(p_id number) return number is
    v_total varchar2(10);
  begin
    return v_total;
  end other;
end orders_api;
/
";

    #[test]
    fn plsql_package() {
        let d = Dialect::Oracle;
        let v = var(PKG, "v_total", 1, d).unwrap();
        assert_eq!((v.sort.clone(), v.ty.as_str(), v.real.as_deref(), v.default.as_deref(), v.owner.as_deref(), v.line), (Sort::Variable, "orders.total%type", Some("NUMBER(12,2)"), Some("0"), Some("add_order"), 8));
        // The other routine's own of the same name.
        let v = var(PKG, "v_total", 4, d).unwrap();
        assert_eq!((v.ty.as_str(), v.owner.as_deref()), ("varchar2(10)", Some("other")));
        let p = var(PKG, "p_total", 0, d).unwrap();
        assert_eq!((p.sort.clone(), p.ty.as_str(), p.real.as_deref()), (Sort::Param("IN OUT".into()), "orders.total%type", Some("NUMBER(12,2)")));
        let p = var(PKG, "p_note", 0, d).unwrap();
        assert_eq!((p.sort.clone(), p.ty.as_str(), p.default.as_deref()), (Sort::Param(String::new()), "varchar2", Some("'x'")));
        // Used in the body: the parameter of its own routine.
        let p = var(PKG, "p_id + c_max", 0, d).unwrap();
        assert_eq!((p.name.as_str(), p.owner.as_deref(), p.ty.as_str()), ("p_id", Some("add_order"), "number"));
        let c = var(PKG, "c_max", 1, d).unwrap();
        assert_eq!((c.sort.clone(), c.ty.as_str(), c.not_null, c.default.as_deref()), (Sort::Constant, "number(10)", true, Some("100")));
        let g = var(PKG, "g_count", 2, d).unwrap();
        assert_eq!((g.sort.clone(), g.ty.as_str(), g.owner, g.note.as_deref(), g.line), (Sort::Variable, "pls_integer", None, Some("calls so far"), 2));
        assert_eq!(var(PKG, "e_none", 0, d).unwrap().sort, Sort::Exception);
        let c = var(PKG, "c_big", 1, d).unwrap();
        assert_eq!(c.sort, Sort::Cursor);
        assert!(c.ty.starts_with("(p_min number) select id"), "{}", c.ty);
        assert_eq!(c.row.as_ref().map(|r| r.cols.iter().map(|x| x.0.as_str()).collect::<Vec<_>>()), Some(vec!["id", "total"]));
        let r = var(PKG, "r.total", 0, d).unwrap();
        assert_eq!((r.sort.clone(), r.ty.as_str()), (Sort::Record, "c_big(10)"));
        assert_eq!(r.row.map(|r| r.cols.len()), Some(2));
        let i = var(PKG, "i in", 0, d).unwrap();
        assert_eq!((i.sort, i.ty.as_str()), (Sort::Counter, "1 .. 10"));
        let row = var(PKG, "v_row", 0, d).unwrap();
        assert_eq!(row.row.map(|r| r.cols.len()), Some(3));
        assert_eq!(var(PKG, "v_copy", 0, d).unwrap().real.as_deref(), Some("NUMBER(12,2)"));
        assert_eq!(var(PKG, "t_ids", 1, d).unwrap().sort, Sort::Type);
        assert_eq!(var(PKG, "v_ids", 0, d).unwrap().ty, "t_ids");
        // A column after a dot, the routine's name: not a variable.
        assert!(var(PKG, "r.total", 0, d).is_some_and(|v| v.name == "r"));
        assert!(var(PKG, "total > p_min", 0, d).is_none());
        let seen = seen(PKG, PKG.find("g_count := g_count").unwrap(), d, &[], true);
        let names: Vec<&str> = seen.iter().map(|v| v.name.as_str()).collect();
        assert!(names.contains(&"v_total") && names.contains(&"p_id") && names.contains(&"g_count") && names.contains(&"c_max"), "{names:?}");
    }

    #[test]
    fn plsql_block_and_plain_sql() {
        let d = Dialect::Oracle;
        let src = "declare\n  n number := 5;\nbegin\n  dbms_output.put_line(n);\nend;\n/\nselect n from t;\n";
        let v = var(src, "n)", 0, d).unwrap();
        assert_eq!((v.ty.as_str(), v.default.as_deref()), ("number", Some("5")));
        assert!(var(src, "n from", 0, d).is_none(), "plain SQL has no variables");
        // A table's columns aren't parameters.
        assert!(var("create table t (id number, name varchar2(10));\n", "id", 0, d).is_none());
    }

    #[test]
    fn plpgsql_body_and_header() {
        let d = Dialect::Postgres;
        let src = "create or replace function add_total(p_id integer, out p_sum numeric, variadic p_rest int[]) returns numeric language plpgsql as $$\ndeclare\n  v_n int := 0;\n  r record;\nbegin\n  for r in select id from orders loop\n    v_n := v_n + 1;\n  end loop;\n  p_sum := v_n + p_id;\nend;\n$$;\n";
        let v = var(src, "v_n + 1", 0, d).unwrap();
        assert_eq!((v.sort.clone(), v.ty.as_str(), v.default.as_deref()), (Sort::Variable, "int", Some("0")));
        let p = var(src, "p_id;", 0, d).unwrap();
        assert_eq!((p.sort.clone(), p.ty.as_str()), (Sort::Param(String::new()), "integer"));
        let p = var(src, "p_sum :=", 0, d).unwrap();
        assert_eq!((p.sort.clone(), p.ty.as_str()), (Sort::Param("OUT".into()), "numeric"));
        let r = var(src, "r in", 0, d).unwrap();
        assert_eq!(r.sort, Sort::Record);
        assert!(in_body(src, src.find("v_n :=").unwrap(), d));
        let names: Vec<String> = seen(src, src.find("p_sum :=").unwrap(), d, &[], true).into_iter().map(|v| v.name).collect();
        assert!(names.contains(&"v_n".to_string()) && names.contains(&"p_id".to_string()), "{names:?}");
    }

    #[test]
    fn every_place_of_the_samples() {
        for (file, d) in [("examples/seed/ora.sql", Dialect::Oracle), ("examples/seed/pg.sql", Dialect::Postgres), ("examples/seed/my.sql", Dialect::MySql)] {
            let Ok(src) = std::fs::read_to_string(file) else { continue };
            let mut found = 0;
            for (i, _) in src.char_indices().step_by(3) {
                found += usize::from(at(&src, i, d, &[], true).is_some());
                let _ = seen(&src, i, d, &[], true);
            }
            assert!(found > 0 || d == Dialect::MySql, "{file}: no names found");
        }
    }

    #[test]
    fn big_package_stays_quick() {
        let one = "  procedure p_N(p_id number) is\n    v_a number := 0;\n    v_b varchar2(10);\n  begin\n    v_a := v_a + p_id;\n    select count(*) into v_a from orders where id = p_id;\n  end p_N;\n";
        let body: String = (0..600).map(|i| one.replace('N', &i.to_string())).collect();
        let src = format!("create or replace package body big is\n{body}end big;\n/\n");
        let t = std::time::Instant::now();
        let at = src.len() - 40;
        let v = seen(&src, at, Dialect::Oracle, &[], true);
        assert!(v.iter().any(|v| v.name == "v_a"));
        let took = t.elapsed();
        eprintln!("{} KB: {took:?}", src.len() / 1024);
        assert!(took < std::time::Duration::from_millis(150), "{took:?}");
    }

    #[test]
    fn mysql_routine() {
        let d = Dialect::MySql;
        let src = "CREATE PROCEDURE add_total(IN p_id INT, OUT p_sum DECIMAL(10,2))\nBEGIN\n  DECLARE v_n INT DEFAULT 0;\n  DECLARE c CURSOR FOR SELECT id FROM orders;\n  SET p_sum = v_n + p_id;\nEND";
        let v = var(src, "v_n +", 0, d).unwrap();
        assert_eq!((v.ty.as_str(), v.default.as_deref()), ("INT", Some("0")));
        let p = var(src, "p_sum =", 0, d).unwrap();
        assert_eq!((p.sort.clone(), p.ty.as_str()), (Sort::Param("OUT".into()), "DECIMAL(10,2)"));
        assert_eq!(var(src, "c CURSOR", 0, d).unwrap().sort, Sort::Cursor);
    }
}
