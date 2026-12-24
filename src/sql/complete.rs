//! Hints while typing: after "alias." its table's columns, after FROM /
//! JOIN tables, after JOIN … ON a join condition guessed from column names,
//! elsewhere columns of the tables in scope, keywords, functions and a few
//! snippets. Items are ranked: starts-with first, then contains.

use std::ops::Range;

use super::lex::{self, Tk, Tok};
use super::{Case, Dialect};
use crate::db::{Relation, Routine};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A routine's parameter by name (`p_id => `).
    Param,
    /// From the query's own SELECT (GROUP BY, ORDER BY), an aggregate (HAVING).
    Expr,
    Join,
    /// A table's partition in `PARTITION (…)`.
    Partition,
    /// A column's value seen in its table (`status = '…`).
    Value,
    /// The query's next clause (GROUP BY at its end, HAVING after it…).
    Clause,
    /// A procedure's own: a variable, a parameter, a cursor…
    Var,
    Column,
    Table,
    Schema,
    Snippet,
    Keyword,
    Function,
}

impl Kind {
    pub fn icon(self) -> &'static str {
        match self {
            Kind::Param => "≔",
            Kind::Expr => "≡",
            Kind::Join => "⋈",
            Kind::Partition => "◫",
            Kind::Value => "◦",
            Kind::Clause => "¶",
            Kind::Var => "v",
            Kind::Column => "▸",
            Kind::Table => "▦",
            Kind::Schema => "📂",
            Kind::Snippet => "✂",
            Kind::Keyword => "k",
            Kind::Function => "ƒ",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub label: String,
    /// What replaces the word typed; "$0" marks where the cursor goes.
    pub insert: String,
    pub kind: Kind,
    pub detail: String,
}

#[derive(Clone, Debug)]
pub struct Hints {
    /// The word being typed (replaced by the item).
    pub range: Range<usize>,
    pub items: Vec<Item>,
}

/// A hint put in the middle of a word takes the rest of it too
/// (`cust|omer_id` + customer_name → customer_name), and the bracket or
/// the `=>` already after it isn't doubled. The range it replaces, what's
/// put in, how far after it the caret goes.
pub fn fitted(text: &str, r: Range<usize>, insert: &str) -> (Range<usize>, String, usize) {
    let is_word = |c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '#';
    let typed = &text[r.clone()];
    let rest_len: usize = text[r.end..].chars().take_while(|c| is_word(*c)).map(char::len_utf8).sum();
    let rest = text[r.end..r.end + rest_len].to_lowercase();
    let bare = insert.split("$0").next().unwrap_or(insert).trim_end_matches(['(', ' ', '=', '>']).to_lowercase();
    let in_word = typed.chars().next_back().is_some_and(is_word);
    // (The hint's own end there already: "|total" + total, too.)
    let tail = !rest.is_empty() && bare.trim_end_matches(['"', '`', ']']).ends_with(&rest);
    // A clause typed right before ("na|from t"): another word, not its rest.
    let clause = !typed.ends_with('_') && matches!(rest.as_str(), "from" | "where" | "join" | "on" | "and" | "or" | "group" | "order" | "having" | "union" | "select");
    let takes = tail || !clause && (in_word || typed.is_empty() && text[..r.start].ends_with('.'));
    let r = if takes { r.start..r.end + rest_len } else { r };
    let after = &text[r.end..];
    if let Some(name) = insert.strip_suffix("($0)").filter(|_| after.starts_with('(')) {
        return (r, name.to_string(), 1);
    }
    if let Some(name) = insert.strip_suffix(" => $0").filter(|_| after.trim_start_matches(' ').starts_with("=>")) {
        return (r, name.to_string(), 0);
    }
    (r, insert.to_string(), 0)
}

#[cfg(test)]
mod fitted_tests {
    /// "|" the caret, the word before it typed; the result with the caret.
    fn put(text: &str, insert: &str) -> String {
        let at = text.find('|').unwrap();
        let mut s = text.replace('|', "");
        let a = s[..at].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_').last().map_or(at, |x| x.0);
        let (r, ins, skip) = super::fitted(&s, a..at, insert);
        let mark = ins.find("$0");
        let ins = ins.replace("$0", "");
        s.replace_range(r.clone(), &ins);
        s.insert(r.start + mark.unwrap_or(ins.len()) + skip, '|');
        s
    }

    #[test]
    fn the_rest_of_the_word_goes() {
        assert_eq!(put("select cust|omer_id, b from t", "customer_id"), "select customer_id|, b from t");
        assert_eq!(put("select cust|omer_id from t", "customer_name"), "select customer_name| from t");
        assert_eq!(put("select c.to|tal_sum from t", "\"TotalSum\""), "select c.\"TotalSum\"| from t");
        assert_eq!(put("select c.|total from t", "note"), "select c.note| from t");
        assert_eq!(put("select им|я from t", "имя_полное"), "select имя_полное| from t");
        // At a word's end, or before another one: nothing more taken.
        assert_eq!(put("select na| from t", "name"), "select name| from t");
        assert_eq!(put("select |from t", "name"), "select name|from t");
        assert_eq!(put("select na|from t", "name"), "select name|from t");
        assert_eq!(put("select valid_|from from t", "valid_from"), "select valid_from| from t");
        assert_eq!(put("select na|.x", "name"), "select name|.x");
    }

    #[test]
    fn brackets_and_arrows_not_doubled() {
        assert_eq!(put("select cou|nt(id)", "count($0)"), "select count(|id)");
        assert_eq!(put("select cou|", "count($0)"), "select count(|)");
        assert_eq!(put("f(p_|id => 5)", "p_id => $0"), "f(p_id| => 5)");
    }
}

/// Tables' partitions known so far, by (schema, table) in lower case.
pub type Parts = std::collections::BTreeMap<(String, String), Vec<crate::db::Part>>;
pub static NO_PARTS: Parts = Parts::new();

/// Columns' values seen so far (the most frequent first, with how many
/// of the rows looked at have each), by (schema, table, column) in lower case.
pub type Values = std::collections::BTreeMap<(String, String, String), Vec<(String, u64)>>;
pub static NO_VALUES: Values = Values::new();

/// What the server says of tables (the card at the pointer), by (schema,
/// table) in lower case.
pub type Abouts = std::collections::BTreeMap<(String, String), crate::db::About>;
pub static NO_ABOUTS: Abouts = Abouts::new();

/// What hints know of the database beyond its tables and routines.
#[derive(Clone, Copy)]
pub struct Db<'a> {
    pub parts: &'a Parts,
    /// Primary and foreign keys (JOIN … ON by its foreign key).
    pub keys: &'a [crate::db::Constraint],
    pub values: &'a Values,
    pub about: &'a Abouts,
    /// Letters are lost in the tab's object, and its bytes in the database
    /// can be looked at.
    pub bytes: bool,
    /// The snippets offered (None: the program's own).
    pub snippets: Option<&'a [crate::snippets::Snip]>,
    /// The connection's user (for $USER in a snippet).
    pub user: &'a str,
}

pub static NO_DB: Db<'static> = Db { parts: &NO_PARTS, keys: &[], values: &NO_VALUES, about: &NO_ABOUTS, bytes: false, snippets: None, user: "" };

/// Column types whose values aren't worth hinting (big, binary, dates
/// written many ways).
fn no_values(ty: &str) -> bool {
    let t = ty.to_ascii_uppercase();
    ["LOB", "BLOB", "CLOB", "RAW", "BYTEA", "BINARY", "JSON", "XML", "DATE", "TIME", "INTERVAL", "ARRAY", "GEOMETRY", "LONG"].iter().any(|x| t.contains(x))
}

fn numeric_type(ty: &str) -> bool {
    let t = ty.to_ascii_uppercase();
    ["NUMBER", "INT", "NUMERIC", "DECIMAL", "FLOAT", "DOUBLE", "REAL", "SERIAL"].iter().any(|x| t.contains(x)) && !t.contains("INTERVAL")
}

/// A column's value being typed at `at`: in a string after `col =`,
/// `col <>`, `col !=` or in `col [NOT] IN ('a', '…`; or (asked for, Ctrl+
/// Space) right after such a `col =`. What's replaced, whether it's in
/// the string's quotes, and the column (its qualifier, its name).
fn value_place(src: &str, toks: &[Tok], at: usize, forced: bool) -> Option<(Range<usize>, bool, Option<String>, String)> {
    let code: Vec<&Tok> = toks.iter().filter(|t| !t.trivia()).collect();
    let (k, range, quoted) = match code.iter().position(|t| t.kind == Tk::Str && t.start < at && (at < t.end || (t.open && at <= t.end))) {
        Some(k) => {
            let t = code[k];
            let q = t.text(src).find('\'')? + t.start + 1;
            let end = if t.open { t.end } else { t.end - 1 };
            if at < q || at > end {
                return None;
            }
            (k, q..end, true)
        }
        None if forced => {
            let start = src[..at].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_').last().map_or(at, |(i, _)| i);
            let k = code.iter().position(|t| t.start >= start).unwrap_or(code.len());
            (k, start..at, false)
        }
        None => return None,
    };
    // Back over the list's values given (IN ('a', 'b', …).
    let mut j = k.checked_sub(1)?;
    let text = |t: &Tok| t.text(src).to_ascii_uppercase();
    if matches!(code[j].kind, Tk::Comma | Tk::Open) {
        while code[j].kind == Tk::Comma {
            j = j.checked_sub(2)?;
            if !matches!(code[j + 1].kind, Tk::Str | Tk::Number) {
                return None;
            }
        }
        if code[j].kind != Tk::Open {
            return None;
        }
        j = j.checked_sub(1)?;
        if text(code[j]) != "IN" {
            return None;
        }
        if j > 0 && text(code[j - 1]) == "NOT" {
            j -= 1;
        }
    } else if !(code[j].kind == Tk::Op && matches!(code[j].text(src), "=" | "<>" | "!=")) {
        return None;
    }
    let c = j.checked_sub(1)?;
    let col = code[c];
    if !matches!(col.kind, Tk::Word | Tk::Quoted) && !(col.kind == Tk::Keyword && c > 0 && code[c - 1].kind == Tk::Dot) {
        return None;
    }
    let qual = (c >= 2 && code[c - 1].kind == Tk::Dot).then(|| ident_text(src, code[c - 2])).flatten();
    Some((range, quoted, qual, ident_text(src, col)?))
}

/// The column whose value's typed at `at` (see value_place): its table
/// (schema, name), its name and type as the database has them.
fn value_column(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], forced: bool) -> Option<(Range<usize>, bool, (String, String, String, String))> {
    let stmt = super::statement_at(src, at, d, true).unwrap_or(0..src.len());
    let text = &src[stmt.start..stmt.end.max(at)];
    let toks = lex::lex(text, d);
    let (range, quoted, qual, col) = value_place(text, &toks, at - stmt.start, forced)?;
    let Seen { refs, made } = seen(text, range.start, d, &[lent, rels]);
    let own: Vec<Relation> = made.iter().map(|(r, _)| r.clone()).collect();
    // (Only the database's tables: a CTE's values can't be asked for.)
    let look = |r: &Ref| if find(&own, r).is_some() || find(lent, r).is_some() { None } else { find(rels, r) };
    let has = |rel: &Relation| rel.cols.iter().find(|(c, _)| c.eq_ignore_ascii_case(&col)).cloned();
    let (rel, (c, ty)) = match &qual {
        Some(q) => {
            let r = refs.iter().find(|r| r.alias.eq_ignore_ascii_case(q)).cloned().unwrap_or(Ref { alias: q.clone(), schema: None, table: q.clone() });
            let rel = look(&r)?;
            (rel, has(rel)?)
        }
        None => refs.iter().filter_map(|r| look(r)).find_map(|rel| Some((rel, has(rel)?)))?,
    };
    if no_values(&ty) {
        return None;
    }
    let range = range.start + stmt.start..range.end + stmt.start;
    Some((range, quoted, (rel.schema.clone(), rel.name.clone(), c, ty)))
}

/// The column whose values hints want at `at` (schema, table, column), for
/// the app to ask the database for.
pub fn value_target(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], forced: bool) -> Option<(String, String, String)> {
    let at = at.min(src.len());
    if !src.is_char_boundary(at) {
        return None;
    }
    value_column(src, at, d, rels, lent, forced).map(|(_, _, (s, t, c, _))| (s, t, c))
}

pub fn values_key(schema: &str, table: &str, column: &str) -> (String, String, String) {
    (schema.to_lowercase(), table.to_lowercase(), column.to_lowercase())
}

/// The query that finds a column's most frequent values among the first
/// rows of its table (a look, not a count of the whole table).
pub fn values_query(schema: &str, table: &str, column: &str, d: Dialect) -> String {
    let t = if schema.is_empty() { quote(table, d) } else { format!("{}.{}", quote(schema, d), quote(table, d)) };
    let c = quote(column, d);
    match d {
        Dialect::Oracle => format!("SELECT * FROM (SELECT v, COUNT(*) n FROM (SELECT {c} v FROM {t} WHERE ROWNUM <= 20000) WHERE v IS NOT NULL GROUP BY v ORDER BY 2 DESC, 1) WHERE ROWNUM <= 50"),
        _ => format!("SELECT v, COUNT(*) n FROM (SELECT {c} AS v FROM {t} LIMIT 20000) s WHERE v IS NOT NULL GROUP BY v ORDER BY 2 DESC, 1 LIMIT 50"),
    }
}

/// Hints of a column's values (None: not a value's place).
fn value_hints(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], values: &Values, forced: bool) -> Option<Option<Hints>> {
    let (range, quoted, (s, t, c, ty)) = value_column(src, at, d, rels, lent, forced)?;
    let Some(list) = values.get(&values_key(&s, &t, &c)) else { return Some(None) };
    let typed = src.get(range.start..at).unwrap_or("").to_lowercase();
    let num = numeric_type(&ty);
    let mut items: Vec<(u8, Item)> = list
        .iter()
        .filter(|(v, _)| v.len() <= 200 && !v.contains('\n'))
        .filter_map(|(v, n)| {
            let l = v.to_lowercase();
            let rank = if l.starts_with(&typed) { 0 } else if l.contains(&typed) { 1 } else { return None };
            let esc = v.replace('\'', "''");
            let insert = if quoted { esc } else if num && v.parse::<f64>().is_ok() { v.clone() } else { format!("'{esc}'") };
            Some((rank, Item { label: head_chars(v, 80), insert, kind: Kind::Value, detail: format!("{} · ×{n}", crate::i18n::t("значение", "value")) }))
        })
        .collect();
    items.sort_by_key(|(r, _)| *r);
    let items: Vec<Item> = items.into_iter().map(|(_, i)| i).collect();
    Some((!items.is_empty()).then_some(Hints { range: if quoted { range } else { range.start..at }, items }))
}

/// The table whose partition's typed at the end of `before` (the
/// statement's tokens, spaces aside): `FROM s.t PARTITION (p1, |`; with
/// whether it's a subpartition and the names already given.
fn partition_here(src: &str, before: &[Tok], d: Dialect) -> Option<(Option<String>, String, bool, Vec<String>)> {
    if !matches!(d, Dialect::Oracle | Dialect::MySql) {
        return None;
    }
    let mut k = before.len();
    let mut given = Vec::new();
    loop {
        k = k.checked_sub(1)?;
        match before[k].kind {
            Tk::Open => break,
            Tk::Comma => {}
            Tk::Word | Tk::Quoted => given.push(ident_text(src, &before[k])?),
            _ => return None,
        }
    }
    let up = |j: Option<usize>| j.and_then(|j| before.get(j)).filter(|t| matches!(t.kind, Tk::Keyword | Tk::Word)).map(|t| t.text(src).to_ascii_uppercase()).unwrap_or_default();
    let sub = match up(k.checked_sub(1)).as_str() {
        "PARTITION" => false,
        "SUBPARTITION" => true,
        _ => return None,
    };
    let n = k.checked_sub(2)?;
    let name = |j: usize| before.get(j).filter(|t| matches!(t.kind, Tk::Word | Tk::Quoted)).map(|t| (ident_text(src, t).unwrap_or_default(), t.kind == Tk::Quoted));
    let (table, tq) = name(n)?;
    let (schema, first) = match n.checked_sub(2) {
        Some(m) if before[m + 1].kind == Tk::Dot => (Some(name(m)?), m),
        _ => (None, n),
    };
    // Where a table's named: FROM, JOIN, INTO… or FROM's comma.
    let lead = first.checked_sub(1).map(|j| &before[j])?;
    if !(lead.kind == Tk::Comma || matches!(up(Some(first - 1)).as_str(), "FROM" | "JOIN" | "UPDATE" | "INTO" | "TABLE" | "ONLY")) {
        return None;
    }
    // Oracle's bare names are upper case.
    let fold = |(n, q): (String, bool)| if d == Dialect::Oracle && !q { n.to_uppercase() } else { n };
    Some((schema.map(fold), fold((table, tq)), sub, given))
}

/// The table (schema, name) whose partition's being typed at `at`, as the
/// database calls it: for asking it the partitions.
pub fn partition_target(src: &str, at: usize, d: Dialect, rels: &[Relation]) -> Option<(String, String)> {
    let at = at.min(src.len());
    let start = src[..at].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '$').last().map_or(at, |(i, _)| i);
    let stmt = super::statement_at(src, at, d, true).unwrap_or(0..src.len());
    let text = &src[stmt.start..start];
    let before: Vec<Tok> = lex::lex(text, d).into_iter().filter(|t| !t.trivia()).collect();
    let (schema, table, _, _) = partition_here(text, &before, d)?;
    Some(target_of(schema, table, rels))
}

fn target_of(schema: Option<String>, table: String, rels: &[Relation]) -> (String, String) {
    match find(rels, &Ref { alias: String::new(), schema: schema.clone(), table: table.clone() }) {
        Some(r) => (r.schema.clone(), r.name.clone()),
        None => (schema.unwrap_or_default(), table),
    }
}

/// A table in a statement: what it's called there, and what it is.
#[derive(Clone, Debug, PartialEq)]
pub struct Ref {
    pub alias: String,
    pub schema: Option<String>,
    pub table: String,
}


/// How a table goes into the text: bare on the search path, else with
/// its schema.
fn qualified(r: &Relation, d: Dialect, qs: bool) -> String {
    if r.qualify { format!("{}.{}", schema_name(&r.schema, d, qs), quote(&r.name, d)) } else { quote(&r.name, d) }
}

/// A schema's name as it goes in: in quotes always when asked (the
/// setting), else only when it must be.
pub fn schema_name(name: &str, d: Dialect, always: bool) -> String {
    if !always {
        return quote(name, d);
    }
    if d == Dialect::ClickHouse {
        format!("`{}`", name.replace('`', "\\`"))
    } else if d == Dialect::MySql {
        format!("`{}`", name.replace('`', "``"))
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

pub(crate) fn ident_text(src: &str, t: &Tok) -> Option<String> {
    match t.kind {
        Tk::Word | Tk::Keyword => Some(t.text(src).to_string()),
        Tk::Quoted => Some(super::unquote(t.text(src)).to_string()),
        _ => None,
    }
}

/// Tables named in a statement (FROM, JOIN, UPDATE, INTO; FROM a, b).
pub fn scope(src: &str, d: Dialect) -> Vec<Ref> {
    let toks: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia()).collect();
    let (of, _) = super::follow::scopes(src, &toks);
    scoped(src, &toks, &of).into_iter().map(|(r, _)| r).collect()
}

/// The part of a statement (see follow::scopes) right after its tokens
/// before `at`.
fn part_at(toks: &[Tok], of: &[usize], parent: &[usize], at: usize) -> usize {
    match toks.iter().rposition(|t| t.end <= at) {
        Some(k) if toks[k].kind == Tk::Close => parent[of[k]],
        Some(k) => of[k],
        None => 0,
    }
}

/// A part and those around it, the nearest first.
fn chain(parent: &[usize], mut p: usize) -> Vec<usize> {
    let mut out = vec![p];
    while p != 0 {
        p = parent[p];
        out.push(p);
    }
    out
}

/// What's seen from `at`: the tables named in its query and those around
/// it (the nearest first), its CTEs and subqueries (an alias given twice:
/// the one of the nearest query).
pub(super) struct Seen {
    pub(super) refs: Vec<Ref>,
    pub(super) made: Vec<(Relation, bool)>,
}

pub(super) fn seen(src: &str, at: usize, d: Dialect, bases: &[&[Relation]]) -> Seen {
    let toks: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia()).collect();
    let (of, parent) = super::follow::scopes(src, &toks);
    let ch = chain(&parent, part_at(&toks, &of, &parent, at));
    let rank = |p: usize| ch.iter().position(|&c| c == p);
    let mut refs: Vec<(usize, Ref)> = scoped(src, &toks, &of).into_iter().filter_map(|(r, p)| Some((rank(p)?, r))).collect();
    refs.sort_by_key(|(k, _)| *k);
    let mut made: Vec<(usize, Relation, bool)> = derived_parts(src, &toks, &of, d, bases).into_iter().map(|(r, cte, p)| (rank(p).unwrap_or(usize::MAX), r, cte)).collect();
    // (Stable: of two at one level, the later one, as before.)
    made.reverse();
    made.sort_by_key(|(k, _, _)| *k);
    Seen { refs: refs.into_iter().map(|(_, r)| r).collect(), made: made.into_iter().map(|(_, r, c)| (r, c)).collect() }
}

/// The tables named, each with the part it's named in.
fn scoped(src: &str, toks: &[Tok], of: &[usize]) -> Vec<(Ref, usize)> {
    let up = |k: usize| toks.get(k).filter(|t| matches!(t.kind, Tk::Keyword | Tk::Word)).map(|t| t.text(src).to_ascii_uppercase()).unwrap_or_default();
    let mut out = Vec::new();
    let mut in_from = false;
    let mut depth = 0;
    let mut from_depth = -1;
    for k in 0..toks.len() {
        match toks[k].kind {
            Tk::Open => depth += 1,
            Tk::Close => depth -= 1,
            _ => {}
        }
        let w = up(k);
        if matches!(w.as_str(), "WHERE" | "GROUP" | "ORDER" | "SET" | "ON" | "USING" | "HAVING" | "LIMIT" | "SELECT" | "VALUES" | "PREWHERE") && depth == from_depth {
            in_from = false;
        }
        let starts = matches!(w.as_str(), "FROM" | "JOIN" | "APPLY" | "UPDATE" | "INTO") || (toks[k].kind == Tk::Comma && in_from && depth == from_depth);
        if !starts {
            continue;
        }
        if w == "FROM" {
            in_from = true;
            from_depth = depth;
        }
        let mut j = k + 1;
        if matches!(up(j).as_str(), "ONLY" | "LATERAL" | "TABLE") {
            j += 1;
        }
        // A subquery: known by its alias.
        if toks.get(j).is_some_and(|t| t.kind == Tk::Open) && w != "INTO" {
            let Some(c) = close_of(toks, j) else { continue };
            if let Some(alias) = alias_after(src, toks, c + 1) {
                out.push((Ref { alias: alias.clone(), schema: None, table: alias }, of[k]));
            }
            continue;
        }
        let Some(first) = toks.get(j).and_then(|t| ident_text(src, t)) else { continue };
        if toks[j].kind == Tk::Keyword {
            continue;
        }
        let (schema, table, end) = match (toks.get(j + 1), toks.get(j + 2)) {
            (Some(dot), Some(t)) if dot.kind == Tk::Dot => match ident_text(src, t) {
                Some(n) => (Some(first), n, j + 2),
                None => (Some(first), String::new(), j + 1),
            },
            _ => (None, first, j),
        };
        if toks.get(end + 1).is_some_and(|t| t.kind == Tk::Open) {
            continue;
        }
        let mut a = super::past_partition(src, |i| toks.get(i).copied(), end + 1);
        if up(a) == "AS" {
            a += 1;
        }
        let alias = toks.get(a).filter(|t| t.kind == Tk::Word || t.kind == Tk::Quoted).and_then(|t| ident_text(src, t)).unwrap_or_else(|| table.clone());
        out.push((Ref { alias, schema, table }, of[k]));
    }
    out
}

/// A name as written in the statement (a word, or quoted with its quotes).
fn written(src: &str, t: &Tok) -> Option<String> {
    matches!(t.kind, Tk::Word | Tk::Keyword | Tk::Quoted).then(|| t.text(src).to_string())
}

/// A relation's column as it goes into the text.
pub fn col_text(rel: &Relation, c: &str, d: Dialect) -> String {
    if rel.written { c.to_string() } else { quote(c, d) }
}

/// A column's name as shown (quotes off).
pub fn col_label(c: &str) -> String {
    if c.starts_with(['"', '`', '[']) && c.len() >= 2 { super::unquote(c).to_string() } else { c.to_string() }
}

/// The bracket closing the one at `open`.
pub(super) fn close_of(toks: &[Tok], open: usize) -> Option<usize> {
    let mut depth = 0;
    for (k, t) in toks.iter().enumerate().skip(open) {
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// A name given at `k`: `[AS] alias`.
fn alias_after(src: &str, toks: &[Tok], mut k: usize) -> Option<String> {
    if toks.get(k).is_some_and(|t| t.kind == Tk::Keyword && t.text(src).eq_ignore_ascii_case("AS")) {
        k += 1;
    }
    toks.get(k).filter(|t| matches!(t.kind, Tk::Word | Tk::Quoted)).and_then(|t| ident_text(src, t))
}

/// Relations a statement makes itself, with the columns they give: its
/// CTEs (`true`) and subqueries in FROM / JOIN under an alias (`false`).
/// Those inside come first, so a `*` over one is known to those around.
pub fn derived(src: &str, d: Dialect, bases: &[&[Relation]]) -> Vec<(Relation, bool)> {
    let toks: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia()).collect();
    let (of, _) = super::follow::scopes(src, &toks);
    let mut out: Vec<(Relation, bool)> = Vec::new();
    for (r, cte, _) in derived_parts(src, &toks, &of, d, bases) {
        out.retain(|(o, _)| !o.name.eq_ignore_ascii_case(&r.name));
        out.push((r, cte));
    }
    out
}

/// The same, each with the part it's seen in (a name given twice kept
/// twice).
fn derived_parts(src: &str, toks: &[Tok], of: &[usize], d: Dialect, bases: &[&[Relation]]) -> Vec<(Relation, bool, usize)> {
    let word = |k: usize, w: &str| toks.get(k).is_some_and(|t| matches!(t.kind, Tk::Word | Tk::Keyword) && t.text(src).eq_ignore_ascii_case(w));
    let starts_query = |k: usize| word(k, "SELECT") || word(k, "WITH");
    // (Where its body opens, its name, its own column names, a CTE.)
    let mut found: Vec<(usize, usize, String, Vec<String>, bool, usize)> = Vec::new();
    for w in 0..toks.len() {
        if word(w, "WITH") {
            let mut k = w + 1;
            if word(k, "RECURSIVE") {
                k += 1;
            }
            loop {
                let Some(name) = toks.get(k).filter(|t| matches!(t.kind, Tk::Word | Tk::Quoted)).and_then(|t| ident_text(src, t)) else { break };
                k += 1;
                let mut names = Vec::new();
                if toks.get(k).is_some_and(|t| t.kind == Tk::Open) {
                    let Some(c) = close_of(&toks, k) else { break };
                    names = toks[k + 1..c].iter().filter_map(|t| written(src, t)).collect();
                    k = c + 1;
                }
                if !word(k, "AS") {
                    break;
                }
                k += 1;
                if word(k, "NOT") {
                    k += 1;
                }
                if word(k, "MATERIALIZED") {
                    k += 1;
                }
                if !toks.get(k).is_some_and(|t| t.kind == Tk::Open) {
                    break;
                }
                let Some(c) = close_of(toks, k) else { break };
                found.push((k, c, name, names, true, of[w]));
                k = c + 1;
                if toks.get(k).is_some_and(|t| t.kind == Tk::Comma) {
                    k += 1;
                } else {
                    break;
                }
            }
        }
        if toks[w].kind == Tk::Open && starts_query(w + 1) {
            // In FROM: the nearest clause word before it, at its depth.
            let mut depth = 0;
            let mut clause = String::new();
            for t in toks[..w].iter().rev() {
                match t.kind {
                    Tk::Close => depth += 1,
                    Tk::Open if depth == 0 => break,
                    Tk::Open => depth -= 1,
                    _ if depth == 0 => {
                        let u = t.text(src).to_ascii_uppercase();
                        if matches!(u.as_str(), "FROM" | "JOIN" | "SELECT" | "WHERE" | "ON" | "SET" | "GROUP" | "ORDER" | "HAVING" | "VALUES" | "AS" | "IN" | "EXISTS") {
                            clause = u;
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if matches!(clause.as_str(), "FROM" | "JOIN") {
                let Some(c) = close_of(&toks, w) else { continue };
                let Some(alias) = alias_after(src, &toks, c + 1) else { continue };
                let mut k = c + 1 + if word(c + 1, "AS") { 2 } else { 1 };
                let mut names = Vec::new();
                if toks.get(k).is_some_and(|t| t.kind == Tk::Open) {
                    if let Some(e) = close_of(&toks, k) {
                        names = toks[k + 1..e].iter().filter_map(|t| written(src, t)).collect();
                        k = e;
                    }
                }
                let _ = k;
                found.push((w, c, alias, names, false, of[c + 1]));
            }
        }
    }
    found.sort_by_key(|f| f.1);
    // (Made so far, where its body opens and closes.)
    let mut out: Vec<(Relation, bool, usize, usize, usize)> = Vec::new();
    for (o, c, name, names, cte, part) in found {
        let body = &src[toks[o].end..toks[c].start];
        // Those inside it first, its own level's (the outer ones of them)
        // before deeper ones; then the rest, the latest first.
        let mut inside: Vec<&(Relation, bool, usize, usize, usize)> = out.iter().filter(|x| o < x.2 && x.3 < c).collect();
        inside.sort_by_key(|x| std::cmp::Reverse(x.3));
        let made: Vec<Relation> = inside.iter().copied().chain(out.iter().rev().filter(|x| !(o < x.2 && x.3 < c))).map(|x| x.0.clone()).collect();
        let mut cols = out_cols(body, d, &made, bases);
        // Its own names over what the select gives (as many as there are).
        for (k, n) in names.into_iter().enumerate() {
            match cols.get_mut(k) {
                Some(c) => c.0 = n,
                None => cols.push((n, String::new())),
            }
        }
        // (Recursive CTEs: their columns as of the first branch only.)
        out.push((Relation { schema: String::new(), name, cols, qualify: false, written: true }, cte, o, c, part));
    }
    out.into_iter().map(|(r, cte, _, _, p)| (r, cte, p)).collect()
}

/// The columns a query gives: its first SELECT's list (names as given,
/// `*` and `t.*` opened up), with their types when they're plain columns.
fn out_cols(body: &str, d: Dialect, made: &[Relation], bases: &[&[Relation]]) -> Vec<(String, String)> {
    out_cols_of(body, d, made, bases, false)
}

/// The columns a whole query gives, as a board draws them: its CTEs and
/// subqueries known, `*` opened up, an expression with no name as written.
/// (Tables looked for in these lists, the first first.)
pub fn query_columns_in(sql: &str, d: Dialect, bases: &[&[Relation]]) -> Vec<(String, String)> {
    let made: Vec<Relation> = derived(sql, d, bases).into_iter().map(|(r, _)| r).collect();
    out_cols_of(sql, d, &made, bases, true).into_iter().map(|(n, ty)| (col_label(&n), ty)).collect()
}

fn out_cols_of(body: &str, d: Dialect, made: &[Relation], bases: &[&[Relation]], exprs: bool) -> Vec<(String, String)> {
    let toks: Vec<Tok> = lex::lex(body, d).into_iter().filter(|t| !t.trivia()).collect();
    let up = |t: &Tok| t.text(body).to_ascii_uppercase();
    let mut depth = 0;
    let mut sel = None;
    for (k, t) in toks.iter().enumerate() {
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close => depth -= 1,
            _ if depth == 0 && up(t) == "SELECT" => {
                sel = Some(k);
                break;
            }
            _ => {}
        }
    }
    let Some(mut k) = sel.map(|k| k + 1) else { return Vec::new() };
    while toks.get(k).is_some_and(|t| matches!(up(t).as_str(), "DISTINCT" | "ALL")) {
        k += 1;
        if toks.get(k).is_some_and(|t| up(t) == "ON") && toks.get(k + 1).is_some_and(|t| t.kind == Tk::Open) {
            k = close_of(&toks, k + 1).map_or(k + 1, |c| c + 1);
        }
    }
    if toks.get(k).is_some_and(|t| up(t) == "TOP") {
        k += 2;
    }
    // The items, up to the list's end.
    let mut items: Vec<&[Tok]> = Vec::new();
    let (mut from, mut depth) = (k, 0);
    let mut end = toks.len();
    for (j, t) in toks.iter().enumerate().skip(k) {
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close => depth -= 1,
            Tk::Comma if depth == 0 => {
                items.push(&toks[from..j]);
                from = j + 1;
            }
            Tk::Keyword if depth == 0 && matches!(up(t).as_str(), "FROM" | "INTO" | "WHERE" | "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "GROUP" | "ORDER" | "LIMIT" | "HAVING" | "WINDOW" | "FETCH" | "OFFSET") => {
                end = j;
                break;
            }
            _ => {}
        }
    }
    if from < end {
        items.push(&toks[from..end]);
    }
    // (The query's own tables, not those of a subquery in it.)
    let (of, _) = super::follow::scopes(body, &toks);
    let refs: Vec<Ref> = scoped(body, &toks, &of).into_iter().filter(|(_, p)| *p == 0).map(|(r, _)| r).collect();
    let look = |r: &Ref| find(made, r).or_else(|| bases.iter().find_map(|b| find(b, r)));
    let typed = |alias: Option<&str>, col: &str| -> String {
        refs.iter()
            .filter(|r| alias.is_none_or(|a| r.alias.eq_ignore_ascii_case(a)))
            .filter_map(look)
            .find_map(|rel| rel.cols.iter().find(|(c, _)| col_label(c).eq_ignore_ascii_case(col)).map(|(_, ty)| ty.clone()))
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for it in items {
        let Some(last) = it.last() else { continue };
        let prev = it.len().checked_sub(2).map(|k| &it[k]);
        if last.text(body) == "*" {
            let alias = (it.len() == 3 && it[1].kind == Tk::Dot).then(|| ident_text(body, &it[0])).flatten();
            for r in refs.iter().filter(|r| alias.as_deref().is_none_or(|a| r.alias.eq_ignore_ascii_case(a))) {
                if let Some(rel) = look(r) {
                    out.extend(rel.cols.iter().map(|(c, ty)| (col_text(rel, c, d), ty.clone())));
                }
            }
            continue;
        }
        let as_written = || {
            let s = &body[it[0].start..last.end];
            let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
            if s.chars().count() > 40 { format!("{}…", s.chars().take(39).collect::<String>()) } else { s }
        };
        let Some(name) = written(body, last) else {
            if exprs {
                out.push((as_written(), String::new()));
            }
            continue;
        };
        let plain = it.len() == 1;
        let dotted = prev.is_some_and(|p| p.kind == Tk::Dot);
        let as_ = prev.is_some_and(|p| up(p) == "AS");
        // `expr alias`: a name after something that ends an expression.
        let bare = matches!(last.kind, Tk::Word | Tk::Quoted) && prev.is_some_and(|p| ends_expr(body, p));
        if !(plain || dotted || as_ || bare) {
            if exprs {
                out.push((as_written(), String::new()));
            }
            continue;
        }
        let ty = if plain {
            typed(None, &name)
        } else if dotted && it.len() == 3 {
            typed(ident_text(body, &it[0]).as_deref(), &name)
        } else {
            String::new()
        };
        out.push((name, ty));
    }
    out
}

/// Aggregate functions (HAVING's, and what GROUP BY leaves out).
const AGGS: &[&str] = &["COUNT", "SUM", "AVG", "MIN", "MAX", "ARRAY_AGG", "STRING_AGG", "LISTAGG", "GROUP_CONCAT", "STDDEV", "VARIANCE", "BOOL_AND", "BOOL_OR", "EVERY", "JSON_AGG", "JSONB_AGG", "XMLAGG", "MEDIAN", "UNIQ", "UNIQEXACT", "ANY", "ANYLAST", "ARGMIN", "ARGMAX", "GROUPARRAY", "GROUPUNIQARRAY", "QUANTILE", "COUNTIF", "SUMIF", "AVGIF"];

/// The clause the cursor's in at its query's level (after `before`, the
/// statement's tokens up to it): "GROUP BY", "HAVING", "ORDER BY"…; and
/// where that level's SELECT is (an index into `before`).
fn clause_here(src: &str, before: &[Tok]) -> (String, Option<usize>) {
    let mut depth = 0;
    let mut clause = String::new();
    let mut select = None;
    for k in (0..before.len()).rev() {
        let t = &before[k];
        match t.kind {
            Tk::Close => depth += 1,
            Tk::Open if depth == 0 => break,
            Tk::Open => depth -= 1,
            Tk::Keyword | Tk::Word if depth == 0 => {
                let u = t.text(src).to_ascii_uppercase();
                if clause.is_empty() {
                    if u == "BY" && k > 0 {
                        let p = before[k - 1].text(src).to_ascii_uppercase();
                        if matches!(p.as_str(), "GROUP" | "ORDER" | "PARTITION") {
                            clause = format!("{p} BY");
                        }
                    } else if matches!(u.as_str(), "SELECT" | "FROM" | "WHERE" | "HAVING" | "ON" | "SET" | "VALUES" | "LIMIT" | "JOIN" | "USING" | "QUALIFY" | "PREWHERE" | "WINDOW") {
                        clause = u.clone();
                    } else if u == "APPLY" {
                        clause = "JOIN".into();
                    }
                }
                if u == "SELECT" {
                    select = Some(k);
                    break;
                }
            }
            _ => {}
        }
    }
    (clause, select)
}

/// The joins a database knows, by their words.
pub fn join_kinds(d: Dialect) -> Vec<&'static str> {
    let mut v = vec!["JOIN", "LEFT JOIN", "INNER JOIN", "RIGHT JOIN", "FULL JOIN", "CROSS JOIN", "LEFT OUTER JOIN", "RIGHT OUTER JOIN", "FULL OUTER JOIN", "NATURAL JOIN"];
    match d {
        Dialect::Oracle => v.extend(["CROSS APPLY", "OUTER APPLY"]),
        Dialect::Postgres | Dialect::MySql => v.extend(["LEFT JOIN LATERAL", "CROSS JOIN LATERAL", "JOIN LATERAL"]),
        Dialect::ClickHouse => v.extend([
            "GLOBAL JOIN", "GLOBAL LEFT JOIN", "GLOBAL INNER JOIN", "GLOBAL ANY LEFT JOIN", "GLOBAL ANY INNER JOIN", "ANY JOIN", "ANY LEFT JOIN", "ANY INNER JOIN", "ALL LEFT JOIN", "ALL INNER JOIN", "ASOF JOIN", "ASOF LEFT JOIN",
            "LEFT SEMI JOIN", "RIGHT SEMI JOIN", "LEFT ANTI JOIN", "RIGHT ANTI JOIN", "ARRAY JOIN", "LEFT ARRAY JOIN", "PASTE JOIN",
        ]),
        _ => {}
    }
    v
}

/// A join's name begun ("from a cross |", "global any l|"): the rest of
/// the names it may be.
fn join_rest(src: &str, before: &[Tok], clause: &str, d: Dialect, case: Case) -> Vec<Item> {
    if !matches!(clause, "FROM" | "JOIN" | "ON" | "USING") {
        return Vec::new();
    }
    let up = |t: &Tok| t.text(src).to_ascii_uppercase();
    let n = before.iter().rev().take_while(|t| t.kind == Tk::Keyword && super::join_word(&up(t))).count().min(3);
    // (After a table, its alias or a bracket — not UNION ALL.)
    if n == 0 || before.len() == n || !matches!(before[before.len() - n - 1].kind, Tk::Word | Tk::Quoted | Tk::Close) {
        return Vec::new();
    }
    let typed: Vec<String> = before[before.len() - n..].iter().map(up).collect();
    let join = crate::i18n::t("соединение", "join");
    join_kinds(d)
        .into_iter()
        .filter_map(|j| {
            let words: Vec<&str> = j.split(' ').collect();
            (words.len() > n && words[..n].iter().zip(&typed).all(|(a, b)| a == b)).then(|| {
                let rest = words[n..].join(" ");
                Item { label: rest.clone(), insert: format!("{} ", case.apply(&rest)), kind: Kind::Clause, detail: format!("{join}: {j}") }
            })
        })
        .collect()
}

/// The clauses that can come next where a query's clause has what it
/// needs (`clause`: the one it's in, clause_here): "where x > 1 g" — GROUP
/// BY, then HAVING after it, ORDER BY, LIMIT; not those already there.
fn next_clauses(src: &str, before: &[Tok], clause: &str, d: Dialect, case: Case) -> Vec<Item> {
    const ORDER: [&str; 6] = ["FROM", "WHERE", "GROUP BY", "HAVING", "ORDER BY", "LIMIT"];
    let rank = |c: &str| match c {
        "FROM" | "JOIN" | "ON" | "USING" => Some(0),
        "PREWHERE" => Some(1),
        c => ORDER.iter().position(|o| *o == c),
    };
    let Some(here) = rank(clause) else { return Vec::new() };
    let Some(prev) = before.last() else { return Vec::new() };
    if !ends_expr(src, prev) && prev.text(src) != "*" {
        return Vec::new();
    }
    let up = |k: usize| before.get(k).map(|t| t.text(src).to_ascii_uppercase()).unwrap_or_default();
    let n = before.len();
    // In FROM: only once the table has its alias ("from t a g"), the word
    // typed being likely that alias otherwise.
    if here == 0 && matches!(clause, "FROM" | "JOIN") {
        let named = n >= 2 && matches!(before[n - 2].kind, Tk::Word | Tk::Quoted | Tk::Close) && matches!(prev.kind, Tk::Word | Tk::Quoted) || up(n.wrapping_sub(2)) == "AS";
        if !named || up(n - 1) == "AS" {
            return Vec::new();
        }
    }
    // A word that ends an expression but wants more (AND, NOT, BETWEEN … ).
    if prev.kind == Tk::Keyword && !matches!(up(n - 1).as_str(), "NULL" | "TRUE" | "FALSE" | "END") {
        return Vec::new();
    }
    // The clauses already at this level.
    let mut had: Vec<&str> = Vec::new();
    let mut depth = 0;
    for k in (0..n).rev() {
        match before[k].kind {
            Tk::Close => depth += 1,
            Tk::Open if depth == 0 => break,
            Tk::Open => depth -= 1,
            Tk::Keyword if depth == 0 => {
                let u = up(k);
                if u == "SELECT" {
                    break;
                }
                let w = if u == "BY" { format!("{} BY", up(k.wrapping_sub(1))) } else { u };
                if let Some(o) = ORDER.iter().find(|o| **o == w) {
                    had.push(o);
                }
            }
            _ => {}
        }
    }
    let after = crate::i18n::t("следующее предложение", "next clause");
    let mut out = Vec::new();
    // After a table: the joins too.
    if here == 0 {
        let join = crate::i18n::t("соединение", "join");
        out.extend(join_kinds(d).into_iter().map(|j| Item { label: j.to_string(), insert: format!("{} ", case.apply(j)), kind: Kind::Clause, detail: join.into() }));
    }
    for (k, c) in ORDER.iter().enumerate().skip(here + 1) {
        if had.contains(c) || (*c == "HAVING" && !had.contains(&"GROUP BY") && clause != "GROUP BY") {
            continue;
        }
        let (label, insert) = match *c {
            "LIMIT" if d == Dialect::Oracle => ("FETCH FIRST", format!("{} $0 {}", case.apply("FETCH FIRST"), case.apply("ROWS ONLY"))),
            c => (c, format!("{} ", case.apply(c))),
        };
        let _ = k;
        out.push(Item { label: label.to_string(), insert, kind: Kind::Clause, detail: after.into() });
    }
    out
}

/// A token an expression can end with, so a name after it is its alias:
/// a name, a literal, a bracket, NULL / TRUE / FALSE, a CASE's END.
pub fn ends_expr(src: &str, t: &Tok) -> bool {
    matches!(t.kind, Tk::Close | Tk::Word | Tk::Quoted | Tk::Number | Tk::Str) || (t.kind == Tk::Keyword && matches!(t.text(src).to_ascii_uppercase().as_str(), "NULL" | "TRUE" | "FALSE" | "END"))
}

/// A SELECT list's items (from the token after SELECT): (expression,
/// alias, an aggregate in it). `*` and `t.*` left out.
fn select_items(src: &str, toks: &[Tok]) -> Vec<(String, Option<String>, bool)> {
    let up = |t: &Tok| t.text(src).to_ascii_uppercase();
    let mut k = 0;
    while toks.get(k).is_some_and(|t| matches!(up(t).as_str(), "DISTINCT" | "ALL")) {
        k += 1;
    }
    let mut items: Vec<&[Tok]> = Vec::new();
    let (mut from, mut depth) = (k, 0);
    let mut end = toks.len();
    for (j, t) in toks.iter().enumerate().skip(k) {
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close if depth == 0 => {
                end = j;
                break;
            }
            Tk::Close => depth -= 1,
            Tk::Comma if depth == 0 => {
                items.push(&toks[from..j]);
                from = j + 1;
            }
            Tk::Keyword if depth == 0 && matches!(up(t).as_str(), "FROM" | "INTO" | "WHERE" | "GROUP" | "ORDER" | "HAVING" | "LIMIT" | "UNION") => {
                end = j;
                break;
            }
            _ => {}
        }
    }
    if from < end {
        items.push(&toks[from..end]);
    }
    let mut out = Vec::new();
    for it in items {
        let Some(last) = it.last() else { continue };
        if last.text(src) == "*" {
            continue;
        }
        let prev = it.len().checked_sub(2).map(|k| &it[k]);
        let as_ = prev.is_some_and(|p| up(p) == "AS");
        let bare = it.len() > 1 && matches!(last.kind, Tk::Word | Tk::Quoted) && prev.is_some_and(|p| ends_expr(src, p)) && !prev.is_some_and(|p| p.kind == Tk::Dot);
        let (expr, alias) = if as_ && it.len() > 2 {
            (&it[..it.len() - 2], ident_text(src, last))
        } else if bare {
            (&it[..it.len() - 1], ident_text(src, last))
        } else {
            (it, None)
        };
        let (Some(a), Some(b)) = (expr.first(), expr.last()) else { continue };
        let text = src[a.start..b.end].split_whitespace().collect::<Vec<_>>().join(" ");
        let agg = expr.windows(2).any(|w| w[1].kind == Tk::Open && matches!(w[0].kind, Tk::Word | Tk::Keyword) && AGGS.contains(&up(&w[0]).as_str()));
        out.push((text, alias, agg));
    }
    out
}

/// In a routine's call at an argument's start: (its qualifier — package
/// or schema —, its name, the parameters already named).
fn call_here(src: &str, before: &[Tok]) -> Option<(Option<String>, String, Vec<String>)> {
    let last = before.last()?;
    if !matches!(last.kind, Tk::Open | Tk::Comma) {
        return None;
    }
    let mut depth = 0;
    let mut open = None;
    for k in (0..before.len()).rev() {
        match before[k].kind {
            Tk::Close => depth += 1,
            Tk::Open if depth == 0 => {
                open = Some(k);
                break;
            }
            Tk::Open => depth -= 1,
            _ => {}
        }
    }
    let o = open?;
    let name_t = before.get(o.checked_sub(1)?)?;
    if !matches!(name_t.kind, Tk::Word | Tk::Quoted | Tk::Keyword) {
        return None;
    }
    let name = ident_text(src, name_t)?;
    let qual = (o >= 3 && before[o - 2].kind == Tk::Dot).then(|| ident_text(src, &before[o - 3])).flatten();
    let mut given = Vec::new();
    let mut depth = 0;
    for k in o + 1..before.len() {
        match before[k].kind {
            Tk::Open => depth += 1,
            Tk::Close => depth -= 1,
            Tk::Word | Tk::Quoted | Tk::Keyword if depth == 0 && before.get(k + 1).is_some_and(|t| t.text(src).starts_with("=>")) => {
                given.extend(ident_text(src, &before[k]));
            }
            _ => {}
        }
    }
    Some((qual, name, given))
}

/// The routines a call may be: by name, in the package or schema named.
pub fn routines_named<'a>(routines: &'a [Routine], qual: Option<&str>, name: &str) -> Vec<&'a Routine> {
    routines
        .iter()
        .filter(|r| r.name.eq_ignore_ascii_case(name))
        .filter(|r| match qual {
            Some(q) => r.package.eq_ignore_ascii_case(q) || (r.package.is_empty() && r.schema.eq_ignore_ascii_case(q)),
            None => r.package.is_empty(),
        })
        .collect()
}

/// Ctrl+click on a `*` of a SELECT list: what it stands for — the range to
/// replace (with `t.` when there), the columns (name, type, whose) and
/// whether they need their table's name (more than one table).
pub fn star_at(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation]) -> Option<(Range<usize>, Vec<(String, String, String)>, bool)> {
    let toks: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia()).collect();
    let k = toks.iter().position(|t| t.start <= at && at < t.end.max(t.start + 1) && t.text(src) == "*")?;
    let prev = k.checked_sub(1).map(|j| &toks[j]);
    let up = |t: &Tok| t.text(src).to_ascii_uppercase();
    let alias = if prev.is_some_and(|p| p.kind == Tk::Dot) && k >= 2 { ident_text(src, &toks[k - 2]) } else { None };
    let item_start = prev.is_none_or(|p| p.kind == Tk::Comma || matches!(up(p).as_str(), "SELECT" | "DISTINCT" | "ALL"));
    if alias.is_none() && !item_start {
        return None;
    }
    let stmt = super::statement_at(src, at, d, true).unwrap_or(0..src.len());
    let stmt_text = &src[stmt.clone()];
    // Its query's level: inside the innermost bracket around it.
    let rel_at = at - stmt.start;
    let st: Vec<Tok> = lex::lex(stmt_text, d).into_iter().filter(|t| !t.trivia()).collect();
    let mut opens = Vec::new();
    let mut level = 0..stmt_text.len();
    for t in &st {
        if t.start >= rel_at {
            break;
        }
        match t.kind {
            Tk::Open => opens.push(t.end),
            Tk::Close => {
                opens.pop();
            }
            _ => {}
        }
    }
    if let Some(&o) = opens.last() {
        level.start = o;
        let mut depth = 0;
        for t in st.iter().filter(|t| t.start >= o) {
            match t.kind {
                Tk::Open => depth += 1,
                Tk::Close if depth == 0 => {
                    level.end = t.start;
                    break;
                }
                Tk::Close => depth -= 1,
                _ => {}
            }
        }
    }
    // (Brackets inside it blanked: their tables aren't its.)
    let mut body: Vec<u8> = stmt_text[level.clone()].as_bytes().to_vec();
    let mut depth = 0;
    for t in lex::lex(&stmt_text[level.clone()], d) {
        match t.kind {
            Tk::Open => {
                depth += 1;
                continue;
            }
            Tk::Close => {
                depth -= 1;
                continue;
            }
            _ => {}
        }
        if depth > 0 {
            for b in &mut body[t.start..t.end] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
        }
    }
    let body = String::from_utf8_lossy(&body).into_owned();
    let refs = scope(&body, d);
    let made: Vec<Relation> = seen(stmt_text, rel_at, d, &[lent, rels]).made.into_iter().map(|(r, _)| r).collect();
    let look = |r: &Ref| find(&made, r).or_else(|| find(lent, r)).or_else(|| find(rels, r));
    let mut cols = Vec::new();
    let mut tables = 0;
    for r in refs.iter().filter(|r| alias.as_deref().is_none_or(|a| r.alias.eq_ignore_ascii_case(a))) {
        if let Some(rel) = look(r) {
            tables += 1;
            cols.extend(rel.cols.iter().map(|(c, ty)| (col_text(rel, c, d), ty.clone(), r.alias.clone())));
        }
    }
    if cols.is_empty() {
        return None;
    }
    let range = if alias.is_some() { toks[k - 2].start..toks[k].end } else { toks[k].start..toks[k].end };
    Some((range, cols, alias.is_some() || tables > 1))
}

/// What's most likely typed next at `at` (shown dimmed after the cursor,
/// Tab takes it): the rest of it after what's typed of it. In GROUP BY the
/// SELECT's own expressions not grouped by yet, in ORDER BY its next alias,
/// in HAVING its aggregate, after ON a join's condition, in a call its next
/// parameter, in INSERT INTO t ( its columns.
pub fn ghost(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], routines: &[Routine], keys: &[crate::db::Constraint]) -> Option<String> {
    let at = at.min(src.len());
    if let Some(q) = src.contains('@').then(|| directive_query(src, at)).flatten() {
        return ghost_here(&src[q.clone()], at - q.start, d, rels, lent, routines, keys);
    }
    // A script's &x put in first (as for hints).
    if let Some((text, map)) = src.is_char_boundary(at).then(|| crate::script::resolved(src, at, d)).flatten() {
        if let Some(delta) = shift(&map, at) {
            return ghost_here(&text, (at as isize + delta) as usize, d, rels, lent, routines, keys);
        }
    }
    ghost_here(src, at, d, rels, lent, routines, keys)
}

fn ghost_here(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], routines: &[Routine], keys: &[crate::db::Constraint]) -> Option<String> {
    let at = at.min(src.len());
    if !src.is_char_boundary(at) {
        return None;
    }
    // Only at a line's end (or before a closing bracket).
    let rest = src[at..].split('\n').next().unwrap_or("");
    if !(rest.trim().is_empty() || rest.trim_start().starts_with(')')) {
        return None;
    }
    let toks = lex::lex(src, d);
    if toks.iter().any(|t| t.start < at && (at < t.end || (t.open || t.kind == Tk::LineComment) && at <= t.end) && matches!(t.kind, Tk::Str | Tk::LineComment | Tk::BlockComment | Tk::Quoted)) {
        return None;
    }
    // (What's typed of it: dotted names too, "u.na".)
    let start = src[..at].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || matches!(*c, '_' | '$' | '.' | '"')).last().map_or(at, |(i, _)| i);
    let prefix = &src[start..at];
    let stmt = super::statement_at(src, at, d, true).unwrap_or(0..src.len());
    let head = &src[stmt.start..start];
    let before: Vec<Tok> = lex::lex(head, d).into_iter().filter(|t| !t.trivia()).collect();
    let last = before.last()?;
    let prev = last.text(head).to_ascii_uppercase();
    let norm = |s: &str| s.split_whitespace().collect::<String>().to_lowercase();
    let mut guess: Option<String> = None;
    // A call's next parameter.
    if let Some((q, name, given)) = call_here(head, &before) {
        guess = routines_named(routines, q.as_deref(), &name).into_iter().flat_map(|r| r.args.iter()).find(|a| !a.name.is_empty() && !given.iter().any(|g| g.eq_ignore_ascii_case(&a.name))).map(|a| format!("{} => ", quote(&a.name, d)));
        // INSERT INTO t (: its columns.
        if guess.is_none() && last.kind == Tk::Open && before.len() >= 3 {
            let k = before.len() - 1;
            let into = before[..k].iter().rposition(|t| t.text(head).eq_ignore_ascii_case("INTO"));
            if let Some(i) = into.filter(|&i| i + 1 < k && i + 4 >= k) {
                let parts: Vec<String> = before[i + 1..k].iter().filter_map(|t| ident_text(head, t)).collect();
                let r = match parts.as_slice() {
                    [t] => Some(Ref { alias: t.clone(), schema: None, table: t.clone() }),
                    [s, t] => Some(Ref { alias: t.clone(), schema: Some(s.clone()), table: t.clone() }),
                    _ => None,
                };
                if let Some(rel) = r.and_then(|r| find(rels, &r)) {
                    guess = Some(rel.cols.iter().map(|(c, _)| col_text(rel, c, d)).collect::<Vec<_>>().join(", "));
                }
            }
        }
    }
    if guess.is_none() {
        let (clause, select) = clause_here(head, &before);
        let sel = select.map(|k| select_items(head, &before[k + 1..])).unwrap_or_default();
        // What the clause has so far.
        let so_far = |kw: &str| -> Vec<String> {
            let up = head.to_ascii_uppercase();
            up.rfind(kw).map(|i| head[i + kw.len()..].split(',').map(norm).filter(|x| !x.is_empty()).collect()).unwrap_or_default()
        };
        let fresh = matches!(prev.as_str(), "BY" | "HAVING" | ",") && clause != "SELECT";
        match clause.as_str() {
            "GROUP BY" if fresh => {
                let had = so_far("GROUP BY");
                let left: Vec<&str> = sel.iter().filter(|(e, _, agg)| !agg && !had.contains(&norm(e))).map(|(e, _, _)| e.as_str()).collect();
                if !left.is_empty() {
                    guess = Some(left.join(", "));
                }
            }
            "ORDER BY" if fresh => {
                let had = so_far("ORDER BY");
                guess = sel.iter().map(|(e, a, _)| a.clone().unwrap_or_else(|| e.clone())).find(|x| !had.contains(&norm(x)));
            }
            "HAVING" if prev == "HAVING" => guess = sel.iter().find(|(_, _, agg)| *agg).map(|(e, _, _)| format!("{e} ")),
            _ => {}
        }
        // After ON: the join's condition.
        if guess.is_none() && prev == "ON" {
            let stmt_text = &src[stmt.start..stmt.end.max(at)];
            let Seen { refs, made } = seen(stmt_text, start - stmt.start, d, &[lent, rels]);
            let made: Vec<Relation> = made.into_iter().map(|(r, _)| r).collect();
            let look = |r: &Ref| find(&made, r).or_else(|| find(lent, r)).or_else(|| find(rels, r));
            // (Only the tables joined so far, of this query.)
            let so_far = scope(head, d);
            let refs: Vec<Ref> = refs.into_iter().filter(|r| so_far.contains(r)).collect();
            guess = join_guesses(look, &refs, d, keys).into_iter().next().map(|i| i.insert);
        }
    }
    let g = guess?;
    if g.len() <= prefix.len() || !g.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
        return None;
    }
    Some(g[prefix.len()..].to_string())
}

pub(super) fn find<'a>(rels: &'a [Relation], r: &Ref) -> Option<&'a Relation> {
    rels.iter().find(|x| x.name.eq_ignore_ascii_case(&r.table) && r.schema.as_ref().is_none_or(|s| s.eq_ignore_ascii_case(&x.schema)))
}

/// Words a database won't take as a bare name (types and others beyond
/// the SQL keywords the highlighter knows).
fn reserved(name: &str, d: Dialect) -> bool {
    const ORA: &[&str] = &[
        "ACCESS", "ADD", "ALL", "ALTER", "AND", "ANY", "AS", "ASC", "AUDIT", "BETWEEN", "BY", "CHAR", "CHECK", "CLUSTER", "COLUMN", "COMMENT", "COMPRESS", "CONNECT", "CREATE", "CURRENT", "DATE", "DECIMAL", "DEFAULT", "DELETE", "DESC", "DISTINCT",
        "DROP", "ELSE", "EXCLUSIVE", "EXISTS", "FILE", "FLOAT", "FOR", "FROM", "GRANT", "GROUP", "HAVING", "IDENTIFIED", "IMMEDIATE", "IN", "INCREMENT", "INDEX", "INITIAL", "INSERT", "INTEGER", "INTERSECT", "INTO", "IS", "LEVEL", "LIKE", "LOCK",
        "LONG", "MAXEXTENTS", "MINUS", "MLSLABEL", "MODE", "MODIFY", "NOAUDIT", "NOCOMPRESS", "NOT", "NOWAIT", "NULL", "NUMBER", "OF", "OFFLINE", "ON", "ONLINE", "OPTION", "OR", "ORDER", "PCTFREE", "PRIOR", "PUBLIC", "RAW", "RENAME", "RESOURCE",
        "REVOKE", "ROW", "ROWID", "ROWNUM", "ROWS", "SELECT", "SESSION", "SET", "SHARE", "SIZE", "SMALLINT", "START", "SUCCESSFUL", "SYNONYM", "SYSDATE", "TABLE", "THEN", "TO", "TRIGGER", "UID", "UNION", "UNIQUE", "UPDATE", "USER", "VALIDATE",
        "VALUES", "VARCHAR", "VARCHAR2", "VIEW", "WHENEVER", "WHERE", "WITH",
    ];
    const PG: &[&str] = &[
        "ALL", "ANALYSE", "ANALYZE", "AND", "ANY", "ARRAY", "AS", "ASC", "ASYMMETRIC", "AUTHORIZATION", "BINARY", "BOTH", "CASE", "CAST", "CHECK", "COLLATE", "COLLATION", "COLUMN", "CONCURRENTLY", "CONSTRAINT", "CREATE", "CROSS", "CURRENT_CATALOG",
        "CURRENT_DATE", "CURRENT_ROLE", "CURRENT_SCHEMA", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "DEFAULT", "DEFERRABLE", "DESC", "DISTINCT", "DO", "ELSE", "END", "EXCEPT", "FALSE", "FETCH", "FOR", "FOREIGN", "FREEZE", "FROM", "FULL",
        "GRANT", "GROUP", "HAVING", "ILIKE", "IN", "INITIALLY", "INNER", "INTERSECT", "INTO", "IS", "ISNULL", "JOIN", "LATERAL", "LEADING", "LEFT", "LIKE", "LIMIT", "LOCALTIME", "LOCALTIMESTAMP", "NATURAL", "NOT", "NOTNULL", "NULL", "OFFSET", "ON",
        "ONLY", "OR", "ORDER", "OUTER", "OVERLAPS", "PLACING", "PRIMARY", "REFERENCES", "RETURNING", "RIGHT", "SELECT", "SESSION_USER", "SIMILAR", "SOME", "SYMMETRIC", "SYSTEM_USER", "TABLE", "TABLESAMPLE", "THEN", "TO", "TRAILING", "TRUE", "UNION",
        "UNIQUE", "USER", "USING", "VARIADIC", "VERBOSE", "WHEN", "WHERE", "WINDOW", "WITH",
    ];
    // ClickHouse takes nearly any word as a name; not these, where a
    // clause or an expression would be read instead.
    const CH: &[&str] = &[
        "ALL", "AND", "ANY", "AS", "ASC", "BETWEEN", "BY", "CASE", "CAST", "DESC", "DISTINCT", "ELSE", "END", "EXCEPT", "FALSE", "FINAL", "FROM", "GLOBAL", "GROUP", "HAVING", "IN", "INDEX", "INTERSECT", "INTO", "IS", "JOIN", "LIKE",
        "ILIKE", "LIMIT", "NOT", "NULL", "OFFSET", "ON", "OR", "ORDER", "PREWHERE", "PRIMARY", "PROJECTION", "CONSTRAINT", "SAMPLE", "SELECT", "SETTINGS", "THEN", "TRUE", "UNION", "USING", "WHEN", "WHERE", "WITH",
    ];
    // SQLite's words, so far as they'd clash as names.
    const LITE: &[&str] = &[
        "ADD", "ALL", "ALTER", "AND", "AS", "AUTOINCREMENT", "BETWEEN", "CASE", "CHECK", "COLLATE", "COMMIT", "CONSTRAINT", "CREATE", "CROSS", "DEFAULT", "DEFERRABLE", "DELETE", "DISTINCT", "DROP", "ELSE", "ESCAPE", "EXCEPT", "EXISTS",
        "FOREIGN", "FROM", "GROUP", "HAVING", "IN", "INDEX", "INNER", "INSERT", "INTERSECT", "INTO", "IS", "ISNULL", "JOIN", "LEFT", "LIMIT", "NATURAL", "NOT", "NOTNULL", "NULL", "ON", "OR", "ORDER", "OUTER", "PRIMARY", "REFERENCES",
        "RIGHT", "SELECT", "SET", "TABLE", "THEN", "TO", "TRANSACTION", "UNION", "UNIQUE", "UPDATE", "USING", "VALUES", "WHEN", "WHERE",
    ];
    // MySQL's reserved words (the ones a name would clash with).
    const MY: &[&str] = &[
        "ADD", "ALL", "ALTER", "ANALYZE", "AND", "AS", "ASC", "BETWEEN", "BY", "CALL", "CASCADE", "CASE", "CHANGE", "CHECK", "COLLATE", "COLUMN", "CONDITION", "CONSTRAINT", "CONVERT", "CREATE", "CROSS",
        "CURRENT_DATE", "CURRENT_TIME", "CURRENT_TIMESTAMP", "CURRENT_USER", "DATABASE", "DATABASES", "DEFAULT", "DELETE", "DESC", "DESCRIBE", "DISTINCT", "DIV", "DROP", "DUAL", "ELSE", "ELSEIF",
        "EXISTS", "EXPLAIN", "FALSE", "FETCH", "FOR", "FORCE", "FOREIGN", "FROM", "FULLTEXT", "GENERATED", "GRANT", "GROUP", "GROUPS", "HAVING", "IF", "IGNORE", "IN", "INDEX", "INNER", "INSERT", "INTERVAL",
        "INTO", "IS", "JOIN", "KEY", "KEYS", "KILL", "LEADING", "LEAVE", "LEFT", "LIKE", "LIMIT", "LINES", "LOAD", "LOCK", "MATCH", "MOD", "NATURAL", "NOT", "NULL", "ON", "OPTION", "OR", "ORDER", "OUT",
        "OUTER", "PARTITION", "PRIMARY", "PROCEDURE", "RANGE", "RANK", "READ", "REFERENCES", "REGEXP", "RENAME", "REPEAT", "REPLACE", "REQUIRE", "RETURN", "REVOKE", "RIGHT", "RLIKE", "ROW", "ROWS",
        "SCHEMA", "SELECT", "SET", "SHOW", "SPATIAL", "SQL", "TABLE", "THEN", "TO", "TRAILING", "TRIGGER", "TRUE", "UNION", "UNIQUE", "UNLOCK", "UNSIGNED", "UPDATE", "USAGE", "USE", "USING", "VALUES",
        "WHEN", "WHERE", "WHILE", "WINDOW", "WITH", "WRITE", "XOR",
    ];
    let up = name.to_ascii_uppercase();
    match d {
        Dialect::MySql => MY.contains(&up.as_str()),
        Dialect::Oracle => ORA.contains(&up.as_str()),
        Dialect::Postgres => PG.contains(&up.as_str()),
        Dialect::Sqlite => LITE.contains(&up.as_str()),
        Dialect::Generic => PG.contains(&up.as_str()) || ORA.contains(&up.as_str()),
        Dialect::ClickHouse => CH.contains(&up.as_str()),
    }
}

/// A name as it must be written (quoted when it'd fold or clash).
pub fn quote(name: &str, d: Dialect) -> String {
    // (Only words the database won't take bare: the highlighter's
    // keywords — TYPE, COMMENT, KEY, ClickHouse's SYSTEM, QUERY… — make
    // fine names.)
    let keyword = reserved(name, d);
    // `$` (and Oracle's `#`) go bare after the first letter where the
    // database takes them so.
    let also = |c: char| match d {
        Dialect::Oracle => c == '$' || c == '#',
        Dialect::Postgres | Dialect::Sqlite | Dialect::MySql => c == '$',
        _ => false,
    };
    // (ClickHouse reads only Latin letters bare.)
    let letter = |c: char| c.is_alphanumeric() && (d != Dialect::ClickHouse || c.is_ascii());
    let plain = !name.is_empty() && name.chars().all(|c| letter(c) || c == '_' || also(c)) && name.starts_with(|c: char| (c.is_alphabetic() && letter(c)) || c == '_') && !keyword;
    let folds = match d {
        Dialect::Postgres => name.chars().any(|c| c.is_uppercase()),
        Dialect::Oracle => name.chars().any(|c| c.is_lowercase()),
        _ => false,
    };
    if plain && !folds {
        name.to_string()
    } else if d == Dialect::ClickHouse {
        format!("`{}`", name.replace('\\', "\\\\").replace('`', "\\`"))
    } else if d == Dialect::MySql {
        format!("`{}`", name.replace('`', "``"))
    } else {
        format!("\"{}\"", name.replace('"', "\"\""))
    }
}

/// Quotes taken off the names that don't need them ("SHOP"."ORDERS" →
/// SHOP.ORDERS, `id` → id); ones with spaces, other case or keywords keep
/// theirs.
pub fn bare_names(src: &str, d: Dialect) -> String {
    let mut out = String::with_capacity(src.len());
    let mut at = 0;
    for t in super::lex::lex(src, d) {
        if t.kind != super::lex::Tk::Quoted {
            continue;
        }
        let text = t.text(src);
        let inner = super::unquote(text);
        // (ClickHouse's `default` stays quoted: as a column it'd read as DEFAULT.)
        if inner.is_empty() || quote(inner, d) != inner || (d == Dialect::ClickHouse && inner.eq_ignore_ascii_case("default")) {
            continue;
        }
        out.push_str(&src[at..t.start]);
        out.push_str(inner);
        at = t.end;
    }
    out.push_str(&src[at..]);
    out
}

/// An alias as the query has it (a plain one as written: Oracle's own
/// case rules don't apply to what's typed right there).
pub fn alias_text(a: &str, d: Dialect) -> String {
    if !a.is_empty() && a.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') && !a.starts_with(|c: char| c.is_ascii_digit()) && !super::is_keyword(a, d) { a.to_string() } else { quote(a, d) }
}

/// A join's condition between the table joined last and those before:
/// by their foreign keys first (either way), then columns that look like
/// one (b.x_id = a.id, or the same *_id on both sides).
fn join_guesses<'a>(look: impl Fn(&Ref) -> Option<&'a Relation>, refs: &[Ref], d: Dialect, keys: &[crate::db::Constraint]) -> Vec<Item> {
    let Some((last, others)) = refs.split_last() else { return Vec::new() };
    let Some(b) = look(last) else { return Vec::new() };
    let mut out: Vec<Item> = Vec::new();
    let is = |k_schema: &str, k_table: &str, r: &Relation| k_table.eq_ignore_ascii_case(&r.name) && (k_schema.is_empty() || r.schema.is_empty() || k_schema.eq_ignore_ascii_case(&r.schema));
    let fk = crate::i18n::t("внешний ключ", "foreign key");
    for o in others.iter().rev() {
        let Some(a) = look(o) else { continue };
        for k in keys.iter().filter(|k| k.is_fk() && k.cols.len() == k.ref_cols.len() && !k.cols.is_empty()) {
            // b → a, or a → b.
            let (from, from_ref, to, to_ref) = if is(&k.schema, &k.table, b) && is(&k.ref_schema, &k.ref_table, a) {
                (b, last, a, o)
            } else if is(&k.schema, &k.table, a) && is(&k.ref_schema, &k.ref_table, b) {
                (a, o, b, last)
            } else {
                continue;
            };
            // (Written with the new table first.)
            let pairs: Vec<String> = k
                .cols
                .iter()
                .zip(&k.ref_cols)
                .map(|(c, rc)| {
                    let (l, r) = (format!("{}.{}", alias_text(&from_ref.alias, d), col_text(from, c, d)), format!("{}.{}", alias_text(&to_ref.alias, d), col_text(to, rc, d)));
                    if std::ptr::eq(from, b) { format!("{l} = {r}") } else { format!("{r} = {l}") }
                })
                .collect();
            let text = pairs.join(" AND ");
            if !out.iter().any(|i| i.insert == text) {
                out.push(Item { label: text.clone(), insert: text, kind: Kind::Join, detail: format!("{fk} {}", k.name) });
            }
        }
    }
    let by_keys = out.len();
    for o in others {
        let Some(a) = look(o) else { continue };
        let sing = |t: &str| t.trim_end_matches('s').to_lowercase();
        for (bc, _) in &b.cols {
            for (ac, _) in &a.cols {
                let (bl, al) = (bc.to_lowercase(), ac.to_lowercase());
                let hit = (bl == al && bl.ends_with("_id"))
                    || (al == "id" && (bl == format!("{}_id", sing(&a.name)) || bl == format!("{}id", sing(&a.name))))
                    || (bl == "id" && (al == format!("{}_id", sing(&b.name)) || al == format!("{}id", sing(&b.name))));
                if hit {
                    let text = format!("{}.{} = {}.{}", alias_text(&last.alias, d), col_text(b, bc, d), alias_text(&o.alias, d), col_text(a, ac, d));
                    // (Not again what a key gave.)
                    if !out[..by_keys].iter().any(|i| i.insert == text) {
                        out.push(Item { label: text.clone(), insert: text, kind: Kind::Join, detail: format!("{} ⋈ {}", b.name, a.name) });
                    }
                }
            }
        }
    }
    out
}

/// A directive's words (docs/directives.md): (what's typed, the line
/// laid in; "$0" the caret, "\n" a line of the block's own, `{i}` the
/// line's indent), what it does.
const DIRECTIVES: [(&str, &str, &str, &str); 21] = [
    ("for", "for i in $0\n{i}-- @end for", "цикл: for i in 1..10 / список / (select …)", "loop: for i in 1..10 / a list / (select …)"),
    ("while", "while $0\n{i}-- @end while", "цикл, пока условие верно", "loop while the condition holds"),
    ("if", "if $0\n{i}-- @end if", "условие", "a condition"),
    ("elif", "elif $0", "иначе, если", "else if"),
    ("else", "else", "иначе", "otherwise"),
    ("match", "match $0\n{i}-- @case \n{i}-- @end match", "выбор по значению", "pick by a value"),
    ("case", "case $0", "вариант @match: значения, диапазон, список", "a @match case: values, a range, a list"),
    ("default", "default", "вариант @match для остального", "the @match case for the rest"),
    ("end", "end $0", "конец блока", "a block's end"),
    ("set", "set $0 = ", "переменная (видна везде)", "a variable (seen everywhere)"),
    ("var", "var $0 = ", "переменная", "a variable"),
    ("print", "print($0)", "в «Вывод»", "to Output"),
    ("pause", "pause $0", "пауза: 10s, 500ms, 2m", "a pause: 10s, 500ms, 2m"),
    ("break", "break", "выйти из цикла", "leave the loop"),
    ("continue", "continue", "к следующему проходу", "on to the next pass"),
    ("on error continue", "on error continue", "ошибка запроса — дальше", "a statement's error: go on"),
    ("on error stop", "on error stop", "ошибка запроса — стоп", "a statement's error: stop"),
    ("endfor", "endfor", "конец @for", "the end of @for"),
    ("echo", "echo $0", "то же, что @print", "the same as @print"),
    ("fun", "fun $0()\n{i}-- @return \n{i}-- @end fun", "функция: @fun имя(a, b = 1) … @return … @end fun", "a function: @fun name(a, b = 1) … @return … @end fun"),
    ("return", "return $0", "вернуть значение из @fun", "give a value back from @fun"),
];

/// Hints in a script's directive (-- @…), or for its variables after & or
/// : in its SQL. None: not there (the usual hints then).
fn directive_hints(src: &str, at: usize, d: Dialect, forced: bool) -> Option<Hints> {
    let t = crate::i18n::t;
    let start = src[..at].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_').last().map_or(at, |(i, _)| i);
    let prefix = src[start..at].to_lowercase();
    let ls = src[..start].rfind('\n').map_or(0, |k| k + 1);
    let line = &src[ls..at];
    let lead = &line[..line.len() - line.trim_start().len()];
    let body = line.trim_start();
    let vars = || crate::script::var_names(src, d);
    let fits = |label: &str| prefix.is_empty() || label.to_lowercase().starts_with(&prefix);
    let var_items = |kind: Kind| vars().into_iter().filter(|v| fits(v) && v.to_lowercase() != prefix).map(|v| Item { label: v.clone(), insert: v, kind, detail: t("переменная скрипта", "a script's variable").into() }).collect::<Vec<_>>();
    // In the SQL: &x, :x of a script.
    let before = src[..start].chars().next_back();
    if !body.starts_with("--") {
        let mark = before == Some('&') || before == Some(':') && !src[..start].ends_with("::");
        if !mark || !crate::script::has_directives(src, d) {
            return None;
        }
        let items = var_items(Kind::Param);
        return (!items.is_empty()).then_some(Hints { range: start..at, items });
    }
    let after_dashes = body[2..].trim_start();
    if !after_dashes.starts_with('@') || ls + lead.len() + (body.len() - after_dashes.len()) + 1 > start {
        return None;
    }
    // The first word: the directives.
    if before == Some('@') {
        // The blocks open above: their ends first.
        let mut open: Vec<&str> = Vec::new();
        for l in src[..ls].lines() {
            let lt = l.trim();
            match crate::script::shape(lt) {
                Some(crate::script::Shape::Open) => {
                    let w = lt[2..].trim_start()[1..].split(|c: char| !c.is_alphanumeric()).next().unwrap_or("").to_lowercase();
                    open.push(match w.as_str() {
                        "for" => "for",
                        "while" => "while",
                        "if" => "if",
                        "match" => "match",
                        "fun" | "function" => "fun",
                        _ => "query",
                    });
                }
                Some(crate::script::Shape::Close) => {
                    open.pop();
                }
                _ => {}
            }
        }
        let mut items = Vec::new();
        if let Some(top) = open.last() {
            let w = format!("end {top}");
            if fits(&w) {
                items.push(Item { label: w.clone(), insert: w, kind: Kind::Keyword, detail: t("конец открытого блока", "the open block's end").into() });
            }
        }
        for (w, ins, ru, en) in DIRECTIVES {
            if !fits(w) || w == prefix {
                continue;
            }
            let kind = if ins.contains('\n') { Kind::Snippet } else { Kind::Keyword };
            items.push(Item { label: w.to_string(), insert: ins.replace("{i}", ""), kind, detail: t(ru, en).into() });
        }
        return (!items.is_empty()).then_some(Hints { range: start..at, items });
    }
    // Further on: words of the place, variables, functions.
    let words: Vec<String> = src[ls..start].split(|c: char| !(c.is_alphanumeric() || c == '_')).filter(|w| !w.is_empty()).map(str::to_lowercase).collect();
    let last = words.last().map(String::as_str).unwrap_or("");
    let first = words.first().map(String::as_str).unwrap_or("");
    let pipe = src[ls..start].trim_end().ends_with('|') || src[ls..start].trim_end().ends_with("|=");
    let mut items: Vec<Item> = Vec::new();
    let word = |w: &str, ru: &'static str, en: &'static str| Item { label: w.to_string(), insert: w.to_string(), kind: Kind::Keyword, detail: t(ru, en).into() };
    if pipe {
        items.extend([word("number", "в число", "to a number"), word("string", "в строку; дату по маске: | string mmyyyy", "to a string; a date by a mask: | string mmyyyy"), word("list", "в список", "to a list"), word("date", "в дату / дату в текст: | date yyyymmdd", "to a date / a date to text: | date yyyymmdd")]);
        let op = |w: &str, ins: &str, ru: &'static str, en: &'static str| Item { label: w.to_string(), insert: ins.to_string(), kind: Kind::Function, detail: t(ru, en).into() };
        items.extend([
            op("push", "push $0", "добавить в конец; push x at 0 — в начало", "add at the end; push x at 0 — at the start"),
            op("pop", "pop", "убрать последний; pop 0 — первый; у словаря pop 'ключ'", "take off the last; pop 0 — the first; a dictionary's pop 'key'"),
            op("remove", "remove $0", "убрать все, равные значению", "take off all equal to a value"),
            op("map", "map $0", "каждый элемент (it) во что-то: map it * 2", "each item (it) into something: map it * 2"),
            op("filter", "filter $0", "оставить подходящие: filter it > 3", "keep those that fit: filter it > 3"),
            op("sort", "sort", "по возрастанию; sort desc; sort by it.поле", "ascending; sort desc; sort by it.field"),
            op("reverse", "reverse", "в обратном порядке", "in reverse"),
            op("unique", "unique", "без повторов", "without repeats"),
            op("join", "join $0", "в текст через ', ' или join '-'", "to text with ', ' or join '-'"),
            op("range", "range $0", "период даты по частям: 2026 | range month", "a date's period in parts: 2026 | range month"),
        ]);
        // The script's own functions: x | f is f(x).
        for (f, params) in crate::script::fun_names(src, d) {
            items.push(Item { label: f.clone(), insert: f.clone(), kind: Kind::Function, detail: format!("@fun {f}{params}") });
        }
    } else if first == "end" && words.len() == 1 {
        items.extend(["for", "while", "if", "match", "fun"].map(|w| word(w, "", "")));
    } else if first == "on" {
        if last == "on" {
            items.push(word("error", "", ""));
        } else {
            items.extend([word("continue", "дальше после ошибки", "go on after an error"), word("stop", "стоп на ошибке", "stop at an error")]);
        }
    } else {
        if last == "range" || words.iter().any(|w| w == "range") && last.chars().all(|c| c.is_ascii_digit()) {
            items.extend(["second", "minute", "hour", "day", "week", "month", "quarter", "year"].map(|w| word(w, "на что разбить период", "what to cut the period into")));
        } else if last == "step" || words.iter().any(|w| w == "step") && last.chars().all(|c| c.is_ascii_digit()) {
            items.extend(["second", "minute", "hour", "day", "week", "month", "quarter", "year"].map(|w| word(w, "шаг диапазона дат", "a date range's step")));
        }
        if first == "for" && !words.iter().any(|w| w == "in") && words.len() >= 2 {
            items.push(word("in", "", ""));
            if !words.iter().any(|w| w == "as") {
                items.push(word("as", "каждый элемент по маске: as yyyymm, as date yyyymm", "each item by a mask: as yyyymm, as date yyyymm"));
            }
        }
        items.extend(var_items(Kind::Param));
        if words.iter().any(|w| matches!(w.as_str(), "map" | "filter" | "sort" | "where")) {
            items.push(Item { label: "it".into(), insert: "it".into(), kind: Kind::Param, detail: t("текущий элемент", "the item at hand").into() });
            if last == "sort" || words.iter().rev().take(3).any(|w| w == "by") {
                items.extend([word("desc", "по убыванию", "descending"), word("by", "по чему: sort by it.n", "by what: sort by it.n")]);
            }
        }
        for f in crate::script::FUNCTIONS {
            items.push(Item { label: f.to_string(), insert: format!("{f}($0)"), kind: Kind::Function, detail: String::new() });
        }
        for (f, params) in crate::script::fun_names(src, d) {
            items.push(Item { label: f.clone(), insert: format!("{f}($0)"), kind: Kind::Function, detail: format!("@fun {f}{params}") });
        }
        if words.iter().any(|w| w == "in") || matches!(first, "if" | "elif" | "while" | "case") {
            items.extend([word("step", "шаг диапазона: 1..10 step 2", "a range's step: 1..10 step 2"), word("and", "", ""), word("or", "", ""), word("not", "", ""), word("true", "", ""), word("false", "", ""), word("null", "", "")]);
        }
        if prefix.is_empty() && !forced {
            return Some(Hints { range: start..at, items: Vec::new() }).filter(|_| false);
        }
    }
    items.retain(|i| fits(&i.label) && i.label.to_lowercase() != prefix);
    (!items.is_empty()).then_some(Hints { range: start..at, items })
}

/// Hints at `at` (None inside strings and comments, or with nothing to say).
/// (`lent`: relations from elsewhere, a notebook's CTEs from cells above.)
/// The query of a directive (`-- @set n = (select …)`) that `at` is in:
/// its text's range.
fn directive_query(src: &str, at: usize) -> Option<Range<usize>> {
    if !src.is_char_boundary(at) {
        return None;
    }
    let ls = src[..at].rfind('\n').map_or(0, |i| i + 1);
    let le = src[at..].find('\n').map_or(src.len(), |i| at + i);
    let line = &src[ls..le];
    let lead = line.len() - line.trim_start().len();
    let comment = line[lead..].trim_end_matches('\r');
    if !comment.starts_with("--") {
        return None;
    }
    let base = ls + lead;
    // (The caret in the indent before the "--": not in it.)
    if at < base {
        return None;
    }
    let found = crate::script::paint(comment, &mut Vec::new())?
        .into_iter()
        .find(|(r, p)| *p == crate::script::Paint::Query && base + r.start <= at && at <= base + r.end)
        .map(|(r, _)| base + r.start..base + r.end);
    // A query being started: "(sel", "'sel" (a string still open).
    found.or_else(|| {
        let line = &src[base..at];
        let quote = line.rfind(['\'', '"']).filter(|&k| line[..k].matches(line[k..].chars().next().unwrap()).count() % 2 == 0);
        let open = line.rfind('(').max(quote)? + base + 1;
        let w = src[open..at].trim_start().to_ascii_lowercase();
        (!w.is_empty() && w.chars().all(|c| c.is_ascii_alphabetic()) && ("select".starts_with(&w) || "with".starts_with(&w))).then(|| open..at)
    })
}

#[cfg(test)]
mod directive_query_tests {
    #[test]
    fn caret_anywhere_on_directive_lines() {
        // Every place on lines with an indent before the "--" (and none after).
        for src in [" --@print(msfo_sql | sql)\n INSERT INTO t &msfo_sql\n", "\t--@set q = (sel\n", "  -- @var x = 'sel"] {
            for at in 0..=src.len() {
                if src.is_char_boundary(at) {
                    let _ = super::directive_query(src, at);
                    let _ = super::hints(src, at, crate::sql::Dialect::Oracle, &[], &[], &[], super::NO_DB, Default::default(), true, false);
                }
            }
        }
    }
}

pub fn hints(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], routines: &[Routine], db: Db, case: Case, forced: bool, quote_schemas: bool) -> Option<Hints> {
    let at = at.min(src.len());
    // In a directive's query: the query's own hints.
    if let Some(q) = src.contains('@').then(|| directive_query(src, at)).flatten() {
        let h = hints_here(&src[q.clone()], at - q.start, d, rels, lent, routines, db, case, forced, quote_schemas)?;
        return Some(Hints { range: q.start + h.range.start..q.start + h.range.end, items: h.items });
    }
    if src.contains('@') {
        if let Some(h) = directive_hints(src, at, d, forced) {
            return Some(h);
        }
    }
    // A script's names made with &x: hinted as they come out
    // ("from bis.calls_&m c" — c's columns).
    if let Some((text, map)) = crate::script::resolved(src, at, d) {
        if let Some(delta) = shift(&map, at) {
            let new_at = (at as isize + delta) as usize;
            let back = |p: usize| (p as isize - delta) as usize;
            // (Not when the word typed runs into what was put in.)
            let mut last = 0;
            let mut before = 0isize;
            for (r, n) in map.iter().filter(|(r, _)| r.end <= at) {
                last = (r.start as isize + before) as usize + n;
                before += *n as isize - r.len() as isize;
            }
            if let Some(h) = hints_here(&text, new_at, d, rels, lent, routines, db, case, forced, quote_schemas) {
                if h.range.start >= last {
                    return Some(Hints { range: back(h.range.start)..back(h.range.end), items: h.items });
                }
            }
        }
    }
    hints_here(src, at, d, rels, lent, routines, db, case, forced, quote_schemas)
}

/// A script's text with its &x put in (script::resolved), `at` moved
/// along: None when there are none, or `at` is inside one.
pub fn resolved_at(src: &str, at: usize, d: Dialect) -> Option<(String, Vec<(Range<usize>, usize)>, usize)> {
    let (text, map) = crate::script::resolved(src, at, d)?;
    let delta = shift(&map, at)?;
    Some((text, map, (at as isize + delta) as usize))
}

/// A place in the resolved text back in the script's (inside what an &x
/// became: the &x's start, or its end for an end).
pub fn back(map: &[(Range<usize>, usize)], p: usize, end: bool) -> usize {
    let mut before = 0isize;
    for (r, n) in map {
        let (a, b) = ((r.start as isize + before) as usize, (r.start as isize + before) as usize + n);
        if p < a {
            break;
        }
        if p < b || (end && p == b) {
            return if end { r.end } else { r.start };
        }
        before += *n as isize - r.len() as isize;
    }
    (p as isize - before) as usize
}

/// How far `at` moves when a script's &x are put in (None: it's in one).
fn shift(map: &[(Range<usize>, usize)], at: usize) -> Option<isize> {
    let mut delta = 0isize;
    for (r, n) in map {
        if r.start < at && at < r.end {
            return None;
        }
        if r.end <= at {
            delta += *n as isize - r.len() as isize;
        }
    }
    Some(delta)
}

#[allow(clippy::too_many_arguments)]
fn hints_here(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], routines: &[Routine], db: Db, case: Case, forced: bool, quote_schemas: bool) -> Option<Hints> {
    // A column's value: its values seen in the table, nothing else.
    if let Some(h) = value_hints(src, at, d, rels, lent, db.values, forced) {
        return h;
    }
    // In a PL/pgSQL body (a $$ string): its own names.
    if super::vars::in_body(src, at, d) {
        return body_hints(src, at, d, rels, forced);
    }
    // In a PL/pgSQL body (a $$ string): its own names.
    if super::vars::in_body(src, at, d) {
        return body_hints(src, at, d, rels, forced);
    }
    let toks = lex::lex(src, d);
    if toks.iter().any(|t| t.start < at && (at < t.end || (t.open || t.kind == Tk::LineComment) && at <= t.end) && matches!(t.kind, Tk::Str | Tk::LineComment | Tk::BlockComment | Tk::Quoted)) {
        return None;
    }
    let start = src[..at].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '$').last().map_or(at, |(i, _)| i);
    let prefix = &src[start..at];
    let qualifier = src[..start].strip_suffix('.').map(|before| {
        let s = before.char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '"' || *c == '`').last().map_or(before.len(), |(i, _)| i);
        before[s..].trim_matches(|c| c == '"' || c == '`').to_string()
    });
    let stmt = super::statement_at(src, at, d, true).unwrap_or(0..src.len());
    // A table's partition: its own, nothing else (even before a letter's typed).
    if qualifier.is_none() {
        let text = &src[stmt.start..start];
        let b: Vec<Tok> = lex::lex(text, d).into_iter().filter(|t| !t.trivia()).collect();
        if let Some((schema, table, sub, given)) = partition_here(text, &b, d) {
            let key = target_of(schema, table, rels);
            let list = db.parts.get(&(key.0.to_lowercase(), key.1.to_lowercase()))?;
            let p = prefix.to_lowercase();
            let (part, subpart) = (crate::i18n::t("партиция", "partition"), crate::i18n::t("подпартиция", "subpartition"));
            let mut items: Vec<(u8, Item)> = list
                .iter()
                .filter(|x| x.sub == sub && !given.iter().any(|g| g.eq_ignore_ascii_case(&x.name)))
                .filter_map(|x| {
                    let l = x.name.to_lowercase();
                    let rank = if l.starts_with(&p) { 0 } else if l.contains(&p) { 1 } else { return None };
                    let bound = x.bound.split_whitespace().collect::<Vec<_>>().join(" ");
                    let what = if x.sub { subpart } else { part };
                    let detail = if bound.is_empty() { what.to_string() } else { format!("{what} · {}", head_chars(&bound, 60)) };
                    let insert = if super::is_keyword(&x.name, d) || !x.name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$') { quote(&x.name, d) } else { x.name.clone() };
                    Some((rank, Item { label: x.name.clone(), insert, kind: Kind::Partition, detail }))
                })
                .collect();
            // (Stable: the newest first, as the server gave them.)
            items.sort_by_key(|(r, _)| *r);
            let items: Vec<Item> = items.into_iter().map(|(_, i)| i).take(200).collect();
            return (!items.is_empty()).then_some(Hints { range: start..at, items });
        }
    }
    // A routine's call at an argument's start: its parameters by name.
    let call = if qualifier.is_none() {
        let b: Vec<Tok> = lex::lex(&src[stmt.start..start], d).into_iter().filter(|t| !t.trivia()).collect();
        call_here(&src[stmt.start..start], &b)
    } else {
        None
    };
    let mut params: Vec<Item> = Vec::new();
    if let Some((q, name, given)) = &call {
        for r in routines_named(routines, q.as_deref(), name) {
            for a in &r.args {
                if a.name.is_empty() || given.iter().any(|g| g.eq_ignore_ascii_case(&a.name)) || params.iter().any(|p| p.label.eq_ignore_ascii_case(&a.name)) {
                    continue;
                }
                let mut detail = a.ty.clone();
                if !a.mode.is_empty() && a.mode != "IN" {
                    detail = format!("{} {detail}", a.mode);
                }
                if a.default {
                    detail += crate::i18n::t(" · есть по умолчанию", " · has a default");
                }
                params.push(Item { label: a.name.clone(), insert: format!("{} => $0", quote(&a.name, d)), kind: Kind::Param, detail });
            }
        }
    }
    if prefix.is_empty() && qualifier.is_none() && !forced && params.is_empty() {
        return None;
    }
    // (Just opened: only its parameters.)
    if prefix.is_empty() && !forced && !params.is_empty() {
        return Some(Hints { range: start..at, items: params });
    }
    let stmt_text = &src[stmt.start..stmt.end.max(at)];
    // Its own CTEs and subqueries, then what's lent, then the database's.
    let Seen { refs, made } = seen(stmt_text, start - stmt.start, d, &[lent, rels]);
    let own: Vec<Relation> = made.iter().map(|(r, _)| r.clone()).collect();
    let look = |r: &Ref| find(&own, r).or_else(|| find(lent, r)).or_else(|| find(rels, r));
    let ctes = || made.iter().filter(|(_, c)| *c).map(|(r, _)| r).chain(lent).map(|r| Item { label: r.name.clone(), insert: quote(&r.name, d), kind: Kind::Table, detail: format!("WITH · {}", r.cols.len()) });
    let before: Vec<Tok> = lex::lex(&src[stmt.start..start], d).into_iter().filter(|t| !t.trivia()).collect();
    let prev = before.last().map(|t| t.text(&src[stmt.start..start]).to_ascii_uppercase()).unwrap_or_default();
    let mut items: Vec<Item> = params;
    // A lower UNION side's alias: the first side's name for that column.
    if qualifier.is_none() {
        if let Some(n) = super::inlay::union_name_at(&src[stmt.start..stmt.end.max(at)], d, start - stmt.start) {
            if n.to_lowercase().starts_with(&prefix.to_lowercase()) && !n.eq_ignore_ascii_case(prefix) {
                let bare = n.chars().all(|c| c.is_alphanumeric() || c == '_') && !n.starts_with(|c: char| c.is_ascii_digit());
                items.push(Item { label: n.clone(), insert: if bare { n.clone() } else { quote(&n, d) }, kind: Kind::Expr, detail: crate::i18n::t("имя колонки из первого SELECT", "the column's name in the first SELECT").into() });
            }
        }
    }
    // GROUP BY, ORDER BY: the query's own SELECT first; HAVING: aggregates.
    let (clause, select) = clause_here(&src[stmt.start..start], &before);
    if qualifier.is_none() {
        let sel = select.map(|k| select_items(&src[stmt.start..start], &before[k + 1..])).unwrap_or_default();
        let from_select = crate::i18n::t("из SELECT", "from SELECT");
        match clause.as_str() {
            "GROUP BY" => items.extend(sel.iter().filter(|(_, _, agg)| !agg).map(|(e, _, _)| Item { label: e.clone(), insert: e.clone(), kind: Kind::Expr, detail: from_select.into() })),
            "ORDER BY" => items.extend(sel.iter().map(|(e, a, _)| {
                let x = a.as_ref().map_or_else(|| e.clone(), |a| quote(a, d));
                Item { label: x.clone(), insert: x, kind: Kind::Expr, detail: if a.is_some() { format!("{from_select}: {e}") } else { from_select.into() } }
            })),
            "HAVING" => {
                let agg = crate::i18n::t("агрегат", "aggregate");
                items.extend(sel.iter().filter(|(_, _, agg)| *agg).map(|(e, _, _)| Item { label: e.clone(), insert: e.clone(), kind: Kind::Expr, detail: from_select.into() }));
                for f in ["COUNT(*)", "COUNT(DISTINCT $0)", "SUM($0)", "AVG($0)", "MIN($0)", "MAX($0)"] {
                    let f = if d == Dialect::ClickHouse { f.to_lowercase().replace("distinct", "DISTINCT") } else { case.apply(f) };
                    items.push(Item { label: f.replace("$0", "…"), insert: f, kind: Kind::Expr, detail: agg.into() });
                }
            }
            _ => {}
        }
    }
    let col = |rel: &Relation, name: &str, ty: &str, owner: &str| Item { label: col_label(name), insert: col_text(rel, name, d), kind: Kind::Column, detail: format!("{ty} · {owner}") };
    if let Some(q) = &qualifier {
        // alias. or table. → columns; schema. → its tables.
        if let Some(r) = refs.iter().find(|r| r.alias.eq_ignore_ascii_case(q)).cloned().or_else(|| Some(Ref { alias: q.clone(), schema: None, table: q.clone() })) {
            if let Some(rel) = look(&r) {
                items.extend(rel.cols.iter().map(|(c, ty)| col(rel, c, ty, &rel.name)));
            }
        }
        items.extend(rels.iter().filter(|r| r.schema.eq_ignore_ascii_case(q)).map(|r| Item { label: r.name.clone(), insert: quote(&r.name, d), kind: Kind::Table, detail: r.schema.clone() }));
        // package. → its functions and procedures (DBMS_RANDOM.VALUE…);
        // schema. → its own and its packages.
        items.extend(routine_items(routines.iter().filter(|r| r.package.eq_ignore_ascii_case(q) || (r.package.is_empty() && r.schema.eq_ignore_ascii_case(q))), false, case, ""));
        let mut pkgs: Vec<&str> = routines.iter().filter(|r| !r.package.is_empty() && r.schema.eq_ignore_ascii_case(q)).map(|r| r.package.as_str()).collect();
        pkgs.dedup();
        items.extend(pkgs.into_iter().map(|p| Item { label: p.to_string(), insert: cased_name(p, case), kind: Kind::Schema, detail: crate::i18n::t("пакет", "package").into() }));
    } else if matches!(prev.as_str(), "FROM" | "JOIN" | "APPLY" | "LATERAL" | "INTO" | "UPDATE" | "TABLE" | "TRUNCATE" | "DESCRIBE" | "DESC") || (prev == "," && before.iter().rev().find(|t| t.kind == Tk::Keyword).is_some_and(|t| t.text(&src[stmt.start..start]).eq_ignore_ascii_case("FROM"))) {
        let mut schemas: Vec<&str> = rels.iter().map(|r| r.schema.as_str()).collect();
        schemas.dedup();
        items.extend(ctes());
        items.extend(rels.iter().map(|r| Item { label: r.name.clone(), insert: qualified(r, d, quote_schemas), kind: Kind::Table, detail: format!("{} · {}", r.schema, r.cols.len()) }));
        items.extend(schemas.iter().map(|s| Item { label: s.to_string(), insert: schema_name(s, d, quote_schemas), kind: Kind::Schema, detail: String::new() }));
    } else {
        if prev == "ON" {
            items.extend(join_guesses(look, &refs, d, db.keys));
        }
        if !prefix.is_empty() || forced {
            items.extend(next_clauses(&src[stmt.start..start], &before, &clause, d, case));
            items.extend(join_rest(&src[stmt.start..start], &before, &clause, d, case));
        }
        for r in &refs {
            if let Some(rel) = look(r) {
                items.extend(rel.cols.iter().map(|(c, ty)| col(rel, c, ty, &r.alias)));
            }
        }
        items.extend(var_items(src, at, d, rels));
        // (One's own as written; the program's in the case of the settings.)
        let own;
        let snips: &[crate::snippets::Snip] = match db.snippets {
            Some(s) => s,
            None => {
                own = crate::snippets::offered(&crate::snippets::Prefs::default(), d);
                &own
            }
        };
        items.extend(snips.iter().map(|s| Item { label: s.key.clone(), insert: if s.cased { crate::snippets::cased_body(&s.body, case, d) } else { s.body.clone() }, kind: Kind::Snippet, detail: s.about.clone() }));
        items.extend(super::keywords(d).into_iter().map(|k| Item { label: k.to_string(), insert: case.apply(k), kind: Kind::Keyword, detail: String::new() }));
        items.extend(super::functions(d).into_iter().map(|f| {
            let name = if d == Dialect::ClickHouse { f.to_string() } else { case.apply(f) };
            Item { label: f.to_string(), insert: format!("{name}($0)"), kind: Kind::Function, detail: String::new() }
        }));
        // Routines: the user's and the database's own, packages' with
        // their package (DBMS_RANDOM.VALUE).
        // (Only by a letter typed: there may be tens of thousands.)
        if !prefix.is_empty() {
            items.extend(routine_items(routines.iter(), true, case, prefix));
        }
        items.extend(ctes());
        items.extend(rels.iter().map(|r| Item { label: r.name.clone(), insert: qualified(r, d, quote_schemas), kind: Kind::Table, detail: r.schema.clone() }));
    }
    let p = prefix.to_lowercase();
    let mut scored: Vec<(u8, Item)> = items
        .into_iter()
        .filter_map(|it| {
            let l = it.label.to_lowercase();
            let s = if p.is_empty() || l.starts_with(&p) {
                0
            } else if l.contains(&p) {
                1
            } else if it.kind == Kind::Column && subsequence(&p, &l) {
                2
            } else {
                return None;
            };
            // What the place itself suggests goes first: its own that start
            // with what's typed, then its own that hold it, then the rest.
            let context = matches!(it.kind, Kind::Param | Kind::Expr | Kind::Join | Kind::Clause);
            let rank = if context { s } else { s + 2 };
            // Snippets only by their exact start; keywords need a letter typed.
            if (it.kind == Kind::Snippet && s != 0 || matches!(it.kind, Kind::Keyword | Kind::Function | Kind::Snippet) && p.is_empty()) && qualifier.is_none() && !(forced && it.kind != Kind::Snippet) {
                return None;
            }
            // The word itself, typed out.
            if l == p && it.kind == Kind::Keyword {
                return None;
            }
            Some((rank, it))
        })
        .collect();
    // Columns, the SELECT's own and parameters keep their order; the rest
    // go shortest first.
    scored.sort_by(|a, b| {
        let o = a.0.cmp(&b.0).then(a.1.kind.cmp(&b.1.kind));
        if matches!(a.1.kind, Kind::Column | Kind::Expr | Kind::Param) { o } else { o.then(a.1.label.len().cmp(&b.1.label.len())).then(a.1.label.cmp(&b.1.label)) }
    });
    scored.dedup_by(|a, b| a.1.label == b.1.label && a.1.kind == b.1.kind && a.1.detail == b.1.detail);
    let items: Vec<Item> = scored.into_iter().map(|(_, i)| i).take(60).collect();
    (!items.is_empty()).then_some(Hints { range: start..at, items })
}

/// The names a procedure declared that are seen at `at`.
fn var_items(src: &str, at: usize, d: Dialect, rels: &[Relation]) -> Vec<Item> {
    super::vars::seen(src, at, d, rels, true).into_iter().map(|v| Item { detail: v.detail(), insert: v.name.clone(), label: v.name, kind: Kind::Var }).collect()
}

/// Hints in a PL/pgSQL body: its variables and its function's parameters.
fn body_hints(src: &str, at: usize, d: Dialect, rels: &[Relation], forced: bool) -> Option<Hints> {
    let start = src[..at].char_indices().rev().take_while(|(_, c)| c.is_alphanumeric() || *c == '_' || *c == '$').last().map_or(at, |(i, _)| i);
    // (Not after a dot, nor in the body's strings and comments.)
    if src[..start].ends_with('.') || (start == at && !forced) {
        return None;
    }
    let body = lex::lex(src, d).into_iter().find(|t| t.kind == Tk::Str && t.start < at && at < t.end)?;
    let tag_len = src[body.start + 1..].find('$').map_or(1, |i| i + 2);
    let inner = body.start + tag_len..body.end;
    let inside = lex::lex(&src[inner.clone()], d);
    if inside.iter().any(|t| inner.start + t.start < at && at <= inner.start + t.end && matches!(t.kind, Tk::Str | Tk::LineComment | Tk::BlockComment)) {
        return None;
    }
    let p = src[start..at].to_lowercase();
    let mut items: Vec<Item> = var_items(src, at, d, rels).into_iter().filter(|i| i.label.to_lowercase().starts_with(&p) && i.label.to_lowercase() != p).collect();
    items.extend(var_items(src, at, d, rels).into_iter().filter(|i| !i.label.to_lowercase().starts_with(&p) && i.label.to_lowercase().contains(&p)));
    (!items.is_empty()).then_some(Hints { range: start..at, items })
}

/// A name as hints put it in: in the hints' case where it's a plain
/// upper case one (Oracle's), as it is otherwise.
fn cased_name(n: &str, case: Case) -> String {
    if n.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '$' || c == '.') { case.apply(n) } else { n.to_string() }
}

/// Routines as hints, one per name (overloads together): `whole` — with
/// their package before the name; only those holding `typed` (any case).
/// Called with nothing: the bare name (the brackets are the user's to
/// add); with something to give: brackets.
fn routine_items<'a>(routines: impl Iterator<Item = &'a Routine>, whole: bool, case: Case, typed: &str) -> Vec<Item> {
    let typed = typed.to_lowercase();
    let mut groups: Vec<(String, Vec<&Routine>)> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    // A letter or two: by their start only (most names hold one).
    let short = typed.len() < 3;
    let fits = |n: &str| if short { n.len() >= typed.len() && n.as_bytes()[..typed.len()].eq_ignore_ascii_case(typed.as_bytes()) } else { contains_lower(n, &typed) };
    for r in routines {
        // (Cheap first: the name itself must hold it, or the package.)
        if !typed.is_empty() && !fits(&r.name) && !(whole && fits(&r.package)) {
            continue;
        }
        let label = if whole && !r.package.is_empty() { format!("{}.{}", r.package, r.name) } else { r.name.clone() };
        if !typed.is_empty() && !label.to_lowercase().contains(&typed) {
            continue;
        }
        match at.get(&label) {
            Some(&k) => groups[k].1.push(r),
            None => {
                at.insert(label.clone(), groups.len());
                groups.push((label, vec![r]));
            }
        }
    }
    // (Of so many only a few are shown: those starting with it first.)
    if groups.len() > 200 {
        groups.sort_by_key(|(l, _)| !l.to_lowercase().starts_with(&typed));
        groups.truncate(200);
    }
    groups
        .into_iter()
        .map(|(label, g)| {
            let bare = g.iter().any(|r| r.args.is_empty());
            let name = cased_name(&label, case);
            let insert = if bare { name } else { format!("{name}($0)") };
            // The shortest call shown; how many more there are.
            let r = g.iter().min_by_key(|r| r.args.len()).unwrap();
            let args: Vec<String> = r.args.iter().map(|a| format!("{}{} {}", a.name.to_lowercase(), if a.default { "?" } else { "" }, a.ty)).collect();
            let mut detail = format!("({})", args.join(", "));
            if !r.ret.is_empty() {
                detail += &format!(" → {}", r.ret);
            }
            if g.len() > 1 {
                detail += &format!(" · +{}", g.len() - 1);
            }
            Item { label, insert, kind: Kind::Function, detail }
        })
        .collect()
}

/// `s` holds `lower` (already lower case), any case, without allocating
/// for ASCII.
fn contains_lower(s: &str, lower: &str) -> bool {
    if s.is_ascii() && lower.is_ascii() {
        let (h, n) = (s.as_bytes(), lower.as_bytes());
        n.is_empty() || h.windows(n.len()).any(|w| w.iter().zip(n).all(|(a, b)| a.to_ascii_lowercase() == *b))
    } else {
        s.to_lowercase().contains(lower)
    }
}

fn head_chars(s: &str, n: usize) -> String {
    match s.char_indices().nth(n) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

fn subsequence(p: &str, s: &str) -> bool {
    let mut it = s.chars();
    p.chars().all(|c| it.any(|x| x == c))
}


#[cfg(test)]
mod tests {
    use super::*;

    fn rels() -> Vec<Relation> {
        vec![
            Relation { schema: "public".into(), name: "users".into(), cols: vec![("id".into(), "int".into()), ("name".into(), "text".into())], qualify: false, written: false },
            Relation { schema: "public".into(), name: "orders".into(), cols: vec![("id".into(), "int".into()), ("user_id".into(), "int".into()), ("total".into(), "numeric".into())], qualify: false, written: false },
        ]
    }

    fn labels_at(src: &str, at: &str, lent: &[Relation]) -> Vec<(String, String)> {
        let at = src.find(at).unwrap() + at.len();
        hints(src, at, Dialect::Postgres, &rels(), lent, &[], NO_DB, Case::Upper, true, false).map(|h| h.items.into_iter().filter(|i| i.kind == Kind::Column || i.kind == Kind::Table).map(|i| (i.label, i.detail)).collect()).unwrap_or_default()
    }

    #[test]
    fn procedure_variables_in_hints() {
        // PL/SQL: the routine's own and the package's, with their types.
        let src = "create or replace package body p is\n  g_n pls_integer;\n  procedure a(p_id number) is\n    v_total number(10,2) := 0;\n  begin\n    v_\n  end a;\n  procedure b is\n    v_other date;\n  begin\n    null;\n  end b;\nend p;\n/\n";
        let at = src.find("    v_\n").unwrap() + 6;
        let h = hints(src, at, Dialect::Oracle, &[], &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        let vars: Vec<(&str, &str)> = h.items.iter().filter(|i| i.kind == Kind::Var).map(|i| (i.label.as_str(), i.detail.as_str())).collect();
        assert_eq!(vars, vec![("v_total", "number(10,2) · переменная")], "{:?}", h.items);
        let h = hints(src, at - 2, Dialect::Oracle, &[], &[], &[], NO_DB, Case::Upper, true, false).unwrap();
        let vars: Vec<&str> = h.items.iter().filter(|i| i.kind == Kind::Var).map(|i| i.label.as_str()).collect();
        assert!(vars.contains(&"g_n") && vars.contains(&"p_id") && !vars.contains(&"v_other"), "{vars:?}");
        // PL/pgSQL: inside the $$ body.
        let src = "create function f(p_id int) returns int language plpgsql as $$\ndeclare\n  v_sum numeric := 0;\nbegin\n  return v_s + p_\nend;\n$$;\n";
        let at = src.find("v_s +").unwrap() + 3;
        let h = hints(src, at, Dialect::Postgres, &[], &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items.iter().map(|i| (i.label.as_str(), i.kind)).collect::<Vec<_>>(), vec![("v_sum", Kind::Var)]);
        let at = src.find("p_\n").unwrap() + 2;
        let h = hints(src, at, Dialect::Postgres, &[], &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items[0].label, "p_id");
        assert!(h.items[0].detail.starts_with("int · параметр"), "{}", h.items[0].detail);
        // Not in the body's strings.
        let src = "create function f(p_id int) returns text language plpgsql as $$ begin return 'p_'; end; $$;";
        let at = src.find("p_'").unwrap() + 2;
        assert!(hints(src, at, Dialect::Postgres, &[], &[], &[], NO_DB, Case::Upper, false, false).is_none());
    }

    fn items_at(src: &str, at: &str, routines: &[Routine], forced: bool) -> Vec<Item> {
        let at = src.find(at).unwrap() + at.len();
        hints(src, at, Dialect::Postgres, &rels(), &[], routines, NO_DB, Case::Upper, forced, false).map(|h| h.items).unwrap_or_default()
    }

    #[test]
    fn a_union_sides_alias_from_the_first() {
        let src = "select u.id, u.name as who from users u union all select o.id, o.status as w from orders o";
        let h = items_at(src, "o.status as w", &[], false);
        assert_eq!(h.first().map(|i| i.label.as_str()), Some("who"), "{h:?}");
        let h = items_at(src, "o.status as ", &[], true);
        assert_eq!(h.first().map(|i| i.label.as_str()), Some("who"), "{h:?}");
    }

    #[test]
    fn clauses_hint_their_own() {
        let src = "select u.name, count(*) as n, sum(o.total) total from users u join orders o on o.user_id = u.id group by  order by ";
        // GROUP BY: what the SELECT has, its aggregates left out.
        let h = items_at(src, "group by ", &[], true);
        let exprs: Vec<&str> = h.iter().filter(|i| i.kind == Kind::Expr).map(|i| i.label.as_str()).collect();
        assert_eq!(exprs, ["u.name"], "{h:?}");
        assert_eq!(h[0].label, "u.name");
        // ORDER BY: aliases where given.
        let h = items_at(src, "order by ", &[], true);
        let exprs: Vec<&str> = h.iter().filter(|i| i.kind == Kind::Expr).map(|i| i.insert.as_str()).collect();
        assert_eq!(exprs, ["u.name", "n", "total"], "{h:?}");
        // HAVING: the aggregates first, then the usual ones; typed: by it.
        let src = "select u.name, count(*) as n from users u group by u.name having s";
        let h = items_at(src, "having s", &[], false);
        assert_eq!(h[0].label, "SUM(…)", "{h:?}");
        let src = "select u.name, count(*) as n from users u group by u.name having ";
        let h = items_at(src, "having ", &[], true);
        assert_eq!(h.iter().take(2).map(|i| i.label.as_str()).collect::<Vec<_>>(), ["count(*)", "COUNT(*)"], "{h:?}");
        // A subquery's own SELECT, not the outer one's.
        let src = "select a from (select b, max(c) m from t group by ) x";
        let h = items_at(src, "group by ", &[], true);
        assert_eq!(h.iter().filter(|i| i.kind == Kind::Expr).map(|i| i.label.as_str()).collect::<Vec<_>>(), ["b"]);
    }

    #[test]
    fn ghosts_of_what_comes_next() {
        let g = |src: &str| ghost(src, src.len(), Dialect::Postgres, &rels(), &[], &[], &[]);
        let src = "select u.name, o.user_id, count(*) as n from users u join orders o on o.user_id = u.id group by ";
        assert_eq!(g(src).as_deref(), Some("u.name, o.user_id"));
        // Typed some of it: the rest.
        assert_eq!(g(&format!("{src}u.na")).as_deref(), Some("me, o.user_id"));
        // One grouped already: the other.
        assert_eq!(g(&format!("{src}u.name, ")).as_deref(), Some("o.user_id"));
        // Something else typed: nothing.
        assert_eq!(g(&format!("{src}x")), None);
        assert_eq!(g("select u.name, count(*) as n from users u group by u.name having ").as_deref(), Some("count(*) "));
        assert_eq!(g("select u.name, count(*) as n from users u group by u.name order by ").as_deref(), Some("u.name"));
        assert_eq!(g("select * from users u join orders o on ").as_deref(), Some("o.user_id = u.id"));
        assert_eq!(g("insert into orders (").as_deref(), Some("id, user_id, total"));
        // Mid-line: nothing.
        assert_eq!(ghost("select a from t group by  -- x", 25, Dialect::Postgres, &rels(), &[], &[], &[]), None);
        let r = vec![Routine { ret: String::new(), schema: "public".into(), package: String::new(), name: "f".into(), args: vec![crate::db::Arg { name: "p_a".into(), ..Default::default() }, crate::db::Arg { name: "p_b".into(), ..Default::default() }] }];
        assert_eq!(ghost("select f(p_a => 1, ", 19, Dialect::Postgres, &rels(), &[], &r, &[]).as_deref(), Some("p_b => "));
    }

    #[test]
    fn a_subquerys_columns_as_written() {
        // Oracle keeps customer_id as CUSTOMER_ID: written so, it needs no quotes.
        let ora = vec![Relation { schema: "SHOP".into(), name: "ORDERS".into(), cols: vec![("CUSTOMER_ID".into(), "NUMBER".into()), ("TOTAL".into(), "NUMBER".into())], qualify: false, written: false }];
        let src = "select s.customer_id, s.\"Sum\" from (select customer_id, sum(total) \"Sum\" from orders group by customer_id) s group by s.";
        let at = src.len();
        let h = hints(src, at, Dialect::Oracle, &ora, &[], &[], NO_DB, Case::Upper, true, false).unwrap();
        let cols: Vec<(&str, &str)> = h.items.iter().filter(|i| i.kind == Kind::Column).map(|i| (i.label.as_str(), i.insert.as_str())).collect();
        assert_eq!(cols, [("customer_id", "customer_id"), ("Sum", "\"Sum\"")]);
        // A * over a real table: its own names, quoted where they must be.
        let src = "select x.* from (select * from orders) x";
        let (_, c, _) = star_at(src, src.find('*').unwrap(), Dialect::Oracle, &ora, &[]).unwrap();
        assert_eq!(c.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["CUSTOMER_ID", "TOTAL"]);
    }

    #[test]
    fn one_alias_at_two_levels() {
        let cols = |src: &str, at: &str| -> Vec<String> { labels_at(src, at, &[]).into_iter().map(|x| x.0).collect() };
        // "s" inside and "s" around it: each level its own.
        let src = "select s. from (select s.total, s.user_id from (select * from orders) s where s.) s";
        assert_eq!(cols(src, "where s."), ["id", "user_id", "total"]);
        assert_eq!(cols(src, "select s."), ["total", "user_id"]);
        // A table's alias the same way: "t" users outside, orders inside.
        let src = "select t. from users t where t.id in (select t. from orders t)";
        assert_eq!(cols(src, "select t."), ["id", "name"]);
        assert_eq!(cols(src, "(select t."), ["id", "user_id", "total"]);
        // A correlated subquery still sees the query around it.
        let src = "select * from users u where exists (select 1 from orders o where o.user_id = u.)";
        assert_eq!(cols(src, "= u."), ["id", "name"]);
        // Unfinished: inside a bracket not yet closed.
        let src = "select * from (select x. from (select name from users) x";
        assert_eq!(cols(src, "select x."), ["name"]);
    }

    #[test]
    fn alias_after_null() {
        let ora = vec![Relation { schema: "SHOP".into(), name: "ORDERS".into(), cols: vec![("ID".into(), "NUMBER".into())], qualify: false, written: false }];
        let src = "select s. from (select id, null note, 1 one, case when 1 = 1 then 2 end two, true yes from orders) s";
        let h = hints(src, src.find("s.").unwrap() + 2, Dialect::Oracle, &ora, &[], &[], NO_DB, Case::Upper, true, false).unwrap();
        let cols: Vec<&str> = h.items.iter().filter(|i| i.kind == Kind::Column).map(|i| i.label.as_str()).collect();
        assert_eq!(cols, ["id", "note", "one", "two", "yes"]);
    }

    #[test]
    fn calls_hint_their_parameters() {
        let r = vec![
            Routine { ret: String::new(), schema: "public".into(), package: String::new(), name: "add_order".into(), args: vec![crate::db::Arg { name: "p_user".into(), ty: "integer".into(), mode: "IN".into(), default: false }, crate::db::Arg { name: "p_total".into(), ty: "numeric".into(), mode: "IN".into(), default: true }] },
            Routine { ret: String::new(), schema: "SHOP".into(), package: "PKG".into(), name: "ADD_ORDER".into(), args: vec![crate::db::Arg { name: "P_X".into(), ty: "NUMBER".into(), mode: "IN OUT".into(), default: false }] },
        ];
        // Just opened: its parameters only, each to be named.
        let h = items_at("select add_order(", "add_order(", &r, false);
        assert_eq!(h.iter().map(|i| i.insert.as_str()).collect::<Vec<_>>(), ["p_user => $0", "p_total => $0"]);
        assert!(h[1].detail.contains("numeric"), "{h:?}");
        // Named already: not again.
        let h = items_at("select add_order(p_user => 1, ", "1, ", &r, false);
        assert_eq!(h.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["p_total"]);
        // A package's: by its name.
        let h = items_at("begin pkg.add_order( end;", "add_order(", &r, false);
        assert_eq!(h.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["P_X"]);
        assert!(h[0].detail.starts_with("IN OUT"));
        // Not a call of one known: nothing pops up.
        assert!(items_at("select count(", "count(", &r, false).is_empty());
    }

    #[test]
    fn star_stands_for_columns() {
        let src = "select * from users u join orders o on o.user_id = u.id";
        let (r, cols, q) = star_at(src, 7, Dialect::Postgres, &rels(), &[]).unwrap();
        assert_eq!(r, 7..8);
        assert_eq!(cols.iter().map(|c| format!("{}.{}", c.2, c.0)).collect::<Vec<_>>(), ["u.id", "u.name", "o.id", "o.user_id", "o.total"]);
        assert!(q);
        let src = "select o.*, 1 from orders o";
        let (r, cols, _) = star_at(src, 9, Dialect::Postgres, &rels(), &[]).unwrap();
        assert_eq!(&src[r], "o.*");
        assert_eq!(cols.len(), 3);
        // A subquery's own tables; count(*) isn't a list's.
        let src = "select x.* from (select * from users) x";
        let at = src.rfind('*').unwrap();
        let (_, cols, q) = star_at(src, at, Dialect::Postgres, &rels(), &[]).unwrap();
        assert_eq!((cols.len(), q), (2, false));
        assert!(star_at("select count(*) from users", 13, Dialect::Postgres, &rels(), &[]).is_none());
        assert!(star_at("select 2 * 3 from users", 9, Dialect::Postgres, &rels(), &[]).is_none());
    }

    #[test]
    fn ctes_and_subqueries_hinted() {
        let has = |v: &[(String, String)], l: &str| v.iter().any(|(x, _)| x == l);
        // A CTE: its columns after its alias, plain, `*`, types kept.
        let src = "with big as (select o.id, o.total as sum, count(*) n, u.* from orders o join users u on u.id = o.user_id) select b. from big b";
        let h = labels_at(src, "select b.", &[]);
        assert_eq!(h.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["id", "sum", "n", "id", "name"], "{h:?}");
        assert!(h[0].1.starts_with("int"), "{h:?}");
        // Its name after FROM.
        let src = "with big as (select id from orders) select * from b";
        assert!(has(&labels_at(src, "from b", &[]), "big"));
        // Without an alias; a column list of its own; a CTE over a CTE.
        let src = "with a(x, y) as (select id, total from orders), b as (select * from a) select  from b";
        let h = labels_at(src, "select ", &[]);
        assert!(has(&h, "x") && has(&h, "y"), "{h:?}");
        // A subquery under an alias, and one in a JOIN.
        let src = "select s. from (select user_id, sum(total) as spent from orders group by user_id) s";
        let h = labels_at(src, "select s.", &[]);
        assert_eq!(h.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["user_id", "spent"], "{h:?}");
        let src = "select x. from users u join (select user_id as uid from orders) as x on x.uid = u.id";
        assert!(has(&labels_at(src, "select x.", &[]), "uid"));
        // A scalar subquery in the list is no table.
        let src = "select (select max(id) from orders) m, u. from users u";
        assert!(has(&labels_at(src, "u.", &[]), "name"));
        // Lent (a notebook's WITH cell above).
        let lent = crate::sql::notebook::Known { ctes: vec![crate::sql::notebook::Cte { name: "big".into(), text: "big as (select id, total from orders where total > 900)".into() }], recursive: false }.relations(Dialect::Postgres, &rels());
        let h = labels_at("select g. from big g", "select g.", &lent);
        assert_eq!(h.iter().map(|x| x.0.as_str()).collect::<Vec<_>>(), ["id", "total"], "{h:?}");
        assert!(has(&labels_at("select * from bi", "from bi", &lent), "big"));
    }

    #[test]
    fn alias_columns() {
        let src = "select u. from users u";
        let h = hints(src, 9, Dialect::Postgres, &rels(), &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["id", "name"]);
        let h = hints("select o. from orders o", 9, Dialect::Postgres, &rels(), &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), vec!["id", "user_id", "total"]);
        let src = "select o.to from orders as o";
        let h = hints(src, 11, Dialect::Postgres, &rels(), &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items[0].label, "total");
        assert_eq!(h.range, 9..11);
    }

    #[test]
    fn tables_after_from_and_joins() {
        let src = "select * from us";
        let h = hints(src, src.len(), Dialect::Postgres, &rels(), &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items[0].label, "users");
        let src = "select * from users u join orders o on ";
        let h = hints(src, src.len(), Dialect::Postgres, &rels(), &[], &[], NO_DB, Case::Upper, true, false).unwrap();
        assert_eq!(h.items[0].insert, "o.user_id = u.id");
    }

    #[test]
    fn tables_off_the_search_path_keep_their_schema() {
        let mut r = rels();
        r.push(Relation { schema: "sales".into(), name: "invoices".into(), cols: vec![("id".into(), "int".into())], qualify: true, written: false });
        let src = "select * from inv";
        let h = hints(src, src.len(), Dialect::Postgres, &r, &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items[0].insert, "sales.invoices");
        // Its columns by alias all the same.
        let h = hints("select i. from sales.invoices i", 9, Dialect::Postgres, &r, &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items[0].label, "id");
    }

    #[test]
    fn keywords_by_case_and_none_in_strings() {
        let h = hints("sel", 3, Dialect::Postgres, &[], &[], &[], NO_DB, Case::Lower, false, false).unwrap();
        assert!(h.items.iter().any(|i| i.insert == "select"));
        assert_eq!(h.items[0].kind, Kind::Snippet);
        assert!(hints("select 'fro", 11, Dialect::Postgres, &[], &[], &[], NO_DB, Case::Upper, false, false).is_none());
    }

    #[test]
    fn directives_hinted() {
        crate::i18n::set_ru(false);
        let h = |src: &str| {
            let at = src.find('‸').unwrap();
            let src = src.replace('‸', "");
            hints(&src, at, Dialect::ClickHouse, &[], &[], &[], NO_DB, Case::Upper, false, false).map(|h| (h.range.clone(), h.items.iter().map(|i| i.label.clone()).collect::<Vec<_>>(), h.items.iter().map(|i| i.insert.clone()).collect::<Vec<_>>()))
        };
        let (_, labels, ins) = h("  -- @fo‸").unwrap();
        assert_eq!(labels, ["for"]);
        // (The line's indent: put on each next line as the snippet goes in.)
        assert_eq!(ins, ["for i in $0\n-- @end for"]);
        let laid = crate::snippets::lay(&ins[0], &crate::snippets::Vars { indent: "  ", ..Default::default() });
        assert_eq!((laid.text.as_str(), laid.stops), ("for i in \n  -- @end for", vec![vec![9..9]]));
        // An open block: its end first.
        let (_, labels, _) = h("-- @for i in 1..3\nselect 1;\n-- @e‸").unwrap();
        assert_eq!(labels[0], "end for");
        // Variables in the directive, and after & in the SQL.
        let (_, labels, _) = h("-- @set shard = 1\n-- @if sh‸").unwrap();
        assert_eq!(labels, ["shard"]);
        // A query in a directive's string: its own hints, started or not.
        let users = vec![Relation { schema: "default".into(), name: "users".into(), cols: vec![("id".into(), "UInt64".into()), ("name".into(), "String".into())], qualify: false, written: false }];
        let hs = |src: &str| {
            let at = src.find('‸').unwrap();
            let src = src.replace('‸', "");
            hints(&src, at, Dialect::ClickHouse, &users, &[], &[], NO_DB, Case::Upper, true, false).map(|h| h.items.iter().map(|i| i.label.clone()).collect::<Vec<_>>()).unwrap_or_default()
        };
        assert_eq!(hs("-- @set q = 'select u.‸ from users u'")[..2], ["id", "name"]);
        assert!(hs("-- @set q = 'sel‸").iter().any(|l| l == "SELECT"), "{:?}", hs("-- @set q = 'sel‸"));
        // A query block's columns through &{x | sql}.
        let src = "-- @var big = query\nselect customer_id, sum(total) as s from orders group by 1\n-- @end query\nselect b.‸ from (&{big | sql}) b;";
        assert_eq!(hs(src)[..2], ["customer_id", "s"]);
        let (r, labels, _) = h("-- @set shard = 1\nselect * from ev_&sh‸").unwrap();
        assert_eq!((r, labels), (36..38, vec!["shard".to_string()]));
        let (_, labels, _) = h("-- @for d in 1..3 step 1 ‸").map(|x| x).unwrap_or_default();
        assert!(labels.is_empty() || labels.contains(&"day".to_string()));
        let (_, labels, _) = h("-- @x = y | d‸").unwrap();
        assert_eq!(labels, ["date"]);
        let (_, labels, _) = h("-- @x = y | ra‸").unwrap();
        assert_eq!(labels, ["range"]);
        let (_, labels, _) = h("-- @for m in 2026 | range mo‸").unwrap();
        assert_eq!(labels, ["month"]);
        let (_, labels, _) = h("-- @for m a‸").unwrap();
        assert!(labels.contains(&"as".to_string()), "{labels:?}");
        let (_, labels, _) = h("-- @for m i‸").unwrap();
        assert!(labels.contains(&"in".to_string()), "{labels:?}");
        let (_, labels, _) = h("-- @end w‸").unwrap();
        assert_eq!(labels, ["while"]);
        let (_, labels, _) = h("-- @on e‸").unwrap();
        assert_eq!(labels, ["error"]);
        // A plain comment: none.
        assert!(h("-- about fo‸").is_none());
        // A directive's query: SQL hints there.
        let (r, labels, _) = h("-- @set n = (sel‸)").unwrap();
        assert!(r == (13..16) && labels.contains(&"SELECT".to_string()), "{r:?} {labels:?}");
        let (_, labels, _) = h("-- @set n = (select count(*) fr‸)").unwrap();
        assert!(labels.contains(&"FROM".to_string()), "{labels:?}");
    }

    #[test]
    fn tables_made_with_amp_hinted() {
        let r = vec![Relation { schema: "BIS".into(), name: "CALLS_062026".into(), cols: vec![("CALL_ID".into(), "NUMBER".into()), ("MSISDN".into(), "VARCHAR2".into())], qualify: false, written: false }];
        let h = |src: &str| {
            let at = src.find('‸').unwrap();
            let src = src.replace('‸', "");
            hints(&src, at, Dialect::Oracle, &r, &[], &[], NO_DB, Case::Upper, false, false).map(|h| (src[h.range.clone()].to_string(), h.items.iter().map(|i| i.label.clone()).collect::<Vec<_>>()))
        };
        let head = "-- @var call_mnth = 202606 | date yyyymm | string mmyyyy\n";
        // By its alias.
        let (word, labels) = h(&format!("{head}SELECT c.ms‸ FROM bis.CALLS_&call_mnth c")).unwrap();
        assert_eq!((word.as_str(), labels[0].as_str()), ("ms", "MSISDN"));
        // By the table's own name, and after the table.
        let (_, labels) = h(&format!("{head}SELECT * FROM bis.CALLS_&call_mnth WHERE call‸")).unwrap();
        assert!(labels.iter().any(|l| l == "CALL_ID"), "{labels:?}");
        // A loop's first pass; a query's value can't be told.
        let (_, labels) = h("-- @for m in ['062026', '072026']\nselect c.‸ from bis.calls_&m c\n-- @end for").unwrap();
        assert!(labels.iter().any(|l| l == "CALL_ID"), "{labels:?}");
        assert!(h("-- @set m = (select 1 from dual)\nselect c.‸ from bis.calls_&m c").is_none_or(|(_, l)| !l.iter().any(|l| l == "CALL_ID")));
        // Ctrl+click on the name: the table it comes out as; places mapped back.
        let src = format!("{head}SELECT c.msisdn FROM bis.CALLS_&call_mnth c WHERE c.call_id = 1");
        let at = src.find("CALLS_").unwrap();
        let (t, map, a) = resolved_at(&src, at, Dialect::Oracle).unwrap();
        match crate::sql::follow::follow(&t, a, Dialect::Oracle, &|_, _| false).map(|x| x.1) {
            Some(crate::sql::follow::Target::Object { name, .. }) => assert!(name.eq_ignore_ascii_case("calls_062026"), "{name}"),
            o => panic!("{o:?}"),
        }
        let w = t.find("WHERE").unwrap();
        assert_eq!(&src[back(&map, w, false)..back(&map, w + 5, true)], "WHERE");
        let inside = t.find("062026").unwrap();
        assert_eq!(&src[back(&map, inside, false)..back(&map, inside + 6, true)], "&call_mnth");
        // Columns in a directive's query.
        let (word, labels) = h("-- @set n = (select c.ms‸ from bis.calls_062026 c)").unwrap();
        assert_eq!((word.as_str(), labels[0].as_str()), ("ms", "MSISDN"));
        // The ghost too.
        let src = format!("{head}SELECT c.call_id FROM bis.CALLS_&call_mnth c WHERE c.");
        let _ = ghost(&src, src.len(), Dialect::Oracle, &r, &[], &[], &[]);
    }

    #[test]
    fn schemas_quoted_when_asked() {
        let r = vec![Relation { schema: "sales".into(), name: "invoices".into(), cols: vec![("id".into(), "int".into())], qualify: true, written: false }];
        let src = "select * from inv";
        let plain = hints(src, src.len(), Dialect::Postgres, &r, &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert!(plain.items.iter().any(|i| i.insert == "sales.invoices"));
        let quoted = hints(src, src.len(), Dialect::Postgres, &r, &[], &[], NO_DB, Case::Upper, false, true).unwrap();
        assert!(quoted.items.iter().any(|i| i.insert == "\"sales\".invoices"), "{:?}", quoted.items.iter().map(|i| &i.insert).collect::<Vec<_>>());
        let ch = hints(src, src.len(), Dialect::ClickHouse, &r, &[], &[], NO_DB, Case::Upper, false, true).unwrap();
        assert!(ch.items.iter().any(|i| i.insert == "`sales`.invoices"));
        let s = "select * from sal";
        let schema = hints(s, s.len(), Dialect::Postgres, &r, &[], &[], NO_DB, Case::Upper, false, true).unwrap();
        assert!(schema.items.iter().any(|i| i.insert == "\"sales\""), "{:?}", schema.items.iter().map(|i| &i.insert).collect::<Vec<_>>());
    }


    #[test]
    fn clickhouse_default_database() {
        let r = vec![Relation { schema: "default".into(), name: "orders".into(), cols: vec![("id".into(), "UInt64".into()), ("total".into(), "Float64".into())], qualify: true, written: false }];
        let ins = |src: &str, at: usize| hints(src, at, Dialect::ClickHouse, &r, &[], &[], NO_DB, Case::Upper, false, false).map(|h| h.items.iter().map(|i| i.insert.clone()).collect::<Vec<_>>()).unwrap_or_default();
        // Put in bare: `default` is a fine name there.
        let src = "select * from ord";
        assert!(ins(src, src.len()).contains(&"default.orders".to_string()), "{:?}", ins(src, src.len()));
        let src = "select * from def";
        assert!(ins(src, src.len()).contains(&"default".to_string()), "{:?}", ins(src, src.len()));
        // Written bare, the statement's hints still work.
        let src = "select o. from default.orders o";
        assert!(ins(src, 9).contains(&"total".to_string()), "{:?}", ins(src, 9));
        let src = "select * from default.";
        assert!(ins(src, src.len()).contains(&"orders".to_string()), "{:?}", ins(src, src.len()));
    }

}

#[cfg(test)]
mod bare_tests {
    use super::*;

    #[test]
    fn needless_quotes_off() {
        let ora = "CREATE TABLE \"SHOP\".\"ORDERS\" (\"ID\" NUMBER, \"lower\" VARCHAR2(5), \"TWO WORDS\" DATE, \"DATE\" DATE, \"V$X#1\" INT, \"_A\" INT)";
        assert_eq!(bare_names(ora, Dialect::Oracle), "CREATE TABLE SHOP.ORDERS (ID NUMBER, \"lower\" VARCHAR2(5), \"TWO WORDS\" DATE, \"DATE\" DATE, V$X#1 INT, \"_A\" INT)".replace("\"_A\"", "_A"));
        assert_eq!(bare_names("CREATE TABLE default.t (`id` UInt64, `my col` String, `default` Int8)", Dialect::ClickHouse), "CREATE TABLE default.t (id UInt64, `my col` String, `default` Int8)");
        assert_eq!(bare_names("select \"order_id\", \"Total\", 'a \"b\"' from \"x$y\"", Dialect::Postgres), "select order_id, \"Total\", 'a \"b\"' from x$y");
        assert_eq!(quote("x$", Dialect::ClickHouse), "`x$`");
        // The highlighter's words that make fine names stay bare.
        for (n, d) in [("system", Dialect::ClickHouse), ("query", Dialect::ClickHouse), ("type", Dialect::ClickHouse), ("default", Dialect::ClickHouse), ("type", Dialect::Postgres), ("comment", Dialect::Postgres), ("key", Dialect::Postgres), ("date", Dialect::Sqlite), ("TYPE", Dialect::Oracle), ("NAME", Dialect::Oracle)] {
            assert_eq!(quote(n, d), n, "{d:?}");
        }
        for (n, d, q) in [("order", Dialect::ClickHouse, "`order`"), ("user", Dialect::Postgres, "\"user\""), ("LEVEL", Dialect::Oracle, "\"LEVEL\""), ("group", Dialect::Sqlite, "\"group\"")] {
            assert_eq!(quote(n, d), q);
        }
        assert_eq!(quote("$x", Dialect::Postgres), "\"$x\"");
    }
}
#[cfg(test)]
mod clause_tests {
    use super::*;

    fn first(src: &str, d: Dialect) -> Vec<String> {
        hints(src, src.len(), d, &[], &[], &[], NO_DB, Case::Upper, false, false).map(|h| h.items.iter().take(2).map(|i| i.label.clone()).collect()).unwrap_or_default()
    }

    #[test]
    fn next_clause_first() {
        let pg = Dialect::Postgres;
        assert_eq!(first("select a, count(*) from users where id > 1 g", pg)[0], "GROUP BY");
        assert_eq!(first("select a, count(*) from users group by a h", pg)[0], "HAVING");
        assert_eq!(first("select a from users where id > 1 o", pg)[0], "ORDER BY");
        assert_eq!(first("select a from users u\n w", pg)[0], "WHERE");
        assert_eq!(first("select a from users order by a l", pg)[0], "LIMIT");
        assert_eq!(first("select a from t order by a f", Dialect::Oracle)[0], "FETCH FIRST");
        // Not where something's still wanted, nor where an alias goes.
        assert_ne!(first("select a from users where id > g", pg).first().map(String::as_str), Some("GROUP BY"));
        assert_ne!(first("select a from users where id > 1 and g", pg).first().map(String::as_str), Some("GROUP BY"));
        assert_ne!(first("select a from users g", pg).first().map(String::as_str), Some("GROUP BY"));
        // Not twice, nor HAVING with no GROUP BY.
        assert_ne!(first("select a from users group by a order by a g", pg).first().map(String::as_str), Some("GROUP BY"));
        let clauses = |src: &str| hints(src, src.len(), pg, &[], &[], &[], NO_DB, Case::Upper, false, false).map(|h| h.items.iter().filter(|i| i.kind == Kind::Clause).count()).unwrap_or(0);
        assert_eq!(clauses("select a from users where x = 1 h"), 0);
        // In a subquery: its own clauses.
        assert_eq!(first("select * from (select a from users where id > 1 g", pg)[0], "GROUP BY");
    }

    #[test]
    fn special_joins_hinted() {
        let all = |src: &str, d| hints(src, src.len(), d, &[], &[], &[], NO_DB, Case::Upper, false, false).map(|h| h.items.iter().filter(|i| i.kind == Kind::Clause).map(|i| i.label.clone()).collect::<Vec<_>>()).unwrap_or_default();
        let ora = all("select * from a x c", Dialect::Oracle);
        assert!(ora.contains(&"CROSS APPLY".to_string()) && ora.contains(&"CROSS JOIN".to_string()), "{ora:?}");
        assert_eq!(all("select * from a x cross a", Dialect::Oracle), ["APPLY"]);
        assert_eq!(all("select * from a x outer a", Dialect::Oracle), ["APPLY"]);
        let ch = all("select * from a x global a", Dialect::ClickHouse);
        assert!(ch.contains(&"ANY LEFT JOIN".to_string()), "{ch:?}");
        let ch = all("select * from a x left a", Dialect::ClickHouse);
        assert!(ch.contains(&"ARRAY JOIN".to_string()) && ch.contains(&"ANTI JOIN".to_string()), "{ch:?}");
        assert!(all("select * from a x g", Dialect::ClickHouse).contains(&"GLOBAL JOIN".to_string()));
        assert!(all("select * from a x a", Dialect::ClickHouse).contains(&"ASOF JOIN".to_string()));
        // Not after UNION ALL, nor in PostgreSQL's.
        assert!(all("select a from t union all l", Dialect::ClickHouse).iter().all(|l| !l.contains("JOIN")));
        assert!(!all("select * from a x c", Dialect::Postgres).contains(&"CROSS APPLY".to_string()));
        // CROSS APPLY's table: the tables offered.
        let src = "select * from a x cross apply ";
        let r = vec![Relation { schema: "s".into(), name: "orders".into(), cols: vec![], qualify: false, written: false }];
        let h = hints(src, src.len(), Dialect::Oracle, &r, &[], &[], NO_DB, Case::Upper, true, false).unwrap();
        assert!(h.items.iter().any(|i| i.kind == Kind::Table && i.label == "orders"));
    }

    #[test]
    fn partitions_hinted_and_alias_kept() {
        use crate::db::Part;
        let ora = vec![Relation { schema: "S".into(), name: "BIG".into(), cols: vec![("ID".into(), "NUMBER".into()), ("MNTH".into(), "DATE".into())], qualify: true, written: false }];
        let part = |n: &str, sub: bool| Part { name: n.into(), sub, bound: if sub { String::new() } else { "< 2026-12-01".into() } };
        let mut parts = Parts::new();
        parts.insert(("s".into(), "big".into()), vec![part("P_20261201", false), part("P_20261101", false), part("SP_A", true)]);
        let at = |src: &str, p: &Parts| hints(src, src.len(), Dialect::Oracle, &ora, &[], &[], Db { parts: p, ..NO_DB }, Case::Upper, false, false).map(|h| h.items);
        // Right after the bracket: all the partitions, newest first, no subpartitions.
        let h = at("SELECT * FROM s.big PARTITION (", &parts).unwrap();
        assert_eq!(h.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["P_20261201", "P_20261101"]);
        assert!(h.iter().all(|i| i.kind == Kind::Partition) && h[0].detail.contains("2026-12-01"), "{h:?}");
        // By what's typed, any case; one given not again; SUBPARTITION its own.
        assert_eq!(at("SELECT * FROM s.big PARTITION (p_202611", &parts).unwrap()[0].label, "P_20261101");
        assert!(at("select * from s.big partition (P_20261201, ", &parts).unwrap().iter().all(|i| i.label != "P_20261201"));
        assert_eq!(at("SELECT * FROM s.big SUBPARTITION (", &parts).unwrap()[0].label, "SP_A");
        // Not known yet: nothing, and the table to ask about.
        assert!(at("SELECT * FROM s.big PARTITION (", &NO_PARTS).is_none());
        assert_eq!(partition_target("select * from s.big partition (", usize::MAX, Dialect::Oracle, &ora), Some(("S".into(), "BIG".into())));
        assert_eq!(partition_target("select * from big partition (p", usize::MAX, Dialect::Oracle, &ora), Some(("S".into(), "BIG".into())));
        assert_eq!(partition_target("select * from s.big where x in (", usize::MAX, Dialect::Oracle, &ora), None);
        assert_eq!(partition_target("select sum(x) over (partition by ", usize::MAX, Dialect::Oracle, &ora), None);
        assert_eq!(partition_target("select * from s.big partition (", usize::MAX, Dialect::Postgres, &ora), None);
        // The alias after the partition: its columns.
        for src in ["SELECT p. FROM s.big PARTITION (p_20261101) p", "SELECT p. FROM s.big SUBPARTITION (sp_a) AS p", "SELECT p. FROM s.big PARTITION FOR (DATE '2026-11-05') p"] {
            let h = hints(src, 9, Dialect::Oracle, &ora, &[], &[], Db { parts: &parts, ..NO_DB }, Case::Upper, false, false).unwrap();
            assert_eq!(h.items.iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["ID", "MNTH"], "{src}");
        }
        let my = vec![Relation { schema: "shop".into(), name: "t".into(), cols: vec![("a".into(), "int".into())], qualify: false, written: false }];
        let h = hints("select x. from t partition (p0, p1) x join t y on 1=1", 9, Dialect::MySql, &my, &[], &[], NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items[0].label, "a");
        assert_eq!(scope("select 1 from s.big partition (p1) p join s.big subpartition (sp) q on 1=1", Dialect::Oracle).iter().map(|r| r.alias.as_str()).collect::<Vec<_>>(), ["p", "q"]);
    }

    #[test]
    fn package_routines_hinted() {
        let own = crate::sql::builtins::of(Dialect::Oracle);
        let mut routines: Vec<Routine> = own.iter().cloned().collect();
        routines.push(Routine { schema: "SHOP".into(), package: "PKG".into(), name: "TOTAL".into(), args: vec![crate::db::Arg { name: "P_ID".into(), ty: "NUMBER".into(), mode: "IN".into(), default: false }], ret: "NUMBER".into() });
        routines.push(Routine { schema: "SHOP".into(), package: String::new(), name: "F_NOW".into(), args: vec![], ret: "DATE".into() });
        let at = |src: &str, case: Case| hints(src, src.len(), Dialect::Oracle, &[], &[], &routines, NO_DB, case, false, false).map(|h| h.items).unwrap_or_default();
        // After the package's name: its own.
        let h = at("select dbms_random.", Case::Upper);
        let labels: Vec<&str> = h.iter().map(|i| i.label.as_str()).collect();
        for f in ["VALUE", "STRING", "RANDOM", "NORMAL"] {
            assert!(labels.contains(&f), "{labels:?}");
        }
        let v = h.iter().find(|i| i.label == "VALUE").unwrap();
        assert_eq!((v.insert.as_str(), v.kind), ("VALUE", Kind::Function));
        assert!(v.detail.contains("NUMBER") && v.detail.contains("+1"), "{}", v.detail);
        let st = h.iter().find(|i| i.label == "STRING").unwrap();
        assert_eq!(st.insert, "STRING($0)");
        assert!(st.detail.starts_with("(opt CHAR, len NUMBER) → VARCHAR2"), "{}", st.detail);
        assert_eq!(at("select dbms_random.st", Case::Lower)[0].insert, "string($0)");
        // Typed from the package's start: whole names.
        let h = at("select dbms_ran", Case::Upper);
        assert!(h.iter().any(|i| i.label == "DBMS_RANDOM.VALUE" && i.insert == "DBMS_RANDOM.VALUE"), "{h:?}");
        assert!(at("begin dbms_output.put", Case::Upper).iter().any(|i| i.label == "PUT_LINE"));
        assert!(at("select utl_raw.cast_to_v", Case::Upper).iter().any(|i| i.label == "CAST_TO_VARCHAR2"));
        // The user's: a package's, a schema's own and its packages.
        assert_eq!(at("select pkg.", Case::Upper).iter().map(|i| i.label.as_str()).collect::<Vec<_>>(), ["TOTAL"]);
        let h = at("select shop.", Case::Upper);
        assert!(h.iter().any(|i| i.label == "F_NOW") && h.iter().any(|i| i.label == "PKG" && i.kind == Kind::Schema), "{h:?}");
        assert!(at("select f_n", Case::Upper).iter().any(|i| i.label == "F_NOW"));
        // Its parameters by name in the call.
        let h = at("select dbms_random.value(", Case::Upper);
        assert!(h.iter().any(|i| i.label == "LOW") , "{h:?}");
    }

    #[test]
    fn many_routines_stay_quick() {
        // A big database's: tens of thousands of routines in packages.
        let routines: Vec<Routine> = (0..40_000).map(|i| Routine { schema: "S".into(), package: format!("PKG_{}", i / 20), name: format!("PROC_{i}"), args: vec![], ret: String::new() }).collect();
        let rels: Vec<Relation> = (0..20_000).map(|i| Relation { schema: "S".into(), name: format!("T_{i}"), cols: vec![("ID".into(), "NUMBER".into())], qualify: false, written: false }).collect();
        let t = std::time::Instant::now();
        for src in ["select a", "select p", "select pkg_1", "select x from t where proc_12"] {
            hints(src, src.len(), Dialect::Oracle, &rels, &[], &routines, NO_DB, Case::Upper, false, false);
        }
        // (Grouping them by name once took seconds here.)
        assert!(t.elapsed() < std::time::Duration::from_secs(2), "{:?}", t.elapsed());
        let h = hints("select pkg_12.", 14, Dialect::Oracle, &rels, &[], &routines, NO_DB, Case::Upper, false, false).unwrap();
        assert_eq!(h.items.len(), 20);
    }
}

#[cfg(test)]
mod value_and_key_tests {
    use super::*;
    use crate::db::Constraint;

    fn rels() -> Vec<Relation> {
        vec![
            Relation { schema: "public".into(), name: "users".into(), cols: vec![("id".into(), "int".into()), ("name".into(), "text".into())], qualify: false, written: false },
            Relation { schema: "public".into(), name: "orders".into(), cols: vec![("id".into(), "int".into()), ("buyer".into(), "int".into()), ("status".into(), "varchar".into()), ("made".into(), "date".into())], qualify: false, written: false },
        ]
    }

    fn values() -> Values {
        let mut v = Values::new();
        v.insert(values_key("public", "orders", "status"), vec![("paid".into(), 90), ("new".into(), 7), ("o'neil".into(), 1)]);
        v.insert(values_key("public", "orders", "buyer"), vec![("42".into(), 3)]);
        v
    }

    fn labels(src: &str, forced: bool, v: &Values) -> Option<(Vec<String>, Vec<String>, Range<usize>)> {
        let db = Db { values: v, ..NO_DB };
        let at = src.find('|').unwrap();
        let src = src.replace('|', "");
        let h = hints(&src, at, Dialect::Postgres, &rels(), &[], &[], db, Case::Upper, forced, false)?;
        Some((h.items.iter().map(|i| i.label.clone()).collect(), h.items.iter().map(|i| i.insert.clone()).collect(), h.range))
    }

    #[test]
    fn a_columns_values_in_its_string() {
        let v = values();
        // Typed in the quotes (the closing one there or not).
        let (l, ins, r) = labels("select * from orders o where o.status = 'p|'", false, &v).unwrap();
        assert_eq!((l, ins), (vec!["paid".to_string()], vec!["paid".to_string()]));
        assert_eq!(r, 41..42);
        let (l, _, _) = labels("select * from orders where status = '|", false, &v).unwrap();
        assert_eq!(l, ["paid", "new", "o'neil"]);
        // Its quote doubled; an IN list; a NOT IN list.
        let (_, ins, _) = labels("select * from orders where status <> 'o|'", false, &v).unwrap();
        assert_eq!(ins, ["o''neil"]);
        let (l, _, _) = labels("select * from orders o where o.status in ('paid', 'n|')", false, &v).unwrap();
        assert_eq!(l, ["new", "o'neil"]);
        assert!(labels("select * from orders where status not in ('|", false, &v).is_some());
        // Ctrl+Space right after `=`: quoted, or bare for a number.
        let (_, ins, _) = labels("select * from orders where status = |", true, &v).unwrap();
        assert_eq!(ins[0], "'paid'");
        let (_, ins, _) = labels("select * from orders where buyer = |", true, &v).unwrap();
        assert_eq!(ins, ["42"]);
        // Not asked for yet: none (the editor asks); a date's: none; not a value's place.
        assert!(labels("select * from users where name = '|", false, &v).is_none());
        assert_eq!(value_target("select * from users where name = '", 34, Dialect::Postgres, &rels(), &[], false), Some(("public".into(), "users".into(), "name".into())));
        assert_eq!(value_target("select * from orders where made = '", 35, Dialect::Postgres, &rels(), &[], false), None);
        assert!(labels("select 'ab|' from orders", false, &v).is_none());
    }

    #[test]
    fn values_query_looks_at_first_rows() {
        assert_eq!(values_query("SHOP", "ORDERS", "STATUS", Dialect::Oracle), "SELECT * FROM (SELECT v, COUNT(*) n FROM (SELECT STATUS v FROM SHOP.ORDERS WHERE ROWNUM <= 20000) WHERE v IS NOT NULL GROUP BY v ORDER BY 2 DESC, 1) WHERE ROWNUM <= 50");
        assert!(values_query("public", "orders", "status", Dialect::Postgres).contains("LIMIT 20000"));
    }

    #[test]
    fn join_by_foreign_key_first() {
        let keys = vec![Constraint { schema: "public".into(), table: "orders".into(), name: "orders_buyer_fk".into(), cols: vec!["buyer".into()], ref_schema: "public".into(), ref_table: "users".into(), ref_cols: vec!["id".into()] }];
        let db = Db { keys: &keys, ..NO_DB };
        let src = "select * from users u join orders o on ";
        let h = hints(src, src.len(), Dialect::Postgres, &rels(), &[], &[], db, Case::Upper, true, false).unwrap();
        assert_eq!(h.items[0].insert, "o.buyer = u.id");
        assert!(h.items[0].detail.contains("orders_buyer_fk"));
        // The other way round, and the dimmed guess.
        let src = "select * from orders o join users u on ";
        let h = hints(src, src.len(), Dialect::Postgres, &rels(), &[], &[], db, Case::Upper, true, false).unwrap();
        assert_eq!(h.items[0].insert, "u.id = o.buyer");
        assert_eq!(ghost(src, src.len(), Dialect::Postgres, &rels(), &[], &[], &keys).as_deref(), Some("u.id = o.buyer"));
    }
}
