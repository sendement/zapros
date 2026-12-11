//! A column through the queries of a statement: one a CTE or a subquery
//! in FROM gives out (`WITH t AS (SELECT 123 cnt) … FROM t r`) and where
//! it's used past it — `r.cnt`, or a bare `cnt` where that source is the
//! query's only one. A query that hands it on unnamed (`u AS (SELECT r.cnt
//! FROM t r)`) gives out a `cnt` of its own: followed as well, since
//! renaming the first one renames that one too.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use super::Dialect;
use super::lex::{self, Tk, Tok};

/// A CTE or a subquery in FROM.
struct Source {
    /// Its body: the code indexes of its "(" and ")".
    open: usize,
    close: usize,
    /// Where it's read: (the name it's read as, the query that reads it).
    refs: Vec<(String, Option<usize>)>,
}

/// A column a source gives out: its name's token, and whether that's an
/// alias given to it there (or a column handed on as it's called).
struct Export {
    at: usize,
    alias: bool,
}

struct Model<'a> {
    src: &'a str,
    code: Vec<Tok>,
    /// The innermost query each token is in: the "(" its body starts with
    /// (None: the statement's own).
    query: Vec<Option<usize>>,
    /// Brackets' pairs.
    close_of: HashMap<usize, usize>,
    /// Brackets open before each token (a ")" at its "("'s).
    depth: Vec<i32>,
    sources: Vec<Source>,
    /// A query's "(" → the sources it gives out columns of… keyed by body.
    exports: HashMap<usize, HashMap<String, Export>>,
    /// A source's `*` / `t.*`: the sources it gives out all columns of.
    stars: HashMap<usize, Vec<usize>>,
}

fn key(src: &str, t: &Tok) -> String {
    super::unquote_any(t.text(src)).to_lowercase()
}

impl<'a> Model<'a> {
    fn build(src: &'a str, d: Dialect, stmt: Range<usize>) -> Self {
        let code: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia() && t.start >= stmt.start && t.end <= stmt.end).collect();
        let n = code.len();
        let up = |i: usize| code.get(i).filter(|t| matches!(t.kind, Tk::Word | Tk::Keyword)).map(|t| t.text(src).to_ascii_uppercase()).unwrap_or_default();
        let mut close_of = HashMap::new();
        let mut query = vec![None; n];
        let mut depth = vec![0i32; n];
        // (Open brackets: their index, and the query they're in or start.)
        let mut stack: Vec<(usize, Option<usize>)> = Vec::new();
        for i in 0..n {
            let cur = stack.last().map_or(None, |s| s.1);
            query[i] = cur;
            depth[i] = stack.len() as i32 - (code[i].kind == Tk::Close) as i32;
            match code[i].kind {
                Tk::Open => {
                    let starts = matches!(up(i + 1).as_str(), "SELECT" | "WITH");
                    stack.push((i, if starts { Some(i) } else { cur }));
                }
                Tk::Close => {
                    if let Some((o, _)) = stack.pop() {
                        close_of.insert(o, i);
                        // (A query's ")" is its parent's.)
                        query[i] = stack.last().map_or(None, |s| s.1);
                    }
                }
                _ => {}
            }
        }
        let mut m = Model { src, code, query, close_of, depth, sources: Vec::new(), exports: HashMap::new(), stars: HashMap::new() };
        m.find_sources();
        let bodies: Vec<usize> = m.sources.iter().map(|s| s.open).collect();
        for o in bodies {
            let e = m.exports_of(Some(o));
            m.exports.insert(o, e);
        }
        for s in 0..m.sources.len() {
            let v = m.star_sources(s);
            if !v.is_empty() {
                m.stars.insert(s, v);
            }
        }
        m
    }

    fn up(&self, i: usize) -> String {
        self.code.get(i).filter(|t| matches!(t.kind, Tk::Word | Tk::Keyword)).map(|t| t.text(self.src).to_ascii_uppercase()).unwrap_or_default()
    }

    fn kind(&self, i: usize) -> Option<Tk> {
        self.code.get(i).map(|t| t.kind)
    }

    fn is_name(&self, i: usize) -> bool {
        matches!(self.kind(i), Some(Tk::Word | Tk::Quoted))
    }

    fn name(&self, i: usize) -> String {
        key(self.src, &self.code[i])
    }

    fn dotted(&self, i: usize) -> bool {
        i > 0 && self.kind(i - 1) == Some(Tk::Dot)
    }

    /// A table's alias after `i` ([AS] name): its index.
    fn alias_after(&self, i: usize) -> Option<usize> {
        let mut a = i;
        // (Oracle's PARTITION (…) between.)
        a = super::past_partition(self.src, |k| self.code.get(k).copied(), a);
        if self.up(a) == "AS" {
            a += 1;
        }
        (self.is_name(a) && !matches!(self.kind(a + 1), Some(Tk::Dot | Tk::Open))).then_some(a)
    }

    /// FROM / JOIN / a comma in FROM / LATERAL just before `i`.
    fn from_place(&self, i: usize) -> bool {
        if i == 0 {
            return false;
        }
        match self.up(i - 1).as_str() {
            "FROM" | "JOIN" | "LATERAL" | "ONLY" | "APPLY" => return true,
            _ => {}
        }
        if self.kind(i - 1) != Some(Tk::Comma) {
            return false;
        }
        // A comma in a FROM clause: FROM before it at the same level, no
        // other clause between.
        let q = self.query[i];
        let mut depth = 0i32;
        for k in (0..i - 1).rev() {
            match self.kind(k) {
                Some(Tk::Close) => depth += 1,
                Some(Tk::Open) if depth == 0 => return false,
                Some(Tk::Open) => depth -= 1,
                _ if depth == 0 && self.query[k] == q => match self.up(k).as_str() {
                    "FROM" => return true,
                    "SELECT" | "WHERE" | "GROUP" | "ORDER" | "HAVING" | "ON" | "SET" | "VALUES" | "BY" => return false,
                    _ => {}
                },
                _ => {}
            }
        }
        false
    }

    fn find_sources(&mut self) {
        let n = self.code.len();
        // CTEs: WITH name [(cols)] AS [NOT] [MATERIALIZED] ( … ), …
        let mut ctes: Vec<(String, usize, usize)> = Vec::new();
        for i in 0..n {
            if self.up(i) != "WITH" {
                continue;
            }
            let mut k = i + 1;
            if self.up(k) == "RECURSIVE" {
                k += 1;
            }
            loop {
                if !self.is_name(k) {
                    break;
                }
                let name = self.name(k);
                let mut j = k + 1;
                if self.kind(j) == Some(Tk::Open) {
                    match self.close_of.get(&j) {
                        Some(&c) => j = c + 1,
                        None => break,
                    }
                }
                if self.up(j) != "AS" {
                    break;
                }
                j += 1;
                while matches!(self.up(j).as_str(), "NOT" | "MATERIALIZED") {
                    j += 1;
                }
                let Some(&c) = self.close_of.get(&j).filter(|_| self.kind(j) == Some(Tk::Open)) else { break };
                ctes.push((name, j, c));
                if self.kind(c + 1) != Some(Tk::Comma) {
                    break;
                }
                k = c + 2;
            }
        }
        for (name, open, close) in ctes {
            let mut refs = Vec::new();
            for i in 0..n {
                if self.is_name(i) && self.name(i) == name && !self.dotted(i) && !matches!(self.kind(i + 1), Some(Tk::Dot | Tk::Open)) && self.from_place(i) {
                    let q = self.alias_after(i + 1).map_or_else(|| name.clone(), |a| self.name(a));
                    refs.push((q, self.query[i]));
                }
            }
            self.sources.push(Source { open, close, refs });
        }
        // Subqueries in FROM: ( SELECT … ) [AS] alias
        for i in 0..n {
            if self.kind(i) != Some(Tk::Open) || !matches!(self.up(i + 1).as_str(), "SELECT" | "WITH") || !self.from_place(i) {
                continue;
            }
            let Some(&c) = self.close_of.get(&i) else { continue };
            if let Some(a) = self.alias_after(c + 1) {
                let q = self.name(a);
                self.sources.push(Source { open: i, close: c, refs: vec![(q, self.query[i])] });
            }
        }
    }

    /// Right in the query `level` (not in a bracket in it).
    fn at_level(&self, level: Option<usize>, k: usize) -> bool {
        self.query[k] == level && self.depth[k] == level.map_or(0, |o| self.depth[o] + 1)
    }

    /// A query's tokens: (from, to).
    fn span(&self, level: Option<usize>) -> (usize, usize) {
        match level {
            Some(o) => (o + 1, self.close_of.get(&o).copied().unwrap_or(self.code.len())),
            None => (0, self.code.len()),
        }
    }

    /// A query's (first) SELECT list's items: their tokens (from, to).
    fn select_items(&self, level: Option<usize>) -> Vec<(usize, usize)> {
        let (open, close) = self.span(level);
        let at_level = |k: usize| self.at_level(level, k);
        let Some(sel) = (open..close).find(|&k| at_level(k) && self.up(k) == "SELECT") else { return Vec::new() };
        let end = (sel + 1..close).find(|&k| at_level(k) && matches!(self.up(k).as_str(), "FROM" | "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "INTO")).unwrap_or(close);
        let mut start = sel + 1;
        while matches!(self.up(start).as_str(), "DISTINCT" | "ALL" | "UNIQUE") {
            start += 1;
        }
        let mut items: Vec<(usize, usize)> = Vec::new();
        let mut a = start;
        for k in start..end {
            if self.kind(k) == Some(Tk::Comma) && at_level(k) {
                items.push((a, k));
                a = k + 1;
            }
        }
        items.push((a, end));
        items.retain(|(a, b)| b > a);
        items
    }

    /// The sources a source's `*` (all of its FROM's) and `t.*` stand for.
    fn star_sources(&self, s: usize) -> Vec<usize> {
        let open = self.sources[s].open;
        let level = Some(open);
        let star = |k: usize| self.code.get(k).is_some_and(|t| t.text(self.src) == "*");
        let mut v = Vec::new();
        for (a, b) in self.select_items(level) {
            if b - a == 1 && star(a) {
                v.extend(self.sources.iter().enumerate().filter(|(_, x)| x.refs.iter().any(|(_, l)| *l == level)).map(|(i, _)| i));
            } else if b - a == 3 && self.kind(a + 1) == Some(Tk::Dot) && star(a + 2) {
                if let Some(i) = self.resolve(&self.name(a), a + 2) {
                    v.push(i);
                }
            }
        }
        v.sort_unstable();
        v.dedup();
        v.retain(|&i| i != s);
        v
    }

    /// The columns a query gives out: its (first) SELECT list's names.
    fn exports_of(&self, level: Option<usize>) -> HashMap<String, Export> {
        let mut out = HashMap::new();
        let items = self.select_items(level);
        for (a, b) in items {
            if b <= a {
                continue;
            }
            let last = b - 1;
            let len = b - a;
            let named = |k: usize| self.is_name(k) || (self.kind(k) == Some(Tk::Keyword) && self.dotted(k));
            if len >= 2 && self.up(last - 1) == "AS" && matches!(self.kind(last), Some(Tk::Word | Tk::Quoted | Tk::Keyword)) {
                out.insert(self.name(last), Export { at: last, alias: true });
            } else if len >= 2 && self.is_name(last) && self.kind(last - 1) != Some(Tk::Dot) && matches!(self.kind(last - 1), Some(Tk::Word | Tk::Quoted | Tk::Close | Tk::Number | Tk::Str | Tk::Param | Tk::Keyword)) {
                out.insert(self.name(last), Export { at: last, alias: true });
            } else if (len == 1 || (len == 3 && self.kind(a + 1) == Some(Tk::Dot))) && named(last) {
                out.insert(self.name(last), Export { at: last, alias: false });
            }
        }
        out
    }

    /// The queries `k` is in, innermost first (None last: the statement).
    fn chain(&self, k: usize) -> Vec<Option<usize>> {
        let mut v = Vec::new();
        let mut q = self.query.get(k).copied().flatten();
        while let Some(o) = q {
            v.push(Some(o));
            q = self.query[o];
        }
        v.push(None);
        v
    }

    /// The source `q` stands for where `k` is.
    fn resolve(&self, q: &str, k: usize) -> Option<usize> {
        for level in self.chain(k) {
            if let Some(s) = self.sources.iter().position(|s| s.refs.iter().any(|(n, l)| n == q && *l == level)) {
                return Some(s);
            }
        }
        None
    }

    /// The query's only source in FROM (a bare column's), when it has one.
    fn only_source(&self, level: Option<usize>) -> Option<usize> {
        let (a, b) = self.span(level);
        let at_level = |k: usize| self.at_level(level, k);
        let from = (a..b).find(|&k| at_level(k) && self.up(k) == "FROM")?;
        let mut items = 1;
        for k in from + 1..b {
            if !at_level(k) {
                continue;
            }
            match self.up(k).as_str() {
                "WHERE" | "GROUP" | "ORDER" | "HAVING" | "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "CONNECT" | "START" | "LIMIT" | "FETCH" | "QUALIFY" | "WINDOW" => break,
                "JOIN" | "APPLY" => items += 1,
                _ if self.kind(k) == Some(Tk::Comma) => items += 1,
                _ => {}
            }
        }
        if items != 1 {
            return None;
        }
        self.sources.iter().position(|s| s.refs.iter().any(|(_, l)| *l == level))
    }

    /// What the column token `k` reads: (source, column).
    fn reads(&self, k: usize) -> Option<(usize, String)> {
        let col = self.name(k);
        if self.dotted(k) {
            if k < 2 {
                return None;
            }
            let q = self.name(k - 2);
            return Some((self.resolve(&q, k)?, col));
        }
        if matches!(self.kind(k + 1), Some(Tk::Dot | Tk::Open)) || (k > 0 && (self.up(k - 1) == "AS" || self.from_place(k))) {
            return None;
        }
        // (A column alias itself, in a select list.)
        if k > 0 && matches!(self.kind(k - 1), Some(Tk::Word | Tk::Quoted | Tk::Close | Tk::Number | Tk::Str)) && self.kind(k - 1) != Some(Tk::Dot) {
            return None;
        }
        // (Its query's own alias: ORDER BY cnt after count(*) cnt.)
        let level = self.query[k];
        if self.exports_of(level).get(&col).is_some_and(|e| e.alias) {
            return None;
        }
        Some((self.only_source(level)?, col))
    }

    /// The body a token gives a column out of, when it's that column's
    /// name in the body's SELECT list: (source, column).
    fn exported_at(&self, k: usize) -> Option<(usize, String)> {
        for (s, src) in self.sources.iter().enumerate() {
            if let Some((c, _)) = self.exports.get(&src.open).and_then(|e| e.iter().find(|(_, e)| e.at == k)) {
                return Some((s, c.clone()));
            }
        }
        None
    }

    /// The places of (source, column) and all it's handed on as.
    fn places(&self, start: (usize, String)) -> (Vec<usize>, Vec<usize>) {
        let mut seen: HashSet<(usize, String)> = HashSet::new();
        let mut todo = vec![start];
        let (mut at, mut defs): (Vec<usize>, Vec<usize>) = (Vec::new(), Vec::new());
        while let Some((s, col)) = todo.pop() {
            if !seen.insert((s, col.clone())) {
                continue;
            }
            let source = &self.sources[s];
            if let Some(e) = self.exports.get(&source.open).and_then(|e| e.get(&col)) {
                at.push(e.at);
                if e.alias {
                    defs.push(e.at);
                } else if let Some(r) = self.reads(e.at) {
                    // (Handed on from a source further in.)
                    todo.push(r);
                }
            }
            let own = self.exports.get(&source.open).is_some_and(|e| e.contains_key(&col));
            // Through a `*`: in from the sources it stands for, out to
            // those whose `*` stands for this one.
            if !own {
                for &i in self.stars.get(&s).into_iter().flatten() {
                    todo.push((i, col.clone()));
                }
            }
            for (s2, inner) in &self.stars {
                let named = self.exports.get(&self.sources[*s2].open).is_some_and(|e| e.contains_key(&col));
                if inner.contains(&s) && !named {
                    todo.push((*s2, col.clone()));
                }
            }
            // Where it's read.
            for k in 0..self.code.len() {
                if !(self.is_name(k) || (self.kind(k) == Some(Tk::Keyword) && self.dotted(k))) || self.name(k) != col || (k > source.open && k < source.close) {
                    continue;
                }
                if self.reads(k).is_some_and(|(s2, _)| s2 == s) {
                    at.push(k);
                    if let Some(next) = self.exported_at(k).filter(|_| self.exports.values().any(|e| e.values().any(|e| e.at == k && !e.alias))) {
                        todo.push(next);
                    }
                }
            }
        }
        at.sort_unstable();
        at.dedup();
        defs.sort_unstable();
        defs.dedup();
        (at, defs)
    }
}

/// The column at `at` followed through the statement's queries: its name,
/// places and the aliases that name it. None: no such column there.
pub fn column_places(src: &str, d: Dialect, stmt: Range<usize>, at: usize) -> Option<(String, Vec<Range<usize>>, Vec<Range<usize>>)> {
    let m = Model::build(src, d, stmt);
    if m.sources.is_empty() {
        return None;
    }
    let k = m.code.iter().position(|t| t.start <= at && at <= t.end && matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword))?;
    let start = m.exported_at(k).or_else(|| m.reads(k))?;
    let (places, defs) = m.places(start.clone());
    if !places.contains(&k) {
        return None;
    }
    let r = |i: &usize| m.code[*i].start..m.code[*i].end;
    Some((start.1, places.iter().map(r).collect(), defs.iter().map(r).collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(src: &str, needle: &str, nth: usize) -> Vec<String> {
        let a = src.match_indices(needle).nth(nth).unwrap().0 + needle.len() - 1;
        column_places(src, Dialect::Oracle, 0..src.len(), a).map_or(Vec::new(), |(_, v, _)| v.iter().map(|r| format!("{}:{}", r.start, &src[r.clone()])).collect())
    }

    #[test]
    fn a_ctes_column_read_outside() {
        let q = "WITH t AS ( SELECT 123 cnt FROM dual ) SELECT r.cnt FROM t r";
        let want = vec![format!("{}:cnt", q.find("cnt").unwrap()), format!("{}:cnt", q.find("r.cnt").unwrap() + 2)];
        assert_eq!(at(q, "123 cnt", 0), want);
        assert_eq!(at(q, "r.cnt", 0), want);
        // Bare where it's the only source; the CTE's name as its qualifier.
        let q = "with t as (select 1 as cnt from dual) select cnt, t.cnt from t where cnt > 0 order by cnt";
        assert_eq!(at(q, "cnt", 0).len(), 5, "{:?}", at(q, "cnt", 0));
        // Two sources: a bare one's not known.
        let q = "with t as (select 1 cnt from dual) select r.cnt, cnt from t r, other o";
        assert_eq!(at(q, "1 cnt", 0).len(), 2);
    }

    #[test]
    fn handed_on_and_subqueries() {
        let q = "with t as (select 1 cnt from dual), u as (select r.cnt from t r) select x.cnt from u x";
        let v = at(q, "1 cnt", 0);
        assert_eq!(v.len(), 3, "{v:?}");
        assert_eq!(at(q, "x.cnt", 0), v);
        // Renamed by an alias on the way: past it, another column.
        let q = "with t as (select 1 cnt from dual), u as (select r.cnt total from t r) select x.total from u x";
        assert_eq!(at(q, "1 cnt", 0).len(), 2);
        let q = "select s.amount from (select sum(x) amount from orders) s where s.amount > 1";
        assert_eq!(at(q, "s.amount", 0).len(), 3);
    }

    #[test]
    fn through_a_star() {
        let q = "WITH tab AS (SELECT 123 cnt FROM dual) SELECT g.cnt FROM (SELECT * FROM tab t) g";
        let want = vec![format!("{}:cnt", q.find("cnt").unwrap()), format!("{}:cnt", q.find("g.cnt").unwrap() + 2)];
        assert_eq!(at(q, "g.cnt", 0), want);
        assert_eq!(at(q, "123 cnt", 0), want);
        // t.* and a read inside the starred query too.
        let q = "with tab as (select 1 cnt, 2 n from dual) select g.cnt from (select t.*, o.x from tab t, other o where t.cnt > 0) g";
        assert_eq!(at(q, "1 cnt", 0).len(), 3, "{:?}", at(q, "1 cnt", 0));
        // A column the star doesn't give: the query's own one.
        let q = "with tab as (select 1 cnt from dual) select g.cnt from (select t.*, 5 cnt from tab t) g";
        assert_eq!(at(q, "1 cnt", 0).len(), 1);
    }

    #[test]
    fn a_tables_column_is_none() {
        let q = "select o.id from orders o";
        assert_eq!(at(q, "o.id", 0), Vec::<String>::new());
        // The source's alias itself is no column.
        let q = "with t as (select 1 cnt from dual) select r.cnt from t r";
        assert_eq!(at(q, "t r", 0), Vec::<String>::new());
    }
}

#[cfg(test)]
mod quick {
    use super::*;

    #[test]
    fn wide_statement_quick() {
        let cols: Vec<String> = (0..3000).map(|k| format!("x{k} + 1 c{k}")).collect();
        let outer: Vec<String> = (0..3000).map(|k| format!("r.c{k}")).collect();
        let q = format!("with t as (select {} from big) select {} from t r where r.c1500 > 0", cols.join(", "), outer.join(", "));
        let a = q.find("r.c1500 >").unwrap() + 3;
        let t = std::time::Instant::now();
        let (_, v, _) = column_places(&q, Dialect::Oracle, 0..q.len(), a).unwrap();
        eprintln!("{} bytes: {:?}", q.len(), t.elapsed());
        assert_eq!(v.len(), 3);
        assert!(t.elapsed().as_millis() < 1500);
    }
}
