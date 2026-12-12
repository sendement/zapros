//! What stays in sight over a long text: the first lines of what the top
//! line is in — the package, its procedure, the loop, the query, the
//! clause.

use super::lex::{self, Tk, Tok};
use super::{Dialect, split};

/// From the line it's told by to its last one (numbers, from 0).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scope {
    pub line: usize,
    pub end: usize,
}

/// At most so many lines stay.
pub const MOST: usize = 5;

/// The scopes over more than a line, by their first lines (one a line: the
/// longest). `blocks`: brackets, CASEs, PL/SQL's blocks, directives' —
/// (a byte of the first line, the end).
pub fn scopes(text: &str, d: Dialect, blank_lines: bool, blocks: &[(usize, usize)]) -> Vec<Scope> {
    let starts: Vec<usize> = std::iter::once(0).chain(text.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let line = |b: usize| starts.partition_point(|&s| s <= b) - 1;
    let mut out: Vec<Scope> = Vec::new();
    let mut add = |a: usize, b: usize| out.push(Scope { line: line(a), end: line(b.min(text.len())) });
    for &(a, b) in blocks {
        add(a, b.saturating_sub(1).max(a));
    }
    for e in super::outline::outline(text, d).iter().filter(|e| e.depth > 0 && !e.decl) {
        add(e.range.start, e.range.end.saturating_sub(1));
    }
    for r in split(text, d, blank_lines) {
        let toks = solid(&text[r.clone()], d, r.start);
        if let (Some(a), Some(z)) = (toks.first(), toks.last()) {
            add(a.start, z.end - 1);
        }
        clauses(text, &toks, &mut add);
        // PL/pgSQL's body.
        for t in toks.iter().filter(|t| t.kind == Tk::Str && !t.open && text[t.start..].starts_with('$')) {
            let tag = text[t.start + 1..].find('$').map_or(1, |i| i + 2);
            if t.end - t.start >= 2 * tag {
                let body = t.start + tag..t.end - tag;
                clauses(text, &solid(&text[body.clone()], d, body.start), &mut add);
            }
        }
    }
    out.retain(|s| s.end > s.line && {
        let l = text[starts[s.line]..].lines().next().unwrap_or("").trim();
        // (Nothing told by a bracket or BEGIN alone, nor by a comment.)
        let bare = l.trim_end_matches(['(', ' ']).to_ascii_uppercase();
        let comment = l.starts_with("/*") || l.starts_with("--") && !l[2..].trim_start().starts_with('@');
        !comment && l.chars().any(char::is_alphabetic) && !matches!(bare.as_str(), "BEGIN" | "DECLARE" | "IS" | "AS" | "END")
    });
    out.sort_unstable_by_key(|s| (s.line, std::cmp::Reverse(s.end)));
    out.dedup_by_key(|s| s.line);
    nest(&mut out);
    out
}

/// One in another or apart: a scope that another one, begun in it, goes on
/// past ("), b as (" on the last line of "a as (") ends before that one's
/// line. `v`: by their lines, one a line.
fn nest(v: &mut Vec<Scope>) {
    let mut open: Vec<usize> = Vec::new();
    for k in 0..v.len() {
        while let Some(&o) = open.last() {
            if v[o].end >= v[k].end {
                break;
            }
            if v[o].end >= v[k].line {
                v[o].end = v[k].line - 1;
            }
            open.pop();
        }
        open.push(k);
    }
    v.retain(|s| s.end > s.line);
}

fn solid(src: &str, d: Dialect, base: usize) -> Vec<Tok> {
    lex::lex(src, d).into_iter().filter(|t| !t.trivia()).map(|t| Tok { start: t.start + base, end: t.end + base, ..t }).collect()
}

/// Each clause that starts its line: to the next one at its depth.
fn clauses(text: &str, toks: &[Tok], add: &mut impl FnMut(usize, usize)) {
    let up = |k: usize| toks.get(k).filter(|t| matches!(t.kind, Tk::Keyword | Tk::Word)).map(|t| t.text(text).to_ascii_uppercase()).unwrap_or_default();
    // Per depth: where the clause there starts.
    let mut open: Vec<Option<usize>> = vec![None];
    for (k, t) in toks.iter().enumerate() {
        let before = if k > 0 { toks[k - 1].end - 1 } else { t.start };
        let close = |at: Option<usize>, add: &mut dyn FnMut(usize, usize)| {
            if let Some(a) = at {
                add(a, before.max(a));
            }
        };
        match t.kind {
            Tk::Open => open.push(None),
            Tk::Close => {
                let last = open.pop().flatten();
                close(last, add);
                if open.is_empty() {
                    open.push(None);
                }
            }
            Tk::Semi => close(open.last_mut().unwrap().take(), add),
            Tk::Keyword | Tk::Word => {
                let starts_stmt = || k == 0 || toks[k - 1].kind == Tk::Semi || matches!(up(k - 1).as_str(), "BEGIN" | "THEN" | "ELSE" | "LOOP" | "DO");
                let w = up(k);
                let (ends, starts) = match w.as_str() {
                    "SELECT" | "WHERE" | "PREWHERE" | "HAVING" | "VALUES" | "RETURNING" | "INSERT" | "MERGE" | "QUALIFY" => (true, true),
                    "FROM" => (up(k.wrapping_sub(1)) != "DISTINCT", true),
                    "GROUP" | "ORDER" | "CONNECT" => (up(k + 1) == "BY", true),
                    "SET" => (!matches!(up(k.wrapping_sub(1)).as_str(), "CHARACTER"), true),
                    "UPDATE" | "DELETE" | "WITH" => (starts_stmt(), true),
                    "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "LIMIT" | "FETCH" | "WINDOW" => (true, false),
                    _ => (false, false),
                };
                if ends && (k == 0 || toks[k - 1].kind != Tk::Dot) {
                    let top = open.last_mut().unwrap();
                    close(top.take(), add);
                    let leads = k == 0 || text[toks[k - 1].end..t.start].contains('\n');
                    *top = (starts && leads).then_some(t.start);
                }
            }
            _ => {}
        }
    }
    let end = toks.last().map_or(0, |t| t.end - 1);
    for a in open.into_iter().flatten() {
        add(a, end.max(a));
    }
}

/// More than `most`: the outermost two and the innermost rest.
pub fn fit<T>(v: &mut Vec<T>, most: usize) {
    if v.len() > most {
        let keep = 2.min(most / 2);
        let cut = v.len() - most;
        v.drain(keep..keep + cut);
    }
}

/// How many lines stay over `line` once it's the top one.
pub fn over(scopes: &[Scope], line: usize, most: usize) -> usize {
    scopes.iter().take_while(|s| s.line < line).filter(|s| s.end >= line).count().min(most)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(src: &str, d: Dialect, line: usize) -> Vec<String> {
        let blocks: Vec<(usize, usize)> = super::super::bands::analyse(src, d).1.iter().map(|b| (b.range.start, b.range.end)).collect();
        let lines: Vec<&str> = src.lines().collect();
        scopes(src, d, false, &blocks).iter().filter(|s| s.line < line && line <= s.end).map(|s| lines[s.line].trim().to_string()).collect()
    }

    #[test]
    fn queries() {
        let q = "-- отчёт\nselect a,\n       b,\n       c\n  from t\n  join u\n    on u.id = t.id\n where x in (\n   select y\n     from z\n    where p = 1\n      and q = 2\n )\n   and r = 3\n order by 1,\n          2;\nselect 1;";
        assert_eq!(at(q, Dialect::Postgres, 3), ["select a,"]);
        assert_eq!(at(q, Dialect::Postgres, 6), ["select a,", "from t"]);
        assert_eq!(at(q, Dialect::Postgres, 11), ["select a,", "where x in (", "where p = 1"]);
        assert_eq!(at(q, Dialect::Postgres, 13), ["select a,", "where x in ("]);
        assert_eq!(at(q, Dialect::Postgres, 15), ["select a,", "order by 1,"]);
        assert!(at(q, Dialect::Postgres, 16).is_empty());
        let w = "with a as (\n  select 1\n    from t\n), b as (\n  select 2,\n         3\n)\nselect *\n  from a,\n       b";
        assert_eq!(at(w, Dialect::Postgres, 5), ["with a as (", "), b as (", "select 2,"]);
        assert_eq!(at(w, Dialect::Postgres, 9), ["with a as (", "select *", "from a,"].into_iter().filter(|x| *x != "select *").collect::<Vec<_>>());
    }

    #[test]
    fn blocks() {
        let p = "create or replace package body p is\n\n  procedure one(a int) is\n    v int;\n  begin\n    for r in (select 1 from dual) loop\n      if r.x > 1 then\n        update t\n           set a = 1,\n               b = 2\n         where c = 3;\n      end if;\n    end loop;\n  end one;\n\n  procedure two is\n  begin\n    null;\n  end two;\nend p;\n/\n";
        let o = Dialect::Oracle;
        assert_eq!(at(p, o, 9), ["create or replace package body p is", "procedure one(a int) is", "for r in (select 1 from dual) loop", "if r.x > 1 then", "set a = 1,"]);
        assert_eq!(at(p, o, 12), ["create or replace package body p is", "procedure one(a int) is", "for r in (select 1 from dual) loop"]);
        assert_eq!(at(p, o, 14), ["create or replace package body p is"]);
        assert_eq!(at(p, o, 17), ["create or replace package body p is", "procedure two is"]);
        let f = "create function f() returns int as $$\nbegin\n  select a\n    into b\n    from t\n   where c = 1\n     and d = 2;\n  return 1;\nend $$ language plpgsql;";
        assert_eq!(at(f, Dialect::Postgres, 6), ["create function f() returns int as $$", "where c = 1"]);
        let s = "-- @for i in 1..3\nselect 1;\nselect 2;\n-- @end for";
        assert_eq!(at(s, Dialect::Postgres, 2), ["-- @for i in 1..3"]);
    }

    #[test]
    fn one_in_another_or_apart() {
        let s = |line, end| Scope { line, end };
        let mut v = vec![s(0, 20), s(1, 5), s(2, 5), s(5, 9), s(6, 7), s(7, 8), s(9, 12)];
        nest(&mut v);
        assert_eq!(v, [s(0, 20), s(1, 4), s(2, 4), s(5, 8), s(7, 8), s(9, 12)]);
    }

    #[test]
    fn kept_and_cut_short() {
        let mut v = vec![1, 2, 3, 4, 5, 6, 7];
        fit(&mut v, 5);
        assert_eq!(v, [1, 2, 5, 6, 7]);
        let q = "create function ё() as $$ select\n (a\n)) from; $$;\n with x as\n(select 1\n where ( order by";
        for p in (0..=q.len()).filter(|&p| q.is_char_boundary(p)) {
            for d in [Dialect::Postgres, Dialect::Oracle, Dialect::MySql] {
                for s in [&q[..p], &q[p..]] {
                    let n = s.matches('\n').count();
                    assert!(scopes(s, d, true, &[(0, s.len() + 3)]).iter().all(|x| x.line < x.end && x.end <= n));
                }
            }
        }
    }
}
