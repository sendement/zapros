//! What the name under the pointer is: a table (a view, a CTE) or a
//! column of one, for the card shown beside it.

use std::ops::Range;

use super::Dialect;
use super::complete::{Ref, find, ident_text, seen};
use super::lex::{self, Tk, Tok};
use crate::db::Relation;

#[derive(Clone, Debug)]
pub enum Name {
    /// `made`: by the statement itself (a CTE, a subquery).
    Table { rel: Relation, made: bool },
    Column { rel: Relation, col: String, ty: String, made: bool },
    /// A procedure's own: a variable, a parameter, a cursor…
    Var(Box<super::vars::Var>),
}

/// The name at `at` of the text and what it is.
pub fn at(src: &str, at: usize, d: Dialect, rels: &[Relation], lent: &[Relation], blank_lines: bool) -> Option<(Range<usize>, Name)> {
    let stmt = super::statement_at(src, at, d, blank_lines)?;
    let text = &src[stmt.clone()];
    let toks: Vec<Tok> = lex::lex(text, d).into_iter().filter(|t| !t.trivia()).collect();
    let pos = at.checked_sub(stmt.start)?;
    let k = toks.iter().position(|t| t.start <= pos && pos < t.end)?;
    let name = ident_text(text, &toks[k])?;
    let eq = |a: &str, b: &str| a.to_lowercase() == b.to_lowercase();
    let is = |i: Option<usize>, kind: Tk| i.and_then(|i| toks.get(i)).is_some_and(|t| t.kind == kind);
    let before = k.checked_sub(1);
    let word_before = before.map(|i| toks[i].text(text).to_uppercase()).unwrap_or_default();
    let s = seen(text, toks[k].start, d, &[lent, rels]);
    let own: Vec<Relation> = s.made.iter().map(|(r, _)| r.clone()).collect();
    let look = |r: &Ref| -> Option<(Relation, bool)> {
        let made = if r.schema.is_none() { find(&own, r).or_else(|| find(lent, r)) } else { None };
        made.map(|m| (m.clone(), true)).or_else(|| find(rels, r).map(|m| (m.clone(), false)))
    };
    let column = |(rel, made): (Relation, bool)| {
        let (col, ty) = rel.cols.iter().find(|(c, _)| eq(super::unquote_any(c), &name)).cloned()?;
        Some(Name::Column { col: super::unquote_any(&col).to_string(), ty, rel, made })
    };
    let table = |(rel, made): (Relation, bool)| Name::Table { rel, made };
    let bare = |t: &str| Ref { alias: t.to_string(), schema: None, table: t.to_string() };
    // A subquery's alias isn't among the tables named.
    let called = |q: &str| s.refs.iter().find(|r| eq(&r.alias, q)).and_then(look).or_else(|| s.refs.iter().find(|r| eq(&r.table, q)).and_then(look)).or_else(|| find(&own, &bare(q)).map(|m| (m.clone(), true)));
    let found = if is(before, Tk::Dot) {
        let q = ident_text(text, toks.get(k.checked_sub(2)?)?)?;
        let named = s.refs.iter().find(|r| r.schema.as_deref().is_some_and(|x| eq(x, &q)) && eq(&r.table, &name));
        match (named, called(&q)) {
            (Some(r), _) => look(r).map(table),
            (None, Some(t)) => column(t),
            (None, None) => find(rels, &Ref { alias: name.clone(), schema: Some(q), table: name.clone() }).map(|r| Name::Table { rel: r.clone(), made: false }),
        }
    } else if is(Some(k + 1), Tk::Dot) {
        called(&name).map(table)
    } else {
        let place = matches!(word_before.as_str(), "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" | "VIEW" | "USING" | "ONLY");
        // (A name given here — "total AS sum", "total sum" — is no column;
        // a call isn't either.)
        let given = word_before == "AS" || before.is_some_and(|i| matches!(toks[i].kind, Tk::Word | Tk::Quoted | Tk::Close | Tk::Number | Tk::Str));
        // INSERT INTO t (…): that table's.
        let into = || -> Option<Ref> {
            let mut depth = 0;
            let o = (0..k).rev().find(|&i| match toks[i].kind {
                Tk::Close => {
                    depth += 1;
                    false
                }
                Tk::Open => {
                    depth -= 1;
                    depth < 0
                }
                _ => false,
            })?;
            let table = ident_text(text, toks.get(o.checked_sub(1)?)?)?;
            let dotted = o >= 4 && toks[o - 2].kind == Tk::Dot;
            let schema = if dotted { ident_text(text, &toks[o - 3]) } else { None };
            let w = toks.get(o.checked_sub(if dotted { 4 } else { 2 })?)?;
            w.text(text).eq_ignore_ascii_case("INTO").then(|| Ref { alias: table.clone(), schema, table })
        };
        let col = if place || given || is(Some(k + 1), Tk::Open) { None } else { into().iter().chain(&s.refs).filter_map(look).find_map(column) };
        let call = is(Some(k + 1), Tk::Open) && !place;
        col.or_else(|| if call { None } else { called(&name).map(table) }).or_else(|| if place { look(&bare(&name)).map(table) } else { None })
    };
    Some((toks[k].start + stmt.start..toks[k].end + stmt.start, found?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rels() -> Vec<Relation> {
        let r = |n: &str, cols: &[(&str, &str)]| Relation { schema: "public".into(), name: n.into(), cols: cols.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(), ..Default::default() };
        vec![r("orders", &[("id", "int"), ("status", "text"), ("customer_id", "int")]), r("customers", &[("id", "bigint"), ("name", "text")])]
    }

    /// The name at the `|`, told shortly.
    fn say(src: &str) -> String {
        let p = src.find('|').unwrap();
        let s = src.replacen('|', "", 1);
        match at(&s, p, Dialect::Postgres, &rels(), &[], true) {
            None => "-".into(),
            Some((_, Name::Table { rel, made })) => format!("{}{}", if made { "made " } else { "" }, rel.name),
            Some((_, Name::Column { rel, col, ty, made })) => format!("{}{}.{col} {ty}", if made { "made " } else { "" }, rel.name),
            Some((_, Name::Var(v))) => format!("var {}", v.name),
        }
    }

    #[test]
    fn names_told() {
        assert_eq!(say("select o.st|atus from orders o"), "orders.status text");
        assert_eq!(say("select sta|tus from orders o"), "orders.status text");
        assert_eq!(say("select |o.status from orders o"), "orders");
        assert_eq!(say("select 1 from ord|ers o"), "orders");
        assert_eq!(say("select 1 from orders |o"), "orders");
        assert_eq!(say("select 1 from public.ord|ers"), "orders");
        assert_eq!(say("select c.i|d from orders o join customers c on c.id = o.customer_id"), "customers.id bigint");
        assert_eq!(say("truncate table cust|omers"), "customers");
        assert_eq!(say("insert into orders (id, sta|tus) values (1, 'x')"), "orders.status text");
        assert_eq!(say("select 1; update orders set sta|tus = 'x'"), "orders.status text");
    }

    #[test]
    fn made_here_and_not_names() {
        assert_eq!(say("with t as (select id, status from orders) select t.stat|us from t"), "made t.status text");
        assert_eq!(say("with t as (select id from orders) select * from |t"), "made t");
        // A given name, a call, a word, a string, nothing known.
        assert_eq!(say("select customer_id as i|d from orders"), "-");
        assert_eq!(say("select customer_id i|d from orders"), "-");
        assert_eq!(say("select co|unt(*) from orders"), "-");
        assert_eq!(say("sel|ect 1 from orders"), "-");
        assert_eq!(say("select 'sta|tus' from orders"), "-");
        assert_eq!(say("select x.no|ne from nowhere x"), "-");
        assert_eq!(say("select 1 from no|where"), "-");
    }
}
