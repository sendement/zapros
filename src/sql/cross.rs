//! Tables of FROM a, b that nothing ties together: every row of one goes
//! with every row of the other. Told only when it's sure — a condition
//! that may tie them (a column of an unknown table) does; a source of one
//! row, a function over the others, CROSS JOIN are meant so.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::check::Known;
use super::complete::ident_text;
use super::lex::{Tk, Tok};

/// A source apart from those before it (token numbers).
#[derive(Clone, Debug, PartialEq)]
pub struct Loose {
    /// Its name with the alias.
    pub at: Range<usize>,
    /// The comma it's after.
    pub comma: usize,
    /// As it's called in the query; the first source's.
    pub name: String,
    pub first: String,
    /// The sources it could be tied to.
    pub others: Vec<Range<usize>>,
    /// Its query: the SELECT, the WHERE, where FROM ends.
    pub select: usize,
    pub wher: Option<usize>,
    pub from_end: usize,
}

struct Source {
    at: Range<usize>,
    /// Called so (lower-cased).
    name: String,
    /// One row, a function, LATERAL: no harm with no condition.
    free: bool,
    cols: Cols,
    /// The comma that starts its item of the list (0: the first).
    item: usize,
}

enum Cols {
    Unknown,
    Known(HashSet<String>),
}

struct Text<'a> {
    src: &'a str,
    toks: &'a [Tok],
    up: Vec<String>,
    /// Each bracket's closing one.
    close: Vec<Option<usize>>,
}

/// Names tied together.
#[derive(Default)]
struct Ties {
    ids: HashMap<String, usize>,
    up: Vec<usize>,
}

impl Ties {
    fn root(&mut self, name: &str) -> usize {
        let n = self.up.len();
        let mut k = *self.ids.entry(name.to_string()).or_insert(n);
        if k == n {
            self.up.push(n);
        }
        while self.up[k] != k {
            k = self.up[k];
        }
        k
    }

    fn tie(&mut self, names: &[String]) {
        for w in names.windows(2) {
            let (a, b) = (self.root(&w[0]), self.root(&w[1]));
            self.up[a] = b;
        }
    }
}

/// The sources apart, of every query in `toks` (no spaces or comments).
pub fn loose(src: &str, toks: &[Tok], known: Option<&Known>) -> Vec<Loose> {
    let up: Vec<String> = toks.iter().enumerate().map(|(k, t)| if matches!(t.kind, Tk::Keyword | Tk::Word) && (k == 0 || toks[k - 1].kind != Tk::Dot) { t.text(src).to_ascii_uppercase() } else { String::new() }).collect();
    let mut close = vec![None; toks.len()];
    let mut open = Vec::new();
    for (k, t) in toks.iter().enumerate() {
        match t.kind {
            Tk::Open => open.push(k),
            Tk::Close => {
                if let Some(o) = open.pop() {
                    close[o] = Some(k);
                }
            }
            _ => {}
        }
    }
    let t = Text { src, toks, up, close };
    let mut out = Vec::new();
    for k in 0..toks.len() {
        if matches!(t.up[k].as_str(), "SELECT" | "UPDATE") {
            t.query(k, known, &mut out);
        }
    }
    out
}

/// Ends a query's FROM and WHERE.
fn ends(w: &str) -> bool {
    matches!(w, "GROUP" | "ORDER" | "HAVING" | "LIMIT" | "OFFSET" | "FETCH" | "FOR" | "WINDOW" | "QUALIFY" | "SETTINGS" | "FORMAT" | "RETURNING" | "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "MODEL" | "LOOP" | "SELECT" | "INTO")
}

/// Words of a condition that aren't anyone's columns.
fn plain(w: &str) -> bool {
    matches!(
        w,
        "AND" | "OR" | "NOT" | "XOR" | "IN" | "IS" | "NULL" | "LIKE" | "ILIKE" | "RLIKE" | "REGEXP" | "GLOB" | "SIMILAR" | "TO" | "BETWEEN" | "SYMMETRIC" | "EXISTS" | "ANY" | "ALL" | "SOME" | "CASE" | "WHEN" | "THEN" | "ELSE" | "END" | "TRUE" | "FALSE" | "UNKNOWN" | "ESCAPE" | "DISTINCT" | "FROM" | "AS" | "INTERVAL" | "PRIOR" | "COLLATE" | "BY" | "WITH" | "NOCYCLE" | "ON"
            | "LEFT" | "RIGHT" | "FULL" | "INNER" | "OUTER" | "CROSS" | "NATURAL" | "GLOBAL" | "ASOF" | "SEMI" | "ANTI" | "SYSDATE" | "SYSTIMESTAMP" | "ROWNUM" | "LEVEL" | "CURRENT_DATE" | "CURRENT_TIMESTAMP" | "CURRENT_TIME" | "LOCALTIMESTAMP" | "LOCALTIME" | "CURRENT_USER" | "USER" | "AT" | "ZONE" | "DIV" | "MOD" | "BINARY"
    )
}

impl Text<'_> {
    fn is(&self, k: usize, kind: Tk) -> bool {
        self.toks.get(k).is_some_and(|t| t.kind == kind)
    }

    fn w(&self, k: usize) -> &str {
        self.up.get(k).map_or("", String::as_str)
    }

    fn op(&self, k: usize, o: &str) -> bool {
        self.toks.get(k).is_some_and(|t| t.kind == Tk::Op && t.text(self.src) == o)
    }

    fn name(&self, k: usize) -> Option<String> {
        self.toks.get(k).and_then(|t| ident_text(self.src, t)).map(|s| s.to_lowercase())
    }

    /// The next token of the same depth after `k`.
    fn next(&self, k: usize) -> usize {
        if self.is(k, Tk::Open) { self.close[k].unwrap_or(self.toks.len()) + 1 } else { k + 1 }
    }

    /// From `k` on at its depth, the first that `stop`s (or the end of it).
    fn until(&self, mut k: usize, stop: impl Fn(usize) -> bool) -> usize {
        while k < self.toks.len() && !matches!(self.toks[k].kind, Tk::Close | Tk::Semi | Tk::Slash) && !stop(k) {
            k = self.next(k);
        }
        k.min(self.toks.len())
    }

    fn query(&self, select: usize, known: Option<&Known>, out: &mut Vec<Loose>) {
        let from = self.until(select + 1, |k| (self.w(k) == "FROM" && self.w(k - 1) != "DISTINCT") || matches!(self.w(k), "SELECT" | "UNION" | "WHERE"));
        if self.w(from) != "FROM" {
            return;
        }
        let clause = |k: usize| ends(self.w(k)) || matches!(self.w(k), "WHERE" | "PREWHERE") || self.w(k) == "START" && self.w(k + 1) == "WITH" || self.w(k) == "CONNECT" && self.w(k + 1) == "BY";
        let from_end = self.until(from + 1, clause);
        // Nothing to look at with no comma in it.
        if self.until(from + 1, |k| k >= from_end || self.is(k, Tk::Comma)) >= from_end {
            return;
        }
        let mut sources: Vec<Source> = Vec::new();
        let mut conds: Vec<Range<usize>> = Vec::new();
        let (mut k, mut item) = (from, 0);
        while k < from_end {
            if self.is(k, Tk::Comma) {
                item = k;
            }
            if k == from || self.is(k, Tk::Comma) || matches!(self.w(k), "JOIN" | "APPLY") {
                // (What's written some way not known here: nothing's said.)
                let Some((s, next)) = self.source(k + 1, item, select, known, &sources) else { return };
                sources.push(s);
                k = next;
            } else if self.w(k) == "ARRAY" && self.w(k + 1) == "JOIN" {
                // (ClickHouse: arrays, not tables, to the next join.)
                k = self.until(k + 2, |j| j >= from_end || matches!(self.w(j), "JOIN" | "APPLY"));
            } else if self.w(k) == "ON" {
                let e = self.until(k + 1, |j| j >= from_end || self.is(j, Tk::Comma) || matches!(self.w(j), "JOIN" | "APPLY"));
                conds.push(k + 1..e.min(from_end));
                k = e;
            } else {
                k = self.next(k);
            }
        }
        let end = self.until(from_end, |k| ends(self.w(k)));
        if end > from_end {
            conds.push(from_end..end);
        }
        if sources.iter().filter(|s| !s.free).count() < 2 {
            return;
        }
        let mut ties = Ties::default();
        // Joined to each other within an item.
        for w in sources.windows(2).filter(|w| w[0].item == w[1].item) {
            ties.tie(&[w[0].name.clone(), w[1].name.clone()]);
        }
        // A function or a subquery over the others.
        for s in sources.iter().filter(|s| s.free) {
            let mut names = self.mentions(&s.at, &sources).0;
            names.push(s.name.clone());
            ties.tie(&names);
        }
        for c in conds {
            for p in self.parts(c) {
                let (names, unsure) = self.mentions(&p, &sources);
                if unsure > 0 && names.len() + unsure > 1 {
                    return;
                }
                ties.tie(&names);
            }
        }
        let solid: Vec<&Source> = sources.iter().filter(|s| !s.free).collect();
        let mut seen = vec![ties.root(&solid[0].name)];
        for (i, s) in solid.iter().enumerate().skip(1) {
            let r = ties.root(&s.name);
            if seen.contains(&r) {
                continue;
            }
            seen.push(r);
            let called = |s: &Source| self.toks[s.at.end - 1].text(self.src).to_string();
            let others = solid.iter().enumerate().filter(|(j, _)| *j != i).filter(|(_, o)| ties.root(&o.name) != r).map(|(_, o)| o.at.clone()).collect();
            out.push(Loose { at: s.at.clone(), comma: s.item, name: called(s), first: called(solid[0]), others, select, wher: (self.w(from_end) == "WHERE").then_some(from_end), from_end });
        }
    }

    /// The source written at `k`, and the token after it.
    fn source(&self, mut k: usize, item: usize, select: usize, known: Option<&Known>, before: &[Source]) -> Option<(Source, usize)> {
        let start = k;
        let mut free = false;
        while matches!(self.w(k), "ONLY" | "LATERAL") {
            free |= self.w(k) == "LATERAL";
            k += 1;
        }
        let mut cols = Cols::Unknown;
        let mut name = String::new();
        if self.is(k, Tk::Open) {
            if !matches!(self.w(k + 1), "SELECT" | "WITH" | "VALUES") {
                return None;
            }
            free |= self.one_row(k);
            k = self.close[k]? + 1;
        } else {
            let mut parts = vec![self.name(k)?];
            k += 1;
            while self.is(k, Tk::Dot) {
                parts.push(self.name(k + 1)?);
                k += 2;
            }
            name = parts.last().unwrap().clone();
            if self.is(k, Tk::Open) {
                free = true;
                k = self.close[k]? + 1;
            } else {
                // (Oracle: a nested table of one before, t.items.)
                free |= name == "dual" || parts.len() > 1 && before.iter().any(|s| s.name == parts[0]);
                let cte = (parts.len() == 1).then(|| self.cte(&name, select)).flatten();
                if let Some(o) = cte {
                    free |= self.one_row(o);
                } else if let Some(Some(Some(c))) = known.map(|n| n.find(parts.len().checked_sub(2).map(|i| parts[i].as_str()), &name)) {
                    cols = Cols::Known(c.clone());
                }
                if matches!(self.w(k), "PARTITION" | "SUBPARTITION") {
                    while !self.is(k, Tk::Open) {
                        k += 1;
                        if k >= self.toks.len() {
                            return None;
                        }
                    }
                    k = self.close[k]? + 1;
                }
            }
        }
        let mut end = k;
        if self.w(k) == "AS" {
            k += 1;
        }
        if self.toks.get(k).is_some_and(|t| matches!(t.kind, Tk::Word | Tk::Quoted)) && !matches!(self.w(k), "FINAL" | "SAMPLE" | "TABLESAMPLE" | "WITH") {
            name = self.name(k)?;
            end = k + 1;
        }
        if name.is_empty() {
            // (A subquery with no alias: no condition can name it.)
            name = format!("({start}");
        }
        Some((Source { at: start..end, name, free, cols, item }, end))
    }

    /// The bracket of the CTE `name` (the nearest before `k`).
    fn cte(&self, name: &str, k: usize) -> Option<usize> {
        (1..self.toks.len()).rev().filter(|&j| j < k || self.close[j].is_some()).find(|&j| {
            if !self.is(j, Tk::Open) || !matches!(self.w(j + 1), "SELECT" | "WITH" | "VALUES" | "INSERT" | "UPDATE" | "DELETE") {
                return false;
            }
            let mut a = j - 1;
            while a > 0 && matches!(self.w(a), "MATERIALIZED" | "NOT") {
                a -= 1;
            }
            if self.w(a) != "AS" || a == 0 {
                return false;
            }
            a -= 1;
            // name (a, b) AS (…)
            if self.is(a, Tk::Close) {
                a = match (1..a).rev().find(|&o| self.close[o] == Some(a)) {
                    Some(o) => o - 1,
                    None => return false,
                };
            }
            self.name(a).as_deref() == Some(name)
        })
    }

    /// The subquery in the bracket gives one row: no FROM, aggregates with
    /// no GROUP BY, LIMIT 1. (VALUES: a handful, put there on purpose.)
    fn one_row(&self, open: usize) -> bool {
        if self.w(open + 1) == "VALUES" {
            return true;
        }
        let sel = self.until(open + 1, |k| self.w(k) == "SELECT");
        let at = |ws: &[&str]| {
            let k = self.until(sel + 1, |k| ws.contains(&self.w(k)));
            ws.contains(&self.w(k)).then_some(k)
        };
        if at(&["UNION", "INTERSECT", "EXCEPT", "MINUS"]).is_some() {
            return false;
        }
        let Some(from) = at(&["FROM"]) else { return true };
        let one = |k: usize| self.toks.get(k).is_some_and(|t| t.text(self.src) == "1");
        if self.w(from + 1) == "DUAL" && at(&["CONNECT"]).is_none() || at(&["LIMIT"]).is_some_and(|k| one(k + 1) && !self.is(k + 2, Tk::Comma)) || at(&["FETCH"]).is_some_and(|k| one(k + 2) || self.w(k + 2) == "ROW") {
            return true;
        }
        let w = self.until(from, |k| self.w(k) == "ROWNUM");
        if self.w(w) == "ROWNUM" && (self.op(w + 1, "=") || self.op(w + 1, "<=")) && one(w + 2) {
            return true;
        }
        if at(&["GROUP"]).is_some() {
            return false;
        }
        // Each column an aggregate, not a window's.
        let mut k = sel + 1;
        while k < from {
            let e = self.until(k, |j| j >= from || self.is(j, Tk::Comma)).min(from);
            let agg = (k..e).any(|j| super::quick::AGGS.contains(&self.w(j)) && self.is(j + 1, Tk::Open) && self.close[j + 1].is_some_and(|c| self.w(c + 1) != "OVER"));
            if !agg {
                return false;
            }
            k = e + 1;
        }
        true
    }

    /// A condition's parts, by its ANDs (BETWEEN's is its own).
    fn parts(&self, r: Range<usize>) -> Vec<Range<usize>> {
        let mut v = Vec::new();
        let (mut a, mut k, mut between, mut or) = (r.start, r.start, false, false);
        while k < r.end {
            match self.w(k) {
                "BETWEEN" => between = true,
                "AND" if between => between = false,
                "AND" | "WHERE" | "PREWHERE" | "START" | "CONNECT" => {
                    v.push(a..k);
                    a = k + 1;
                }
                "OR" => or = true,
                _ => {}
            }
            k = self.next(k);
        }
        v.push(a..r.end);
        // (a AND b OR c: taken whole, whatever it ties.)
        if or {
            return vec![r];
        }
        v.into_iter()
            .filter(|p| !p.is_empty())
            .flat_map(|p| {
                // (… AND …) alone in brackets.
                if self.is(p.start, Tk::Open) && self.close[p.start] == Some(p.end - 1) && self.w(p.start + 1) != "SELECT" && p.len() > 2 { self.parts(p.start + 1..p.end - 1) } else { vec![p] }
            })
            .collect()
    }

    /// What a piece of a condition names: tables by their names there (and
    /// what's compared for equality with a parameter or a variable: by it),
    /// and how many columns may be anyone's.
    fn mentions(&self, r: &Range<usize>, sources: &[Source]) -> (Vec<String>, usize) {
        let mut names: Vec<String> = Vec::new();
        let mut add = |n: String| {
            if !names.contains(&n) {
                names.push(n);
            }
        };
        let mut unsure = 0;
        // Inside a subquery the bare names are its own.
        let mut inner = 0;
        let mut k = r.start;
        while k < r.end {
            let t = &self.toks[k];
            if k >= inner && t.kind == Tk::Open && matches!(self.w(k + 1), "SELECT" | "WITH") {
                inner = self.close[k].unwrap_or(r.end);
            }
            if t.kind == Tk::Param {
                if (k > 0 && self.op(k - 1, "=") || self.op(k + 1, "=")) && t.text(self.src) != "?" {
                    add(t.text(self.src).to_lowercase());
                }
                k += 1;
                // (:new.id)
                while self.is(k, Tk::Dot) {
                    k += 2;
                }
                continue;
            }
            let Some(n) = self.name(k) else {
                k += 1;
                continue;
            };
            // A type after :: or CAST(… AS.
            let kind = k > 0 && (self.op(k - 1, "::") || self.w(k - 1) == "AS");
            let mut chain = vec![n];
            let first = k;
            k += 1;
            while self.is(k, Tk::Dot) && k + 1 < r.end {
                chain.extend(self.name(k + 1));
                k += 2;
            }
            if self.is(k, Tk::Open) && !self.op(k + 1, "+") || kind {
                continue;
            }
            if chain.len() > 1 {
                chain.pop();
                chain.into_iter().for_each(&mut add);
                continue;
            }
            if first < inner || k > first + 1 || plain(self.w(first)) || self.is(k, Tk::Str) {
                continue;
            }
            let n = chain.pop().unwrap();
            let own: Vec<&Source> = sources.iter().filter(|s| matches!(&s.cols, Cols::Known(c) if c.contains(&n))).collect();
            match own.as_slice() {
                [one] => add(one.name.clone()),
                [] if sources.iter().all(|s| matches!(s.cols, Cols::Known(_))) => {
                    // A variable, a column of the query around.
                    if first > 0 && self.op(first - 1, "=") || self.op(k, "=") {
                        add(n);
                    }
                }
                _ => unsure += 1,
            }
        }
        (names, unsure)
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Dialect, lex};
    use super::*;
    use crate::db::Relation;

    fn rel(name: &str, cols: &[&str]) -> Relation {
        Relation { name: name.into(), cols: cols.iter().map(|c| (c.to_string(), "int".to_string())).collect(), ..Default::default() }
    }

    fn at(src: &str, known: bool) -> Vec<String> {
        let k = Known::new(&[rel("a", &["id", "x"]), rel("b", &["id", "a_id", "y"]), rel("c", &["id", "b_id", "z"])]);
        let toks: Vec<Tok> = lex::lex(src, Dialect::Oracle).into_iter().filter(|t| !t.trivia()).collect();
        loose(src, &toks, known.then_some(&k)).into_iter().map(|l| src[toks[l.at.start].start..toks[l.at.end - 1].end].to_string()).collect()
    }

    #[test]
    fn apart() {
        for (q, want) in [
            ("select * from a, b", vec!["b"]),
            ("select * from a t, s.b as u where t.x = 1 and u.y = 2 order by 1", vec!["s.b as u"]),
            ("select * from a, b, c where a.id = b.a_id", vec!["c"]),
            ("select * from a, b, c", vec!["b", "c"]),
            ("select * from a, b join c on c.b_id = b.id where a.x > 1", vec!["b"]),
            ("select * from a, b where (a.x = 1 and b.y = 2)", vec!["b"]),
            ("select * from a, b where a.id in (select id from c) and b.y between 1 and 2", vec!["b"]),
            ("select * from a where exists (select 1 from b, c where b.a_id = a.id)", vec!["c"]),
            ("select * from a, b where a.x >= :d and b.y >= :d", vec!["b"]),
            ("select * from a, (select id from b group by id) q where a.x = 1", vec!["(select id from b group by id) q"]),
            ("with q as (select id from b) select * from a, q", vec!["q"]),
            ("begin for r in (select * from a, b) loop null; end loop; select 1 into v from b, c; end;", vec!["b", "c"]),
            ("select 1 from a, b union all select 2 from a, b where a.id = b.a_id", vec!["b"]),
            ("update c set z = 1 from a, b where c.id = a.id", vec!["b"]),
            ("select * from a, b where a.x is not distinct from 1", vec!["b"]),
        ] {
            assert_eq!(at(q, false), want, "{q}");
            assert_eq!(at(q, true), want, "{q} (known)");
        }
        // Bare columns: only the tables known tell whose they are.
        for q in ["select * from a, b where x = 1 and y = 2", "select * from a, b where x = y and a.id = 1 and x > z2"] {
            let sure = q.contains("y = 2");
            assert_eq!(at(q, true).len(), usize::from(sure), "{q}");
        }
        assert_eq!(at("select * from a, b where x = v and y = w", true), ["b"]);
    }

    #[test]
    fn tied_or_meant() {
        for q in [
            "select * from a, b where a.id = b.a_id(+)",
            "select * from a, b, c where a.id = b.a_id and c.b_id = b.id",
            "select * from a, b where a.id = b.a_id or a.x = 1",
            "select * from a, b where a_id = a.id",
            "select * from a, b where x = y",
            "select * from a cross join b",
            "select * from a, dual",
            "select * from a, (select max(id) m, count(*) from b) q",
            "select * from a, (select 1 one from dual) q",
            "select * from a, (select id from b where rownum = 1) q",
            "with p as (select date '2020-01-01' d from dual) select * from a, p where a.x > p.d",
            "select * from a, table(a.items) t",
            "select * from a, a.items t",
            "select * from a, lateral (select * from b where b.a_id = a.id) t",
            "select * from a, b where a.id = :id and b.a_id = :id",
            "select * from a z where exists (select 1 from b, c where b.id = z.id and c.id = z.id)",
            "select * from a, b where b.y between a.x and a.id",
            "select * from a, b where exists (select 1 from c where c.id = a.id and c.b_id = b.id)",
            "select * from a, b where (a.id, a.x) = ((b.a_id, 1))",
            "select * from a, (b join c on c.b_id = b.id)",
            "select extract(year from x), id from a",
            "select a, b from c",
            "select * from a, b where pkg.same(a.id, b.id) = 1",
        ] {
            assert!(at(q, false).is_empty(), "{q}: {:?}", at(q, false));
            assert!(at(q, true).is_empty(), "{q}: {:?} (known)", at(q, true));
        }
        assert!(at("select * from a, b where a.id = v and b.a_id = v", true).is_empty());
        // Bare names of tables not known may be anyone's.
        assert!(at("select * from q, w where x = y and z = 1", false).is_empty());
    }

    /// Cut short anywhere, it's just read.
    #[test]
    fn cut_short() {
        let q = "with q (a) as (select 1 from x) select * from a partition (p) z, only b as \"ё\", (select max(1) from t limit 1) c, f(1) join d on (a.b = :c.d) and x::int = 1 where (a.b.c(+) = 1 and z between 1 and 2) or b connect by prior a = b; update t set a = 1 from b, c";
        for p in (0..=q.len()).filter(|&p| q.is_char_boundary(p)) {
            at(&q[..p], true);
            at(&q[p..], true);
        }
    }
}
