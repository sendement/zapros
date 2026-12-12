//! The pick grown by meaning (Alt+Shift+→): the word, the name with its
//! dots, the call, the item of the list, the condition, the clause, the
//! query, the statement, the whole text.

use std::ops::Range;

use super::Dialect;
use super::lex::{self, Tk, Tok};

/// The next larger pick around `sel` (bytes); None: it's all picked.
pub fn grow(src: &str, sel: Range<usize>, d: Dialect, blank_lines: bool) -> Option<Range<usize>> {
    let mut all = Vec::new();
    collect(src, &sel, d, &super::split(src, d, blank_lines), 0, &mut all);
    all.push(0..src.len());
    all.into_iter().filter(|r| holds(r, &sel) && r.len() > sel.len()).min_by_key(|r| r.len())
}

fn holds(r: &Range<usize>, sel: &Range<usize>) -> bool {
    r.start <= sel.start && sel.end <= r.end
}

/// What's worth picking around `sel`, in no order; `parts`: the statements.
fn collect(src: &str, sel: &Range<usize>, d: Dialect, parts: &[Range<usize>], deep: usize, out: &mut Vec<Range<usize>>) {
    let Some(st) = parts.iter().find(|r| holds(r, sel)).cloned() else {
        // Between the statements: a comment there.
        let a = parts.iter().filter(|r| r.end <= sel.start).map(|r| r.end).max().unwrap_or(0);
        let b = parts.iter().filter(|r| r.start >= sel.end).map(|r| r.start).min().unwrap_or(src.len());
        if a <= sel.start && sel.end <= b {
            tokens_at(src, a, &lex::lex(&src[a..b], d), sel, d, deep, out);
        }
        return;
    };
    let all = lex::lex(&src[st.clone()], d);
    tokens_at(src, st.start, &all, sel, d, deep, out);
    let toks: Vec<Tok> = all.into_iter().filter(|t| !t.trivia()).map(|t| Tok { start: t.start + st.start, end: t.end + st.start, ..t }).collect();
    let Some(last) = toks.last() else { return };
    let whole = toks[0].start..last.end;
    let ends = groups(src, &toks);
    let t = Text { src, toks, ends, sel };
    t.level(0..t.toks.len(), false, out);
    t.names(out);
    // (A query's ";" isn't a step of its own; a block's is its part.)
    if last_is_part(&t) || !t.is(t.toks.len() - 1, Tk::Semi) || !holds(&(whole.start..t.toks[t.toks.len() - 1].start), sel) {
        out.push(whole);
    }
}

fn last_is_part(t: &Text) -> bool {
    matches!(t.up(0).as_str(), "BEGIN" | "DECLARE" | "CREATE")
}

/// The token `sel` is in (or touches), and what's inside it: a comment's
/// or string's word, its text, SQL in it. `toks` start at `base`.
fn tokens_at(src: &str, base: usize, toks: &[Tok], sel: &Range<usize>, d: Dialect, deep: usize, out: &mut Vec<Range<usize>>) {
    for (k, t) in toks.iter().enumerate() {
        let r = t.start + base..t.end + base;
        if r.start > sel.end {
            break;
        }
        if !holds(&r, sel) {
            continue;
        }
        match t.kind {
            Tk::Word | Tk::Keyword | Tk::Number | Tk::Param => out.push(r),
            Tk::Quoted => {
                if r.len() > 2 && !t.open {
                    out.push(r.start + 1..r.end - 1);
                }
                out.push(r);
            }
            Tk::Str => {
                let body = inside(src, &r, t.open);
                if holds(&body, sel) {
                    words_at(src, &body, sel, out);
                    out.push(body.clone());
                    let first = super::first_word(&src[body.clone()]).to_ascii_uppercase();
                    let code = src[r.clone()].starts_with('$') || matches!(first.as_str(), "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "BEGIN" | "DECLARE" | "CREATE" | "ALTER");
                    if code && deep < 3 {
                        let mut inner = Vec::new();
                        // (One statement: a function's body has its own ";".)
                        collect(&src[body.clone()], &(sel.start - body.start..sel.end - body.start), d, &[0..body.len()], deep + 1, &mut inner);
                        out.extend(inner.into_iter().map(|x| x.start + body.start..x.end + body.start));
                    }
                }
                out.push(r);
            }
            Tk::LineComment | Tk::BlockComment => {
                let text = &src[r.clone()];
                let cut = text.trim_start_matches(['-', '/', '*', '#', ' ', '\t', '\n', '\r']);
                let a = r.end - cut.len();
                let body = a..a + cut.trim_end_matches(['*', '/', ' ', '\t', '\n', '\r']).len();
                if holds(&body, sel) {
                    words_at(src, &body, sel, out);
                    out.push(body);
                }
                out.push(r);
                // The comment goes on over the next lines.
                if t.kind == Tk::LineComment {
                    let next = |i: usize, gap: usize| toks.get(i).is_some_and(|t| t.kind == Tk::LineComment) && toks.get(gap).is_some_and(|g| g.kind == Tk::Space && g.text(&src[base..]).matches('\n').count() == 1);
                    let (mut a, mut b) = (k, k);
                    while a >= 2 && next(a - 2, a - 1) {
                        a -= 2;
                    }
                    while next(b + 2, b + 1) {
                        b += 2;
                    }
                    out.push(toks[a].start + base..toks[b].end + base);
                }
            }
            _ => {}
        }
    }
}

/// A string's text without its quotes: '…', E'…', q'[…]', $tag$…$tag$.
fn inside(src: &str, r: &Range<usize>, open: bool) -> Range<usize> {
    let s = &src[r.clone()];
    let (a, z) = if s.starts_with('$') {
        let tag = s[1..].find('$').map_or(1, |i| i + 2);
        (tag, tag)
    } else {
        let q = s.find(['\'', '"']).map_or(0, |i| i + 1);
        if s[..q].to_ascii_lowercase().ends_with("q'") && s[q..].chars().next().is_some_and(|c| c.is_ascii()) { (q + 1, 2) } else { (q, 1) }
    };
    let z = if open { 0 } else { z };
    if a + z > s.len() { r.clone() } else { r.start + a..r.end - z }
}

/// The word of plain text `sel` is in.
fn words_at(src: &str, body: &Range<usize>, sel: &Range<usize>, out: &mut Vec<Range<usize>>) {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let a = src[body.start..sel.start].char_indices().rev().take_while(|(_, c)| word(*c)).last().map_or(sel.start, |(i, _)| body.start + i);
    let b = src[sel.end..body.end].char_indices().take_while(|(_, c)| word(*c)).last().map_or(sel.end, |(i, c)| sel.end + i + c.len_utf8());
    if a < b && src[a..b].chars().all(word) {
        out.push(a..b);
    }
}

/// For each token that opens something — a bracket, CASE, BEGIN, IF, FOR …
/// LOOP — where that ends: (its closing token, its last one). What's not
/// closed opens nothing.
fn groups(src: &str, toks: &[Tok]) -> Vec<Option<(usize, usize)>> {
    let up = |k: usize| toks.get(k).filter(|t| matches!(t.kind, Tk::Keyword | Tk::Word)).map(|t| t.text(src).to_ascii_uppercase()).unwrap_or_default();
    let mut ends = vec![None; toks.len()];
    // (The token, whether a bracket, whether its LOOP is yet to come.)
    let mut open: Vec<(usize, bool, bool)> = Vec::new();
    for k in 0..toks.len() {
        match toks[k].kind {
            Tk::Open => open.push((k, true, false)),
            Tk::Close => {
                if let Some(i) = open.iter().rposition(|o| o.1) {
                    ends[open[i].0] = Some((k, k));
                    open.truncate(i);
                }
            }
            Tk::Keyword | Tk::Word if k == 0 || toks[k - 1].kind != Tk::Dot => {
                let w = up(k);
                let starts = || k == 0 || toks[k - 1].kind == Tk::Semi || matches!(up(k - 1).as_str(), "THEN" | "ELSE" | "BEGIN" | "LOOP" | "DO" | "IS" | "AS");
                match w.as_str() {
                    "CASE" => open.push((k, false, false)),
                    "BEGIN" if toks.get(k + 1).is_some_and(|t| t.kind != Tk::Semi) && !matches!(up(k + 1).as_str(), "TRANSACTION" | "TRAN" | "WORK") => open.push((k, false, false)),
                    "IF" if starts() => open.push((k, false, false)),
                    "FOR" | "WHILE" | "FOREACH" if starts() => open.push((k, false, true)),
                    "LOOP" | "DO" => match open.last_mut() {
                        Some(o) if o.2 => o.2 = false,
                        _ if w == "LOOP" => open.push((k, false, false)),
                        _ => {}
                    },
                    "END" => {
                        if let Some(&(o, false, _)) = open.last() {
                            open.pop();
                            let of = up(o);
                            let mut e = k;
                            // END IF, END LOOP, END CASE, END name.
                            if matches!(up(k + 1).as_str(), "IF" | "LOOP" | "CASE" | "WHILE" | "FOR") && (of != "CASE" || up(k + 1) == "CASE") || of == "BEGIN" && toks.get(k + 1).is_some_and(|t| matches!(t.kind, Tk::Word | Tk::Quoted)) {
                                e += 1;
                            }
                            ends[o] = Some((k, e));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    // (END IF's own IF opens nothing: it isn't at a statement's start.)
    ends
}

/// Tokens of one depth: a token, or a whole group (first, last).
type Node = (usize, usize);

struct Text<'a> {
    src: &'a str,
    toks: Vec<Tok>,
    ends: Vec<Option<(usize, usize)>>,
    sel: &'a Range<usize>,
}

impl Text<'_> {
    fn up(&self, k: usize) -> String {
        self.toks.get(k).filter(|t| matches!(t.kind, Tk::Keyword | Tk::Word) && (k == 0 || self.toks[k - 1].kind != Tk::Dot)).map(|t| t.text(self.src).to_ascii_uppercase()).unwrap_or_default()
    }

    fn is(&self, k: usize, kind: Tk) -> bool {
        self.toks.get(k).is_some_and(|t| t.kind == kind)
    }

    fn bytes(&self, n: &[Node]) -> Range<usize> {
        self.toks[n[0].0].start..self.toks[n[n.len() - 1].1].end
    }

    /// The piece the pick is in, noted.
    fn into<'n>(&self, pieces: Vec<&'n [Node]>, out: &mut Vec<Range<usize>>) -> Option<&'n [Node]> {
        let p = pieces.into_iter().find(|p| !p.is_empty() && holds(&self.bytes(p), self.sel))?;
        out.push(self.bytes(p));
        Some(p)
    }

    /// Cut at the nodes `at` says so; those go out (or start the piece
    /// after them, `keep`).
    fn cut<'n>(&self, n: &'n [Node], keep: bool, at: impl Fn(usize, &str) -> bool) -> Vec<&'n [Node]> {
        let mut v = Vec::new();
        let mut from = 0;
        for i in 0..n.len() {
            if n[i].0 == n[i].1 && at(i, &self.up(n[i].0)) {
                v.push(&n[from..i]);
                from = if keep { i } else { i + 1 };
            }
        }
        v.push(&n[from..]);
        v
    }

    /// What's at one depth (tokens `r`), narrowed down to the pick.
    fn level(&self, r: Range<usize>, case: bool, out: &mut Vec<Range<usize>>) {
        let mut nodes: Vec<Node> = Vec::new();
        let mut k = r.start;
        while k < r.end {
            let e = self.ends[k].map_or(k, |e| e.1).min(r.end - 1);
            nodes.push((k, e));
            k = e + 1;
        }
        if r.start == 0 && nodes.len() > 1 && nodes.last().is_some_and(|n| self.is(n.0, Tk::Semi)) {
            nodes.pop();
        }
        if nodes.is_empty() {
            return;
        }
        // (The whole statement is noted by the caller; "a then b;" isn't
        // a step without its IF … END IF.)
        if r.start > 0 && (self.is(r.start - 1, Tk::Open) || self.up(r.start - 1) == "BEGIN") {
            out.push(self.bytes(&nodes));
        }
        self.narrow(&nodes, case, out);
        // Into the group the pick is in.
        for &(a, b) in &nodes {
            let Some((close, _)) = self.ends[a] else { continue };
            if !holds(&(self.toks[a].start..self.toks[b].end), self.sel) {
                continue;
            }
            // A call's brackets aren't a step without its name.
            let call = self.is(a, Tk::Open) && a > r.start && {
                let k = self.called(a);
                self.call(k, out) && k + 1 == a
            };
            if !call {
                out.push(self.toks[a].start..self.toks[b].end);
            }
            if a + 1 < close {
                self.level(a + 1..close, self.up(a) == "CASE", out);
            }
        }
    }

    fn narrow(&self, nodes: &[Node], case: bool, out: &mut Vec<Range<usize>>) -> Option<()> {
        let mut n = nodes;
        let w = |n: &[Node], i: usize| n.get(i).map(|x| self.up(x.0)).unwrap_or_default();
        if case {
            n = self.into(self.cut(n, true, |_, w| matches!(w, "WHEN" | "ELSE")), out)?;
        }
        if w(n, 0) == "MERGE" {
            n = self.into(self.cut(n, true, |_, w| w == "WHEN"), out)?;
        }
        // Statements of a block, its branches.
        let routine = w(n, 0) == "CREATE" && n.iter().any(|x| matches!(self.up(x.0).as_str(), "PROCEDURE" | "FUNCTION" | "PACKAGE" | "TRIGGER")) || matches!(w(n, 0).as_str(), "PROCEDURE" | "FUNCTION");
        let mut body = false;
        let mut cuts = Vec::new();
        for x in n {
            let u = self.up(x.0);
            let mut c = matches!(u.as_str(), "THEN" | "LOOP" | "EXCEPTION" | "DECLARE") || u == "ELSE" && !case;
            if routine && !body && matches!(u.as_str(), "IS" | "AS") {
                (c, body) = (true, true);
            }
            cuts.push(c && x.0 == x.1);
        }
        n = self.into(self.cut(n, false, |i, _| cuts[i]), out)?;
        n = self.into(self.cut(n, false, |i, _| self.is(n[i].0, Tk::Semi)), out)?;
        n = self.into(self.cut(n, true, |_, w| matches!(w, "ELSIF" | "ELSEIF")), out)?;
        if matches!(w(n, 0).as_str(), "WHEN" | "ELSIF" | "ELSEIF" | "ELSE" | "RETURN") {
            n = self.into(vec![&n[..1], &n[1..]], out)?;
        }
        // WITH … | SELECT …, INSERT INTO … | SELECT …
        let first = w(n, 0);
        if !matches!(first.as_str(), "SELECT" | "GRANT" | "REVOKE") {
            if let Some(i) = n.iter().position(|x| self.up(x.0) == "SELECT").filter(|i| *i > 0) {
                let head = if w(n, i - 1) == "AS" { i - 1 } else { i };
                n = self.into(vec![&n[..head], &n[i..]], out)?;
            }
        }
        n = self.into(self.cut(n, false, |i, u| matches!(u, "UNION" | "INTERSECT" | "EXCEPT" | "MINUS") || i > 0 && matches!(u, "ALL" | "DISTINCT") && matches!(w(n, i - 1).as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS")), out)?;
        // Clauses.
        let first = w(n, 0);
        let query = matches!(first.as_str(), "SELECT" | "WITH" | "INSERT" | "REPLACE" | "UPDATE" | "DELETE" | "MERGE" | "FROM" | "WHERE");
        n = self.into(
            self.cut(n, true, |i, u| match u {
                "ORDER" | "GROUP" | "PARTITION" | "CONNECT" | "CLUSTER" => w(n, i + 1) == "BY",
                "START" => w(n, i + 1) == "WITH",
                _ if !query => false,
                "FROM" => i == 0 || w(n, i - 1) != "DISTINCT",
                "INTO" => first != "INSERT" && first != "REPLACE" && first != "MERGE",
                "SET" | "WHERE" | "PREWHERE" | "HAVING" | "LIMIT" | "OFFSET" | "FETCH" | "WINDOW" | "QUALIFY" | "SETTINGS" | "RETURNING" | "VALUES" => true,
                "FOR" => matches!(w(n, i + 1).as_str(), "UPDATE" | "SHARE"),
                "ON" => matches!(w(n, i + 1).as_str(), "CONFLICT" | "DUPLICATE"),
                _ => false,
            }),
            out,
        )?;
        // Its words go out.
        let first = w(n, 0);
        let lead = match first.as_str() {
            "ORDER" | "GROUP" | "PARTITION" | "CONNECT" | "CLUSTER" if w(n, 1) == "BY" => 2,
            "START" if w(n, 1) == "WITH" => 2,
            "INSERT" | "REPLACE" | "MERGE" if w(n, 1) == "INTO" => 2,
            "WITH" if w(n, 1) == "RECURSIVE" => 2,
            "SELECT" if matches!(w(n, 1).as_str(), "DISTINCT" | "ALL" | "UNIQUE") => {
                if w(n, 2) == "ON" { 4 } else { 2 }
            }
            "SELECT" | "WITH" | "UPDATE" | "DELETE" | "FROM" | "WHERE" | "PREWHERE" | "HAVING" | "SET" | "VALUES" | "INTO" | "LIMIT" | "OFFSET" | "RETURNING" | "QUALIFY" | "WINDOW" | "SETTINGS" if query => 1,
            _ => 0,
        };
        if lead > 0 && lead < n.len() {
            n = self.into(vec![&n[lead..]], out)?;
        }
        n = self.into(self.cut(n, false, |i, _| self.is(n[i].0, Tk::Comma)), out)?;
        // Joins: each with its kind's words; the table | the condition.
        let join = |i: usize| {
            let mut j = i;
            while super::join_word(&w(n, j)) {
                j += 1;
            }
            matches!(w(n, j).as_str(), "JOIN" | "APPLY") || w(n, i) == "STRAIGHT_JOIN"
        };
        n = self.into(self.cut(n, true, |i, _| join(i) && (i == 0 || !super::join_word(&w(n, i - 1)))), out)?;
        if let Some(j) = n.iter().position(|x| matches!(self.up(x.0).as_str(), "JOIN" | "APPLY" | "STRAIGHT_JOIN")) {
            n = self.into(vec![&n[..=j], &n[j + 1..]], out)?;
            n = self.into(self.cut(n, false, |_, u| matches!(u, "ON" | "USING")), out)?;
        }
        n = self.into(self.cut(n, false, |_, u| u == "OR"), out)?;
        // (BETWEEN's AND is its own.)
        let mut between = false;
        let ands: Vec<bool> = n
            .iter()
            .map(|x| match self.up(x.0).as_str() {
                "BETWEEN" => {
                    between = true;
                    false
                }
                "AND" => !std::mem::replace(&mut between, false),
                _ => false,
            })
            .collect();
        n = self.into(self.cut(n, false, |i, _| ands[i]), out)?;
        if w(n, 0) == "NOT" && n.len() > 1 {
            n = self.into(vec![&n[1..]], out)?;
        }
        n = self.into(self.cut(n, false, |_, u| u == "AS"), out)?;
        n = self.into(self.cut(n, false, |i, u| matches!(u, "LIKE" | "ILIKE") || self.is(n[i].0, Tk::Op) && matches!(self.toks[n[i].0].text(self.src), "=" | "<" | ">" | "<=" | ">=" | "<>" | "!=" | "==" | ":=" | "^=")), out)?;
        let _ = n;
        Some(())
    }

    /// The name's parts before `k`, with their dots: its first token.
    fn chain(&self, mut k: usize) -> usize {
        while k >= 2 && self.is(k - 1, Tk::Dot) && matches!(self.toks[k - 2].kind, Tk::Word | Tk::Quoted | Tk::Keyword) {
            k -= 2;
        }
        k
    }

    /// The name's token of the call the bracket `o` is of (its own, or that
    /// of its OVER, FILTER, WITHIN GROUP).
    fn called(&self, o: usize) -> usize {
        let mut k = o - 1;
        loop {
            let before = match self.up(k).as_str() {
                "OVER" | "FILTER" | "KEEP" => k,
                "GROUP" if k > 0 && self.up(k - 1) == "WITHIN" => k - 1,
                _ => return k,
            };
            let Some(open) = (0..before).rev().find(|&j| self.is(j, Tk::Open) && self.ends[j].is_some_and(|e| e.0 + 1 == before)).filter(|&j| j > 0) else { return k };
            k = open - 1;
        }
    }

    /// A call whose name ends at `k`: with its brackets, then with its
    /// WITHIN GROUP (…), FILTER (…), OVER (…).
    fn call(&self, k: usize, out: &mut Vec<Range<usize>>) -> bool {
        let Some((close, _)) = self.ends.get(k + 1).copied().flatten().filter(|_| self.is(k + 1, Tk::Open)) else { return false };
        let t = &self.toks[k];
        let named = match t.kind {
            Tk::Word | Tk::Quoted => !matches!(self.up(k).as_str(), "IN" | "OVER" | "FILTER" | "VALUES"),
            Tk::Keyword => {
                t.end == self.toks[k + 1].start
                    && !matches!(
                        self.up(k).as_str(),
                        "IN" | "AND" | "OR" | "NOT" | "AS" | "ON" | "BY" | "IS" | "IF" | "FROM" | "JOIN" | "USING" | "WHERE" | "HAVING" | "SELECT" | "DISTINCT" | "VALUES" | "EXISTS" | "SOME" | "UNION" | "EXCEPT" | "INTERSECT" | "MINUS" | "THEN" | "ELSE" | "WHEN" | "CASE" | "OVER" | "FILTER" | "GROUP" | "RETURN" | "LIKE" | "BETWEEN" | "LATERAL"
                    )
            }
            _ => false,
        };
        if !named {
            return false;
        }
        let a = self.toks[self.chain(k)].start;
        out.push(a..self.toks[close].end);
        let mut e = close;
        loop {
            let o = match self.up(e + 1).as_str() {
                "OVER" | "FILTER" | "KEEP" => e + 2,
                "WITHIN" if self.up(e + 2) == "GROUP" => e + 3,
                _ => break,
            };
            e = match self.ends.get(o).copied().flatten() {
                Some((c, _)) if self.is(o, Tk::Open) => c,
                // (OVER w)
                _ if self.is(o, Tk::Word) && self.up(o - 1) == "OVER" => o,
                _ => break,
            };
            out.push(a..self.toks[e].end);
        }
        true
    }

    /// The name the pick is in with its dots, and its call.
    fn names(&self, out: &mut Vec<Range<usize>>) {
        for (k, t) in self.toks.iter().enumerate() {
            if t.start > self.sel.end {
                break;
            }
            if t.end < self.sel.start || !matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword | Tk::Dot) {
                continue;
            }
            let a = self.chain(if t.kind == Tk::Dot { k.saturating_sub(1) } else { k });
            let mut z = k;
            loop {
                let dot = if self.is(z, Tk::Dot) { z } else { z + 1 };
                if !self.is(dot, Tk::Dot) || !self.toks.get(dot + 1).is_some_and(|t| matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword) || t.text(self.src) == "*") {
                    break;
                }
                z = dot + 1;
            }
            if a < z {
                out.push(self.toks[a].start..self.toks[z].end);
            }
            self.call(z, out);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each step from the place of `|`, till all's picked.
    fn steps(src: &str, d: Dialect) -> Vec<String> {
        let at = src.find('|').unwrap();
        let src = src.replacen('|', "", 1);
        let mut sel = at..at;
        let mut v = Vec::new();
        while let Some(r) = grow(&src, sel.clone(), d, true) {
            assert!(holds(&r, &sel) && r.len() > sel.len());
            v.push(src[r.clone()].to_string());
            sel = r;
        }
        assert_eq!(sel, 0..src.len());
        v
    }

    #[test]
    fn by_meaning() {
        let pg = Dialect::Postgres;
        assert_eq!(
            steps("select c.name, sum(o.to|tal) as t from c;\nselect 1", pg),
            ["total", "o.total", "sum(o.total)", "sum(o.total) as t", "c.name, sum(o.total) as t", "select c.name, sum(o.total) as t", "select c.name, sum(o.total) as t from c", "select c.name, sum(o.total) as t from c;\nselect 1"]
        );
        assert_eq!(
            steps("select * from a where x = 1 and (y betw|een 2 and 3 or z in (4, 5)) order by 1", pg),
            [
                "between",
                "y between 2 and 3",
                "y between 2 and 3 or z in (4, 5)",
                "(y between 2 and 3 or z in (4, 5))",
                "x = 1 and (y between 2 and 3 or z in (4, 5))",
                "where x = 1 and (y between 2 and 3 or z in (4, 5))",
                "select * from a where x = 1 and (y between 2 and 3 or z in (4, 5)) order by 1"
            ]
        );
        assert_eq!(
            steps("select 1 from customers c left join orders o on o.id| = c.id and o.x > 0 join z using (id)", pg)[..],
            [
                "id",
                "o.id",
                "o.id = c.id",
                "o.id = c.id and o.x > 0",
                "orders o on o.id = c.id and o.x > 0",
                "left join orders o on o.id = c.id and o.x > 0",
                "customers c left join orders o on o.id = c.id and o.x > 0 join z using (id)",
                "from customers c left join orders o on o.id = c.id and o.x > 0 join z using (id)",
                "select 1 from customers c left join orders o on o.id = c.id and o.x > 0 join z using (id)"
            ]
        );
    }

    #[test]
    fn queries_in_queries() {
        let pg = Dialect::Postgres;
        assert_eq!(
            steps("with a as (select |1 union all select 2), b as (select 3) select * from a, b", pg),
            [
                "1",
                "select 1",
                "select 1 union all select 2",
                "(select 1 union all select 2)",
                "a as (select 1 union all select 2)",
                "a as (select 1 union all select 2), b as (select 3)",
                "with a as (select 1 union all select 2), b as (select 3)",
                "with a as (select 1 union all select 2), b as (select 3) select * from a, b"
            ]
        );
        assert_eq!(
            steps("select row_number() over (partition by a|, b order by c) rn, d from t", pg),
            [
                "a",
                "a, b",
                "partition by a, b",
                "partition by a, b order by c",
                "(partition by a, b order by c)",
                "row_number() over (partition by a, b order by c)",
                "row_number() over (partition by a, b order by c) rn",
                "row_number() over (partition by a, b order by c) rn, d",
                "select row_number() over (partition by a, b order by c) rn, d",
                "select row_number() over (partition by a, b order by c) rn, d from t"
            ]
        );
        assert_eq!(steps("select case when a > 1 then 'x' when b| then 2 else 3 end v from t", pg)[..4], ["b", "when b", "when b then 2", "case when a > 1 then 'x' when b then 2 else 3 end"]);
    }

    #[test]
    fn strings_comments_names() {
        let pg = Dialect::Postgres;
        assert_eq!(steps("select 'привет, ми|р', 2", pg)[..4], ["мир", "привет, мир", "'привет, мир'", "'привет, мир', 2"]);
        assert_eq!(steps("select \"My C|ol\" from t", pg)[..3], ["My Col", "\"My Col\"", "select \"My Col\""]);
        assert_eq!(steps("-- раз дв|а\n-- три\nselect 1", pg), ["два", "раз два", "-- раз два", "-- раз два\n-- три", "-- раз два\n-- три\nselect 1"]);
        assert_eq!(steps("select q'[a b|c]' from dual", Dialect::Oracle)[..3], ["bc", "a bc", "q'[a bc]'"]);
        // A function's body, SQL in a string.
        assert_eq!(steps("create function f() returns int as $$ begin return g(1|); end $$ language plpgsql", pg)[..5], ["1", "g(1)", "return g(1)", "return g(1);", "begin return g(1); end"]);
        assert_eq!(steps("begin execute immediate 'select a from t where b| = 1'; end;", Dialect::Oracle)[..4], ["b", "b = 1", "where b = 1", "select a from t where b = 1"]);
    }

    #[test]
    fn other_statements() {
        let pg = Dialect::Postgres;
        assert_eq!(steps("insert into t (a, b|) select x from z", pg), ["b", "a, b", "t (a, b)", "insert into t (a, b)", "insert into t (a, b) select x from z"]);
        assert_eq!(steps("insert into t values (1, 2|), (3, 4)", pg)[..5], ["2", "1, 2", "(1, 2)", "(1, 2), (3, 4)", "values (1, 2), (3, 4)"]);
        assert_eq!(steps("update t set a = a| + 1, b = 2 where c", pg), ["a", "a + 1", "a = a + 1", "a = a + 1, b = 2", "set a = a + 1, b = 2", "update t set a = a + 1, b = 2 where c"]);
        assert_eq!(
            steps("merge into t using s on (t.id = s.id) when matched then update set a = s.|b when not matched then insert (a) values (s.a);", Dialect::Oracle)[..6],
            ["b", "s.b", "a = s.b", "set a = s.b", "update set a = s.b", "when matched then update set a = s.b"]
        );
        assert_eq!(
            steps("select sum(x) filter (where y > |0) over (order by z) from t", pg)[..6],
            ["0", "y > 0", "where y > 0", "(where y > 0)", "sum(x) filter (where y > 0)", "sum(x) filter (where y > 0) over (order by z)"]
        );
        let v = steps("create or replace procedure p(a int) is\n  v int;\nbegin\n  select max(id) into v from t whe|re id = a;\nend p;\n/\nselect 1 from dual;", Dialect::Oracle);
        assert_eq!(v[..4], ["where", "where id = a", "select max(id) into v from t where id = a", "select max(id) into v from t where id = a;"]);
        assert!(v[v.len() - 2].ends_with("end p;"), "{v:#?}");
    }

    #[test]
    fn blocks() {
        assert_eq!(
            steps("begin\n  if a then\n    x := f(b|);\n    y := 1;\n  end if;\n  z;\nend;\n/", Dialect::Oracle)[..7],
            ["b", "f(b)", "x := f(b)", "x := f(b);\n    y := 1;", "if a then\n    x := f(b);\n    y := 1;\n  end if", "if a then\n    x := f(b);\n    y := 1;\n  end if;\n  z;", "begin\n  if a then\n    x := f(b);\n    y := 1;\n  end if;\n  z;\nend"]
        );
        let v = steps("begin\n  for r in (select 1 from dual) loop\n    p(r.|x);\n  end loop;\nend;", Dialect::Oracle);
        assert!(v.contains(&"for r in (select 1 from dual) loop\n    p(r.x);\n  end loop".to_string()), "{v:#?}");
    }

    /// From every place, whole or cut short, it ends with all picked.
    #[test]
    fn every_place_ends() {
        for q in [
            "insert into t (a, b) values (1, 'ё'), (2, $$x$$); update t set a = 1, b = 'q''' where c = 2 returning *",
            "select extract(year from d), count(*) filter (where x is not distinct from 1) over w from a, b window w as (order by 1) limit 5",
            "create or replace package body p is\n function f return int is begin case when a then b; end case; while x loop null; end loop; exception when others then raise; end f;\nend p;\n/\nselect 1 from dual",
            "/* ё */ select ((1), [2, 3][1] -- ё\n)) end end if loop ( case",
        ] {
            for d in [Dialect::Postgres, Dialect::Oracle, Dialect::MySql, Dialect::ClickHouse, Dialect::Sqlite] {
                for p in (0..=q.len()).filter(|&p| q.is_char_boundary(p)) {
                    for s in [q, &q[..p]] {
                        let mut sel = p..p;
                        let mut n = 0;
                        while let Some(r) = grow(s, sel.clone(), d, true) {
                            assert!(s.get(r.clone()).is_some() && holds(&r, &sel) && r.len() > sel.len(), "{s} {sel:?} {r:?}");
                            sel = r;
                            n += 1;
                        }
                        assert!(sel == (0..s.len()) && n < 40);
                    }
                }
            }
        }
    }
}
