//! The same name elsewhere: where the name at the caret is used, for the
//! marks under it and for renaming it (F2).
//!
//! A name defined in its statement — a table's or a column's alias, a
//! CTE, a PL/SQL variable, parameter, cursor or loop's record — is looked
//! for in that statement only (in a package: between its definition and
//! the next one of the same name), and where it's defined is told apart.
//! Any other name is looked for all over the text. Strings and comments
//! are left alone either way, and `o.id` is another name than a bare `id`.

use std::ops::Range;

use super::Dialect;
use super::aliases::{self, Alias};
use super::lex::{self, Tk, Tok};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Same {
    /// The name (lower case, quotes off).
    pub name: String,
    /// Its places (bytes), in order.
    pub at: Vec<Range<usize>>,
    /// The places that define it.
    pub defs: Vec<Range<usize>>,
    /// Looked for in its statement only (it's defined there).
    pub scoped: bool,
}

fn key(src: &str, t: &Tok) -> String {
    super::unquote_any(t.text(src)).to_lowercase()
}

/// Words a declaration's name is followed by (PL/SQL, PL/pgSQL).
const DECL_NEXT: &[&str] = &[
    "IN", "OUT", "INOUT", "CONSTANT", "EXCEPTION", "NUMBER", "INTEGER", "INT", "PLS_INTEGER", "BINARY_INTEGER", "SIMPLE_INTEGER", "NATURAL", "POSITIVE", "VARCHAR2", "VARCHAR", "NVARCHAR2", "CHAR", "NCHAR", "DATE",
    "TIMESTAMP", "BOOLEAN", "BOOL", "CLOB", "NCLOB", "BLOB", "RAW", "LONG", "SYS_REFCURSOR", "TEXT", "BIGINT", "SMALLINT", "NUMERIC", "DECIMAL", "REAL", "FLOAT", "DOUBLE", "RECORD", "JSON", "JSONB", "UUID", "INTERVAL",
    "XMLTYPE", "ROWID", "REFCURSOR",
];

/// Where the name at `at` is used; None: no name there.
pub fn same_name(src: &str, d: Dialect, at: usize, blank_lines: bool) -> Option<Same> {
    if src.len() > 4_000_000 || at > src.len() {
        return None;
    }
    let toks = lex::lex(src, d);
    // (Indexes into toks of the code, spaces and comments aside.)
    let code: Vec<usize> = (0..toks.len()).filter(|&i| !toks[i].trivia()).collect();
    let is_name = |t: &Tok| matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword);
    // The name the caret's in or just after.
    let c = code.iter().position(|&i| toks[i].start <= at && at < toks[i].end && is_name(&toks[i])).or_else(|| code.iter().position(|&i| toks[i].end == at && is_name(&toks[i])))?;
    let tok = toks[code[c]];
    let dotted_at = |c: usize| -> bool { c > 0 && toks[code[c - 1]].kind == Tk::Dot };
    let next_is_dot = |c: usize| code.get(c + 1).is_some_and(|&i| toks[i].kind == Tk::Dot);
    // A keyword stands for a name only next to a dot.
    if tok.kind == Tk::Keyword && !dotted_at(c) && !next_is_dot(c) {
        return None;
    }
    let name = key(src, &tok);
    if name.is_empty() || name.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    let qual_of = |c: usize| -> Option<String> { (c >= 2 && dotted_at(c)).then(|| key(src, &toks[code[c - 2]])) };
    let dotted = dotted_at(c);
    let qual = qual_of(c);
    let same_at = |j: usize| -> bool {
        let t = &toks[code[j]];
        (matches!(t.kind, Tk::Word | Tk::Quoted) || (t.kind == Tk::Keyword && (dotted_at(j) || next_is_dot(j)))) && key(src, t) == name
    };
    let stmt = super::statement_at(src, at, d, blank_lines).unwrap_or(0..src.len());
    // A column a CTE or a subquery gives out: where it's read past it too.
    if let Some((name, at, defs)) = super::through::column_places(src, d, stmt.clone(), at) {
        return Some(Same { name, at, defs, scoped: true });
    }
    let in_stmt: Vec<usize> = (0..code.len()).filter(|&j| toks[code[j]].start >= stmt.start && toks[code[j]].end <= stmt.end).collect();
    // The statement's places, as dotted as the caret's.
    let places: Vec<usize> = in_stmt.iter().copied().filter(|&j| same_at(j) && dotted_at(j) == dotted && (!dotted || qual_of(j) == qual)).collect();
    // Definitions (of a bare name only).
    let mut defs: Vec<(usize, bool)> = Vec::new();
    if !dotted {
        let al: std::collections::HashMap<usize, Alias> = aliases::find(src, &toks).into_iter().collect();
        let up = |j: usize| code.get(j).map(|&i| toks[i]).filter(|t| matches!(t.kind, Tk::Word | Tk::Keyword)).map(|t| t.text(src).to_ascii_uppercase());
        let kind = |j: usize| code.get(j).map(|&i| toks[i].kind);
        for &j in &places {
            let prev = j.checked_sub(1).and_then(&up);
            let next = up(j + 1);
            let next2_open = kind(j + 2) == Some(Tk::Open) || (up(j + 2).as_deref() == Some("MATERIALIZED") && kind(j + 3) == Some(Tk::Open)) || (up(j + 2).as_deref() == Some("NOT") && kind(j + 4) == Some(Tk::Open));
            // WITH name AS (…)
            let cte = next.as_deref() == Some("AS") && next2_open;
            // orders o, sum(x) AS total, (…) t
            // (A column's alias where it's used — ORDER BY cnt — defines nothing.)
            let alias = match al.get(&code[j]) {
                Some(Alias::Table) => !next_is_dot(j),
                Some(Alias::Column) => prev.as_deref() == Some("AS") || j.checked_sub(1).and_then(kind).is_some_and(|k| matches!(k, Tk::Word | Tk::Quoted | Tk::Close | Tk::Number | Tk::Str | Tk::Param)),
                _ => false,
            };
            // DECLARE x NUMBER; p_id IN NUMBER; x t.c%TYPE; CURSOR c IS; FOR r IN
            let after_decl = j == 0 || matches!(kind(j - 1), Some(Tk::Semi | Tk::Open | Tk::Comma)) || matches!(prev.as_deref(), Some("DECLARE" | "IS" | "AS" | "BEGIN"));
            let typed = next.as_deref().is_some_and(|n| DECL_NEXT.contains(&n)) || (kind(j + 1) == Some(Tk::Word) && code.get(j + 2).is_some_and(|&i| toks[i].text(src) == "%"))
                || (kind(j + 1) == Some(Tk::Word) && kind(j + 2) == Some(Tk::Dot) && code.get(j + 4).is_some_and(|&i| toks[i].text(src) == "%"));
            let decl = (after_decl && typed && prev.as_deref() != Some("SELECT")) || matches!(prev.as_deref(), Some("CURSOR" | "TYPE" | "SUBTYPE" | "FUNCTION" | "PROCEDURE")) || (prev.as_deref() == Some("FOR") && next.as_deref() == Some("IN"));
            if cte || alias || decl {
                defs.push((j, decl));
            }
        }
    }
    let range = |j: usize| toks[code[j]].start..toks[code[j]].end;
    if defs.is_empty() {
        // Not defined here: all over the text.
        let at: Vec<Range<usize>> = (0..code.len()).filter(|&j| same_at(j)).take(20_000).map(range).collect();
        return Some(Same { name, at, defs: Vec::new(), scoped: false });
    }
    // Defined more than once (a package's procedures, UNION's sides): the
    // part that's the caret's.
    let (mut lo, mut hi) = (stmt.start, stmt.end);
    if defs.len() > 1 {
        let set_op = |a: usize, b: usize| -> Option<usize> {
            in_stmt.iter().rev().map(|&j| toks[code[j]]).find(|t| t.start >= a && t.end <= b && t.kind == Tk::Keyword && matches!(t.text(src).to_ascii_uppercase().as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS")).map(|t| t.end)
        };
        // Bounds between one definition and the next.
        let mut bounds: Vec<usize> = Vec::new();
        for w in defs.windows(2) {
            let (a, b) = (toks[code[w[0].0]].end, toks[code[w[1].0]].start);
            match set_op(a, b) {
                Some(x) => bounds.push(x),
                None if w[1].1 => bounds.push(b),
                None => {}
            }
        }
        for b in bounds {
            if b <= tok.start {
                lo = lo.max(b);
            } else {
                hi = hi.min(b);
            }
        }
    }
    let inside = |j: &usize| toks[code[*j]].start >= lo && toks[code[*j]].end <= hi;
    let at: Vec<Range<usize>> = places.iter().filter(|j| inside(j)).map(|&j| range(j)).collect();
    let defs: Vec<Range<usize>> = defs.iter().map(|d| d.0).filter(|j| inside(j)).map(range).collect();
    let scoped = !defs.is_empty();
    if !scoped {
        let at: Vec<Range<usize>> = (0..code.len()).filter(|&j| same_at(j)).take(20_000).map(range).collect();
        return Some(Same { name, at, defs, scoped });
    }
    Some(Same { name, at, defs, scoped })
}

/// Where renaming the name at `at` changes it: its places when it's
/// defined in its statement, else its statement's places as dotted as it.
pub fn rename_places(src: &str, d: Dialect, at: usize, blank_lines: bool) -> Option<Same> {
    let s = same_name(src, d, at, blank_lines)?;
    if s.scoped {
        return Some(s);
    }
    // (Not defined here: in the statement only.)
    let stmt = super::statement_at(src, at, d, blank_lines).unwrap_or(0..src.len());
    let toks: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia()).collect();
    let k = toks.iter().position(|t| t.start <= at && at <= t.end && matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword))?;
    let dotted = |k: usize| k > 0 && toks[k - 1].kind == Tk::Dot;
    let qual = |k: usize| (k >= 2 && dotted(k)).then(|| key(src, &toks[k - 2]));
    let (dk, qk) = (dotted(k), qual(k));
    let at: Vec<Range<usize>> = toks
        .iter()
        .enumerate()
        .filter(|(j, t)| t.start >= stmt.start && t.end <= stmt.end && matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword) && key(src, t) == s.name && dotted(*j) == dk && qual(*j) == qk)
        .map(|(_, t)| t.start..t.end)
        .collect();
    Some(Same { at, ..s })
}

/// `text` with `places` given the name `new`.
pub fn renamed(text: &str, places: &[Range<usize>], new: &str) -> String {
    let mut out = text.to_string();
    let mut v: Vec<&Range<usize>> = places.iter().collect();
    v.sort_by_key(|r| std::cmp::Reverse(r.start));
    for r in v {
        if r.end <= out.len() {
            out.replace_range(r.clone(), new);
        }
    }
    out
}

/// A new name as it may stand unquoted.
pub fn plain_name(s: &str) -> bool {
    let mut c = s.chars();
    c.next().is_some_and(|f| f.is_alphabetic() || f == '_') && c.all(|x| x.is_alphanumeric() || x == '_' || x == '$' || x == '#')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(src: &str, word_at: &str, nth: usize) -> Same {
        let at = src.match_indices(word_at).nth(nth).unwrap().0;
        same_name(src, Dialect::Oracle, at, true).unwrap()
    }

    fn texts<'a>(src: &'a str, v: &[Range<usize>]) -> Vec<&'a str> {
        v.iter().map(|r| &src[r.clone()]).collect()
    }

    #[test]
    fn table_alias_in_its_statement() {
        let q = "select o.id, o.total from orders o where o.id = 1;\nselect o.x from other o";
        let s = places(q, "o.", 0);
        assert!(s.scoped);
        assert_eq!(s.at.len(), 4, "{s:?}");
        assert!(s.at.iter().all(|r| r.end < q.find(';').unwrap()));
        assert_eq!(texts(q, &s.defs), vec!["o"]);
        assert_eq!(s.defs[0].start, q.find("orders o").unwrap() + 7);
    }

    #[test]
    fn dotted_column_is_its_own() {
        let q = "select o.id, id from orders o where o.id = 1 -- id\n";
        let s = places(q, "id", 0);
        // A column's not defined here: all over the text, comments aside.
        assert!(!s.scoped);
        assert_eq!(s.at.len(), 3);
        let r = rename_places(q, Dialect::Oracle, q.find("id").unwrap(), true).unwrap();
        assert_eq!(texts(q, &r.at), vec!["id", "id"]);
        assert!(r.at.iter().all(|x| q[..x.start].ends_with("o.")));
    }

    #[test]
    fn cte_and_column_alias() {
        let q = "with last_orders as (select * from orders) select l.id, count(*) cnt from last_orders l group by l.id order by cnt";
        let s = places(q, "last_orders", 1);
        assert_eq!((s.at.len(), s.defs.len(), s.defs[0].start), (2, 1, 5));
        let s = places(q, "cnt", 1);
        assert_eq!(s.at.len(), 2);
        assert_eq!(texts(q, &s.defs), vec!["cnt"]);
    }

    #[test]
    fn union_sides_apart() {
        let q = "select t.a from x t union all select t.b from y t";
        let s = places(q, "t.b", 0);
        assert_eq!(s.at.iter().map(|r| r.start).collect::<Vec<_>>(), vec![q.find("t.b").unwrap(), q.len() - 1]);
    }

    #[test]
    fn plsql_variables_per_procedure() {
        let q = "create or replace package body p is\n  procedure a is\n    l_cnt number;\n  begin\n    l_cnt := 1;\n  end;\n  procedure b is\n    l_cnt pls_integer;\n  begin\n    l_cnt := l_cnt + 1;\n  end;\nend;\n/";
        let s = places(q, "l_cnt", 1);
        assert_eq!(s.at.len(), 2, "{s:?}");
        let s = places(q, "l_cnt", 3);
        assert_eq!(s.at.len(), 3, "{s:?}");
        assert_eq!(s.defs.len(), 1);
        // Strings aside; renamed.
        let q = "declare\n  v_x number := 1;\nbegin\n  dbms_output.put_line('v_x=' || v_x);\nend;";
        let s = places(q, "v_x", 0);
        assert_eq!(s.at.len(), 2);
        assert_eq!(renamed(q, &s.at, "v_total"), q.replace("  v_x", "  v_total").replace("|| v_x", "|| v_total"));
    }

    #[test]
    fn a_ctes_column_renamed_where_read() {
        let q = "WITH t AS ( SELECT 123 cnt FROM dual ) SELECT r.cnt FROM t r";
        let s = rename_places(q, Dialect::Oracle, q.find("r.cnt").unwrap() + 3, true).unwrap();
        assert_eq!(renamed(q, &s.at, "total"), "WITH t AS ( SELECT 123 total FROM dual ) SELECT r.total FROM t r");
        assert_eq!(texts(q, &s.defs), vec!["cnt"]);
        // Through a SELECT * in between.
        let q = "WITH tab AS (SELECT 123 cnt ) SELECT g.cnt FROM (SELECT * FROM tab t) g";
        let s = rename_places(q, Dialect::Oracle, q.find("g.cnt").unwrap() + 3, true).unwrap();
        assert_eq!(renamed(q, &s.at, "total"), "WITH tab AS (SELECT 123 total ) SELECT g.total FROM (SELECT * FROM tab t) g");
    }

    #[test]
    fn keywords_and_numbers_are_no_names() {
        assert_eq!(same_name("select 1 from dual", Dialect::Oracle, 1, true), None);
        assert_eq!(same_name("select 123 from dual", Dialect::Oracle, 8, true), None);
        assert!(plain_name("v_total") && !plain_name("1x") && !plain_name("a b"));
    }
}

#[cfg(test)]
mod quick {
    use super::*;

    /// A big script: a name's places found in a blink.
    #[test]
    fn big_script_name_places_quick() {
        let q: String = (0..8000).map(|k| format!("select o.id, o.total_{k} from orders o where o.x = {k};\n")).collect();
        let at = q.len() / 2;
        let at = q[at..].find("o.").unwrap() + at;
        let t = std::time::Instant::now();
        let s = same_name(&q, Dialect::Oracle, at, true).unwrap();
        let took = t.elapsed();
        eprintln!("{} bytes: {took:?}", q.len());
        assert_eq!(s.at.len(), 4);
        assert!(took.as_millis() < 1500, "{took:?}");
    }
}
