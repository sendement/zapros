//! Quick actions on the query at the caret (Ctrl+.): `*` into its columns,
//! GROUP BY completed, names for expressions, a subquery or the whole query
//! into a CTE, a JOIN's missing condition. Each is a set of edits ready
//! to be made.

use std::ops::Range;

use super::Dialect;
use super::complete::{self, alias_text, close_of, ident_text};
use super::lex::{self, Tk, Tok};
use crate::db::{Constraint, Relation};
use crate::i18n::t;

#[derive(Clone, Debug, PartialEq)]
pub struct Fix {
    pub title: String,
    /// Replacements in the text, apart from each other. (None: the bytes
    /// the object has in the database are looked at instead.)
    pub edits: Vec<(Range<usize>, String)>,
    /// Picked once it's done: this word of the edit put in (its number,
    /// the range in it).
    pub pick: Option<(usize, Range<usize>)>,
    /// Offered by itself (the lamp); else only when asked for.
    pub lit: bool,
}

impl Fix {
    /// The text with it done, and where the caret (or a pick) goes.
    pub fn apply(&self, src: &str) -> (String, Range<usize>) {
        let mut order: Vec<usize> = (0..self.edits.len()).collect();
        order.sort_by_key(|&i| self.edits[i].0.start);
        let mut out = String::with_capacity(src.len() + 64);
        let mut from = 0;
        let mut at = 0..0;
        for i in order {
            let (r, with) = &self.edits[i];
            out.push_str(&src[from..r.start]);
            match &self.pick {
                Some((k, p)) if *k == i => at = out.len() + p.start..out.len() + p.end,
                None => at = out.len() + with.len()..out.len() + with.len(),
                _ => {}
            }
            out.push_str(with);
            from = r.end;
        }
        out.push_str(&src[from..]);
        (out, at)
    }
}

pub(super) const AGGS: &[&str] = &[
    "COUNT", "SUM", "AVG", "MIN", "MAX", "ARRAY_AGG", "STRING_AGG", "LISTAGG", "GROUP_CONCAT", "JSON_AGG", "JSONB_AGG", "JSON_ARRAYAGG", "JSON_OBJECTAGG", "XMLAGG", "BOOL_AND", "BOOL_OR", "EVERY", "MEDIAN", "STDDEV", "STDDEV_POP", "STDDEV_SAMP", "VARIANCE", "VAR_POP", "VAR_SAMP", "CORR",
    "PERCENTILE_CONT", "PERCENTILE_DISC", "MODE", "COLLECT", "WM_CONCAT", "TOTAL", "UNIQ", "UNIQEXACT", "UNIQCOMBINED", "UNIQHLL12", "COUNTIF", "SUMIF", "AVGIF", "MINIF", "MAXIF", "ARGMAX", "ARGMIN", "ANY", "ANYLAST", "ANY_VALUE", "GROUPARRAY", "GROUPUNIQARRAY", "QUANTILE", "QUANTILES", "TOPK", "SUMMAP",
];

/// A query: from its SELECT to its end (its tokens).
struct Query {
    sel: usize,
    end: usize,
    /// The SELECT list's items.
    items: Vec<Range<usize>>,
    from: Option<usize>,
    /// The clause words at its level, in order.
    clauses: Vec<(&'static str, usize)>,
    /// The bracket it's in.
    open: Option<usize>,
}

struct Text<'a> {
    src: &'a str,
    toks: Vec<Tok>,
    d: Dialect,
}

impl Text<'_> {
    fn up(&self, k: usize) -> String {
        self.toks.get(k).filter(|t| matches!(t.kind, Tk::Keyword | Tk::Word)).map(|t| t.text(self.src).to_ascii_uppercase()).unwrap_or_default()
    }

    fn is(&self, k: usize, kind: Tk) -> bool {
        self.toks.get(k).is_some_and(|t| t.kind == kind)
    }

    fn text(&self, r: &Range<usize>) -> &str {
        if r.is_empty() { "" } else { &self.src[self.toks[r.start].start..self.toks[r.end - 1].end] }
    }

    /// The brackets open at byte `at`, the innermost first.
    fn around(&self, at: usize) -> Vec<usize> {
        let mut open = Vec::new();
        for (k, t) in self.toks.iter().enumerate() {
            if t.start >= at {
                break;
            }
            match t.kind {
                Tk::Open => open.push(k),
                Tk::Close if t.end <= at => {
                    open.pop();
                }
                _ => {}
            }
        }
        open.reverse();
        open
    }

    /// The query `at` is in, inside the bracket `open` (None: not in any).
    fn query(&self, open: Option<usize>, at: usize) -> Option<Query> {
        let first = open.map_or(0, |o| o + 1);
        let last = open.map_or(self.toks.len(), |o| close_of(&self.toks, o).unwrap_or(self.toks.len()));
        // Its level's own tokens.
        let mut level = Vec::new();
        let mut depth = 0;
        for k in first..last {
            match self.toks[k].kind {
                Tk::Open => {
                    if depth == 0 {
                        level.push(k);
                    }
                    depth += 1;
                }
                Tk::Close => depth -= 1,
                _ if depth == 0 => level.push(k),
                _ => {}
            }
        }
        let parts = |k: usize| self.is(k, Tk::Semi) || matches!(self.up(k).as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS");
        // The last SELECT before it (in "WITH …": the first after).
        let sel = level.iter().copied().filter(|&k| self.up(k) == "SELECT" && self.toks[k].start <= at).last().or_else(|| level.iter().copied().find(|&k| self.up(k) == "SELECT" && self.up(first) == "WITH"))?;
        let end = level.iter().copied().find(|&k| k > sel && parts(k)).unwrap_or(last);
        if end > sel && self.toks.get(end).is_some_and(|t| t.kind == Tk::Semi && t.end <= at) {
            return None;
        }
        let mut clauses: Vec<(&'static str, usize)> = Vec::new();
        let mut from = None;
        for &k in level.iter().filter(|&&k| k > sel && k < end) {
            let next = self.up(k + 1);
            let c = match self.up(k).as_str() {
                "FROM" if from.is_none() => "FROM",
                "INTO" if from.is_none() => "INTO",
                "BULK" if next == "COLLECT" => "INTO",
                _ if from.is_none() && clauses.is_empty() && !matches!(self.up(k).as_str(), "WHERE" | "GROUP" | "ORDER" | "LIMIT" | "HAVING") => continue,
                "WHERE" => "WHERE",
                "PREWHERE" => "WHERE",
                "GROUP" if next == "BY" => "GROUP",
                "ORDER" if next == "BY" => "ORDER",
                "HAVING" => "HAVING",
                "LIMIT" => "LIMIT",
                "QUALIFY" => "QUALIFY",
                "SETTINGS" if self.d == Dialect::ClickHouse => "SETTINGS",
                "OFFSET" if from.is_some() => "OFFSET",
                "FETCH" if matches!(next.as_str(), "FIRST" | "NEXT") => "FETCH",
                "FOR" if matches!(next.as_str(), "UPDATE" | "SHARE" | "NO" | "KEY") => "FOR",
                "CONNECT" if next == "BY" => "CONNECT",
                "START" if next == "WITH" => "START",
                "WINDOW" if self.up(k + 2) == "AS" => "WINDOW",
                _ => continue,
            };
            if c == "FROM" {
                from = Some(k);
            }
            clauses.push((c, k));
        }
        // The list, by its commas.
        let mut a = sel + 1;
        if matches!(self.up(a).as_str(), "DISTINCT" | "ALL" | "UNIQUE" | "DISTINCTROW") {
            a += 1;
            if self.up(a) == "ON" && self.is(a + 1, Tk::Open) {
                a = close_of(&self.toks, a + 1)? + 1;
            }
        }
        let stop = clauses.first().map_or(end, |c| c.1);
        let mut items = Vec::new();
        let list = a;
        for &k in level.iter().filter(|&&k| k >= list && k < stop && self.is(k, Tk::Comma)) {
            items.push(a..k);
            a = k + 1;
        }
        if a < stop {
            items.push(a..stop);
        }
        items.retain(|r| r.start < r.end);
        Some(Query { sel, end, items, from, clauses, open })
    }

    /// An item's expression and the name given to it.
    fn named(&self, r: &Range<usize>) -> (Range<usize>, Option<String>) {
        let (a, l) = (r.start, r.end - 1);
        if l > a + 1 && self.up(l - 1) == "AS" {
            return (a..l - 1, ident_text(self.src, &self.toks[l]));
        }
        let before = |k: usize| matches!(self.toks[k].kind, Tk::Word | Tk::Quoted | Tk::Close | Tk::Number | Tk::Str | Tk::Param) || self.up(k) == "END" || self.up(k) == "NULL";
        if l > a && matches!(self.toks[l].kind, Tk::Word | Tk::Quoted) && before(l - 1) {
            return (a..l, ident_text(self.src, &self.toks[l]));
        }
        (r.clone(), None)
    }

    /// Just a column: `a`, `t.a`, `s.t.a`.
    fn is_column(&self, r: &Range<usize>) -> bool {
        r.clone().enumerate().all(|(i, k)| if i % 2 == 0 { ident_text(self.src, &self.toks[k]).is_some() } else { self.is(k, Tk::Dot) }) && r.len() % 2 == 1 && !matches!(self.up(r.start).as_str(), "NULL" | "TRUE" | "FALSE" | "SYSDATE" | "SYSTIMESTAMP" | "CURRENT_DATE" | "CURRENT_TIMESTAMP" | "CURRENT_TIME" | "ROWNUM")
    }

    fn is_star(&self, r: &Range<usize>) -> bool {
        self.toks[r.end - 1].text(self.src) == "*" && (r.len() == 1 || self.is(r.end - 2, Tk::Dot))
    }

    /// (An aggregate in it, a window function, a subquery, a column's name.)
    fn holds(&self, r: &Range<usize>) -> (bool, bool, bool, bool) {
        let (mut agg, mut window, mut sub, mut name) = (false, false, false, false);
        let mut k = r.start;
        while k < r.end {
            let w = self.up(k);
            // (A subquery's own aggregates and columns aren't this one's.)
            if self.is(k, Tk::Open) && matches!(self.up(k + 1).as_str(), "SELECT" | "WITH") {
                sub = true;
                k = close_of(&self.toks, k).map_or(r.end, |c| c + 1);
                continue;
            }
            window |= w == "OVER";
            if self.is(k + 1, Tk::Open) && k + 1 < r.end {
                if AGGS.contains(&w.as_str()) {
                    let mut e = close_of(&self.toks, k + 1).map_or(r.end, |c| c + 1);
                    if self.up(e) == "WITHIN" || self.up(e) == "FILTER" {
                        let o = (e..r.end).find(|&j| self.is(j, Tk::Open));
                        e = o.and_then(|o| close_of(&self.toks, o)).map_or(r.end, |c| c + 1);
                    }
                    agg |= self.up(e) != "OVER";
                }
            } else {
                name |= matches!(self.toks[k].kind, Tk::Word | Tk::Quoted);
            }
            k += 1;
        }
        (agg, window, sub, name)
    }

    /// An expression to compare by: no spaces, no case outside quotes.
    fn norm(&self, r: &Range<usize>) -> String {
        r.clone().map(|k| if matches!(self.toks[k].kind, Tk::Str | Tk::Quoted) { self.toks[k].text(self.src).to_string() } else { self.toks[k].text(self.src).to_lowercase() }).collect::<Vec<_>>().join(" ")
    }

    /// A keyword as the query writes its own.
    fn kw(&self, q: &Query, w: &str) -> String {
        if self.toks[q.sel].text(self.src).starts_with(char::is_uppercase) { w.to_uppercase() } else { w.to_lowercase() }
    }

    fn line_start(&self, at: usize) -> usize {
        self.src[..at].rfind('\n').map_or(0, |i| i + 1)
    }

    /// How far in its line a token is.
    fn col(&self, k: usize) -> usize {
        let at = self.toks[k].start;
        self.src[self.line_start(at)..at].chars().count()
    }

    fn leads_line(&self, k: usize) -> bool {
        let at = self.toks[k].start;
        self.src[self.line_start(at)..at].trim().is_empty()
    }
}

/// What can be done at the caret (or with the pick) `sel` of the text.
pub fn fixes(src: &str, sel: Range<usize>, d: Dialect, rels: &[Relation], lent: &[Relation], keys: &[Constraint], blank_lines: bool) -> Vec<Fix> {
    let mut out = encoding(src, &sel);
    out.extend(query_fixes(src, sel, d, rels, lent, keys, blank_lines));
    out
}

/// Letters lost ("�"): the object's bytes in the database looked at.
pub fn bytes(src: &str, sel: &Range<usize>) -> Fix {
    let lost: Vec<_> = super::garble::find(src).into_iter().filter(|g| g.fixed.is_none()).collect();
    let here = lost.iter().any(|g| g.range.start <= sel.end && sel.start <= g.range.end);
    // (In the other part of a package maybe: offered all the same.)
    let title = match lost.len() {
        0 => t("Проверить байты в базе", "Check the bytes in the database").to_string(),
        n => format!("{} ({n})", t("Проверить байты в базе", "Check the bytes in the database")),
    };
    Fix { title, edits: Vec::new(), pick: None, lit: here }
}

/// Text read in the wrong encoding: the stretch at the caret read back,
/// and all of them.
fn encoding(src: &str, sel: &Range<usize>) -> Vec<Fix> {
    let found: Vec<_> = super::garble::find(src).into_iter().filter(|g| g.fixed.is_some()).collect();
    let mut out = Vec::new();
    let here = found.iter().find(|g| g.range.start <= sel.end && sel.start <= g.range.end);
    if let Some(g) = here {
        let f = g.fixed.clone().unwrap();
        let short: String = if f.chars().count() > 40 { f.chars().take(40).chain(['…']).collect() } else { f.clone() };
        out.push(Fix { title: format!("{}: «{short}»", t("Восстановить текст", "Read the text back")), edits: vec![(g.range.clone(), f)], pick: None, lit: true });
    }
    if found.len() > 1 || here.is_none() && !found.is_empty() {
        let edits = found.iter().map(|g| (g.range.clone(), g.fixed.clone().unwrap())).collect();
        out.push(Fix { title: format!("{} ({})", t("Восстановить кодировку во всём тексте", "Fix the encoding in all the text"), found.len()), edits, pick: Some((0, 0..0)), lit: here.is_some() });
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn query_fixes(src: &str, sel: Range<usize>, d: Dialect, rels: &[Relation], lent: &[Relation], keys: &[Constraint], blank_lines: bool) -> Vec<Fix> {
    let mut out = Vec::new();
    let Some(stmt) = super::statement_at(src, sel.start, d, blank_lines) else { return out };
    if sel.end > stmt.end + 1 {
        return out;
    }
    let text = &src[stmt.clone()];
    let tx = Text { src: text, toks: lex::lex(text, d).into_iter().filter(|t| !t.trivia()).collect(), d };
    if tx.toks.iter().any(|t| t.open) {
        return out;
    }
    let picked = sel.start < sel.end;
    let at = sel.start.saturating_sub(stmt.start).min(text.len());
    // A bracket right at the caret counts as around it.
    let mut opens: Vec<Option<usize>> = tx.around(at).into_iter().map(Some).collect();
    if let Some(k) = tx.toks.iter().position(|t| t.kind == Tk::Open && t.start == at) {
        opens.insert(0, Some(k));
    }
    opens.push(None);
    let Some(q) = opens.iter().find_map(|&o| tx.query(o, at)) else { return out };
    star(&tx, &q, at, rels, lent, &mut out);
    group_by(&tx, &q, &mut out);
    join_on(&tx, &q, at, rels, lent, keys, &mut out);
    tie(&tx, &q, rels, lent, keys, &mut out);
    names(&tx, &q, at, &mut out);
    to_cte(&tx, &opens, at, (picked).then(|| sel.start - stmt.start..(sel.end - stmt.start).min(text.len())), &mut out);
    for f in &mut out {
        for (r, _) in &mut f.edits {
            *r = r.start + stmt.start..r.end + stmt.start;
        }
    }
    // (What offers itself first.)
    out.sort_by_key(|f| !f.lit);
    out
}

fn star(tx: &Text, q: &Query, at: usize, rels: &[Relation], lent: &[Relation], out: &mut Vec<Fix>) {
    let stars: Vec<&Range<usize>> = q.items.iter().filter(|r| tx.is_star(r)).collect();
    let here = |r: &Range<usize>| tx.toks[r.start].start <= at && at <= tx.toks[r.end - 1].end;
    let Some(r) = stars.iter().find(|r| here(r)).or(stars.first()) else { return };
    let Some((range, cols, qualify)) = complete::star_at(tx.src, tx.toks[r.end - 1].start, tx.d, rels, lent) else { return };
    let names: Vec<String> = cols.iter().map(|(c, _, t)| if qualify { format!("{}.{c}", alias_text(t, tx.d)) } else { c.clone() }).collect();
    let one = names.join(", ");
    let with = if one.chars().count() <= 80 {
        one
    } else {
        // One a line, under the first.
        let pad = tx.src[tx.line_start(range.start)..range.start].chars().count();
        names.join(&format!(",\n{}", " ".repeat(pad)))
    };
    out.push(Fix { title: format!("{} ({})", t("Раскрыть * в колонки", "Expand * into columns"), names.len()), edits: vec![(range, with)], pick: None, lit: here(r) });
}

fn group_by(tx: &Text, q: &Query, out: &mut Vec<Fix>) {
    if q.from.is_none() || q.items.iter().any(|r| tx.is_star(r)) {
        return;
    }
    let group = q.clauses.iter().position(|c| c.0 == "GROUP");
    let items: Vec<(Range<usize>, Option<String>)> = q.items.iter().map(|r| tx.named(r)).collect();
    if group.is_none() && !items.iter().any(|(r, _)| tx.holds(r).0) {
        return;
    }
    // What it's grouped by already: expressions, names given, numbers.
    let mut have: Vec<Range<usize>> = Vec::new();
    if let Some(g) = group {
        let a = q.clauses[g].1 + 2;
        let b = q.clauses.get(g + 1).map_or(q.end, |c| c.1);
        let (mut from, mut depth) = (a, 0);
        for k in a..b {
            match tx.toks[k].kind {
                Tk::Open => depth += 1,
                Tk::Close => depth -= 1,
                Tk::Comma if depth == 0 => {
                    have.push(from..k);
                    from = k + 1;
                }
                _ => {}
            }
        }
        have.push(from..b);
        have.retain(|r| !r.is_empty());
        if (a..b).any(|k| matches!(tx.up(k).as_str(), "ALL" | "ROLLUP" | "CUBE" | "GROUPING" | "SETS" | "WITH")) {
            return;
        }
    }
    let last = |r: &Range<usize>| tx.is_column(r).then(|| ident_text(tx.src, &tx.toks[r.end - 1]).unwrap_or_default().to_lowercase());
    let grouped = |n: usize, r: &Range<usize>, name: &Option<String>| {
        have.iter().any(|h| {
            tx.norm(h) == tx.norm(r)
                || tx.text(h) == (n + 1).to_string()
                || h.len() == 1 && name.as_ref().is_some_and(|x| last(h) == Some(x.to_lowercase()))
                // ("status" and "o.status": the same, one of them without its table.)
                || (h.len() == 1 || r.len() == 1) && last(h).is_some() && last(h) == last(r)
        })
    };
    let mut miss: Vec<String> = Vec::new();
    for (n, (r, name)) in items.iter().enumerate() {
        let (agg, window, sub, has) = tx.holds(r);
        if agg || window || sub || !has || grouped(n, r, name) {
            continue;
        }
        let e = tx.text(r).to_string();
        if !miss.contains(&e) {
            miss.push(e);
        }
    }
    if miss.is_empty() {
        return;
    }
    let list = miss.join(", ");
    let short = if list.chars().count() > 50 { format!("{}…", list.chars().take(49).collect::<String>()) } else { list.clone() };
    let short = short.split_whitespace().collect::<Vec<_>>().join(" ");
    if let (Some(_), Some(h)) = (group, have.last()) {
        let e = tx.toks[h.end - 1].end;
        out.push(Fix { title: format!("{}: {short}", t("Дописать в GROUP BY", "Add to GROUP BY")), edits: vec![(e..e, format!(", {list}"))], pick: None, lit: true });
        return;
    }
    if group.is_some() {
        return;
    }
    // Before HAVING, ORDER BY and the rest; on a line of its own when the
    // query is over several, set as its other clauses are.
    let next = q.clauses.iter().find(|c| matches!(c.0, "HAVING" | "ORDER" | "LIMIT" | "OFFSET" | "FETCH" | "FOR" | "QUALIFY" | "SETTINGS" | "WINDOW")).map_or(q.end, |c| c.1);
    let e = tx.toks[next - 1].end;
    let from = q.from.unwrap();
    let words = format!("{} {list}", tx.kw(q, "GROUP BY"));
    let with = if tx.leads_line(from) && from > q.sel {
        // (Right-aligned clauses, "  from" / " where": GROUP one in.)
        let pad = if tx.col(from) == tx.col(q.sel) + 2 { tx.col(q.sel) + 1 } else { tx.col(from) };
        format!("\n{}{words}", " ".repeat(pad))
    } else {
        format!(" {words}")
    };
    out.push(Fix { title: format!("{} {short}", t("Дописать GROUP BY", "Add GROUP BY")), edits: vec![(e..e, with)], pick: None, lit: true });
}

fn join_on(tx: &Text, q: &Query, at: usize, rels: &[Relation], lent: &[Relation], keys: &[Constraint], out: &mut Vec<Fix>) {
    let Some(from) = q.from else { return };
    let stop = q.clauses.iter().find(|c| c.1 > from).map_or(q.end, |c| c.1);
    let mut depth = 0;
    let mut level = Vec::new();
    for k in from..stop {
        match tx.toks[k].kind {
            Tk::Open => {
                if depth == 0 {
                    level.push(k);
                }
                depth += 1;
            }
            Tk::Close => {
                depth -= 1;
                if depth == 0 {
                    level.push(k);
                }
            }
            _ if depth == 0 => level.push(k),
            _ => {}
        }
    }
    let joins: Vec<usize> = level.iter().copied().filter(|&k| tx.up(k) == "JOIN").collect();
    // (a JOIN b JOIN c ON … ON …: conditions after both; left alone.)
    let conds = level.iter().filter(|&&k| matches!(tx.up(k).as_str(), "ON" | "USING")).count();
    let free = joins.iter().filter(|&&j| matches!(tx.up(j - 1).as_str(), "CROSS" | "NATURAL" | "ARRAY" | "PASTE")).count();
    if conds + free >= joins.len() {
        return;
    }
    let mut made: Vec<Fix> = Vec::new();
    for (i, &j) in joins.iter().enumerate() {
        if matches!(tx.up(j - 1).as_str(), "CROSS" | "NATURAL" | "ARRAY" | "PASTE") || tx.up(j + 1) == "LATERAL" {
            continue;
        }
        let side = |k: usize| matches!(tx.up(k).as_str(), "LEFT" | "RIGHT" | "FULL" | "INNER" | "OUTER" | "CROSS" | "NATURAL" | "ANY" | "ASOF" | "SEMI" | "ANTI" | "GLOBAL");
        let mut end = joins.get(i + 1).copied().unwrap_or(stop);
        while end > j + 1 && side(end - 1) {
            end -= 1;
        }
        if end <= j + 1 || level.iter().any(|&k| k > j && k < end && (matches!(tx.up(k).as_str(), "ON" | "USING") || tx.is(k, Tk::Comma))) {
            continue;
        }
        let e = tx.toks[end - 1].end;
        // The condition hints would give right there.
        let on = tx.kw(q, " ON ");
        let before = format!("{}{on}", &tx.src[..e]);
        let db = complete::Db { keys, ..complete::NO_DB };
        let Some(h) = complete::hints(&before, before.len(), tx.d, rels, lent, &[], db, super::Case::AsIs, true, false) else { continue };
        let Some(it) = h.items.iter().find(|i| i.kind == complete::Kind::Join) else { continue };
        let here = tx.toks[j].start <= at && at <= e + 1;
        let cond = it.insert.replace("$0", "");
        made.push(Fix { title: format!("{} {}", t("Дописать условие: ON", "Add the condition: ON"), cond), edits: vec![(e..e, format!("{on}{cond}"))], pick: None, lit: here });
    }
    if let [one] = made.as_mut_slice() {
        one.lit = true;
    }
    out.extend(made);
}

/// FROM a, b with nothing to tie them: the condition by their keys into
/// WHERE, or CROSS JOIN said outright.
fn tie(tx: &Text, q: &Query, rels: &[Relation], lent: &[Relation], keys: &[Constraint], out: &mut Vec<Fix>) {
    // (Only the tables it names: there may be tens of thousands.)
    let named: std::collections::HashSet<String> = tx.toks.iter().filter_map(|k| ident_text(tx.src, k)).map(|n| n.to_lowercase()).collect();
    let all: Vec<Relation> = rels.iter().chain(lent).filter(|r| named.contains(&r.name.to_lowercase())).cloned().collect();
    let known = super::check::Known::new(&all);
    for l in super::cross::loose(tx.src, &tx.toks, Some(&known)).into_iter().filter(|l| l.select == q.sel) {
        // The condition hints would give were it joined to one of the others.
        let db = complete::Db { keys, ..complete::NO_DB };
        let cond = l.others.iter().find_map(|o| {
            let before = format!("SELECT 1 FROM {} JOIN {} ON ", tx.text(o), tx.text(&l.at));
            let h = complete::hints(&before, before.len(), tx.d, rels, lent, &[], db, super::Case::AsIs, true, false)?;
            h.items.iter().find(|i| i.kind == complete::Kind::Join).map(|i| i.insert.replace("$0", ""))
        });
        if let Some(cond) = cond {
            let and = tx.kw(q, " AND ");
            let mut edits = Vec::new();
            if let Some(w) = l.wher {
                let end = q.clauses.iter().find(|c| c.1 > w).map_or(q.end, |c| c.1);
                let (a, b) = (tx.toks[w].end, tx.toks[end - 1].end);
                if end == w + 1 {
                    edits.push((a..a, format!(" {cond}")));
                } else {
                    // (… OR …: in brackets.)
                    let or = (w + 1..end).any(|k| tx.up(k) == "OR");
                    edits.push((a..a, format!(" {cond}{and}{}", if or { "(" } else { "" })));
                    let s = tx.toks[w + 1].start;
                    edits[0].0 = a..s;
                    if or {
                        edits.push((b..b, ")".into()));
                    }
                }
            } else {
                let e = tx.toks[l.from_end - 1].end;
                let from = q.from.unwrap_or(q.sel);
                let words = format!("{} {cond}", tx.kw(q, "WHERE"));
                let with = if tx.leads_line(from) && from > q.sel {
                    let pad = if tx.col(from) == tx.col(q.sel) + 2 { tx.col(q.sel) + 1 } else { tx.col(from) };
                    format!("\n{}{words}", " ".repeat(pad))
                } else {
                    format!(" {words}")
                };
                edits.push((e..e, with));
            }
            out.push(Fix { title: format!("{}: {cond}", t("Связать таблицы условием", "Tie the tables by a condition")), edits, pick: None, lit: true });
        }
        let c = &tx.toks[l.comma];
        out.push(Fix { title: format!("{} {}", t("Так и задумано: CROSS JOIN", "Meant so: CROSS JOIN"), l.name), edits: vec![(c.start..c.end, tx.kw(q, " CROSS JOIN"))], pick: None, lit: false });
    }
}

/// A name for an expression: sum_total, cnt, …
fn name_for(tx: &Text, r: &Range<usize>) -> String {
    let col = |r: Range<usize>| {
        // The first name that isn't a table's or a function's.
        r.clone().find(|&k| matches!(tx.toks[k].kind, Tk::Word | Tk::Quoted) && !tx.is(k + 1, Tk::Dot) && !tx.is(k + 1, Tk::Open)).and_then(|k| ident_text(tx.src, &tx.toks[k])).map(|s| s.to_lowercase())
    };
    let clean = |s: String| s.chars().map(|c| if c.is_alphanumeric() || c == '_' { c } else { '_' }).collect::<String>();
    if tx.up(r.start) == "CASE" {
        return "case_value".into();
    }
    let f = tx.up(r.start);
    if tx.is(r.start + 1, Tk::Open) && close_of(&tx.toks, r.start + 1) == Some(r.end - 1) {
        let inside = r.start + 2..r.end - 1;
        let c = col(inside.clone());
        return match (f.as_str(), c) {
            ("COUNT", None) => "cnt".into(),
            (_, Some(c)) if AGGS.contains(&f.as_str()) => clean(format!("{}_{c}", f.to_lowercase())),
            (_, Some(c)) => clean(c),
            (_, None) => clean(f.to_lowercase()),
        };
    }
    col(r.clone()).map_or("value".into(), |c| if tx.holds(r).0 { clean(format!("{c}_value")) } else { clean(c) })
}

fn names(tx: &Text, q: &Query, at: usize, out: &mut Vec<Fix>) {
    // Only where names are read: the statement's own query, a CTE, a
    // subquery in FROM; the first of a UNION's.
    let place = q.open.is_none_or(|o| o == 0 || matches!(tx.up(o - 1).as_str(), "FROM" | "JOIN" | "AS" | "MATERIALIZED") || tx.is(o - 1, Tk::Comma));
    let first = q.sel == 0 || !(matches!(tx.up(q.sel - 1).as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "ALL" | "DISTINCT"));
    if !place || !first || tx.up(0) == "INSERT" || q.clauses.iter().any(|c| c.0 == "INTO") {
        return;
    }
    let mut used: Vec<String> = q
        .items
        .iter()
        .filter_map(|r| {
            let (e, n) = tx.named(r);
            n.or_else(|| tx.is_column(&e).then(|| ident_text(tx.src, &tx.toks[e.end - 1])).flatten())
        })
        .map(|s| s.to_lowercase())
        .collect();
    let mut all: Vec<(Range<usize>, String)> = Vec::new();
    for r in &q.items {
        let (e, n) = tx.named(r);
        if n.is_some() || tx.is_column(&e) || tx.is_star(r) {
            continue;
        }
        let base = name_for(tx, &e);
        let mut name = base.clone();
        let mut k = 2;
        while used.contains(&name) || super::is_keyword(&name, tx.d) && name == base {
            name = format!("{base}_{k}");
            k += 1;
        }
        used.push(name.clone());
        all.push((r.clone(), name));
    }
    let as_ = tx.kw(q, " AS ");
    let edit = |(r, n): &(Range<usize>, String)| {
        let e = tx.toks[r.end - 1].end;
        (e..e, format!("{as_}{n}"))
    };
    let here = all.iter().find(|(r, _)| tx.toks[r.start].start <= at && at <= tx.toks[r.end - 1].end);
    if let Some(x) = here {
        // (Picked, to be typed over.)
        let e = edit(x);
        let pick = Some((0, as_.len()..e.1.len()));
        out.push(Fix { title: format!("{}: {}", t("Дать имя колонке", "Name the column"), x.1), edits: vec![e], pick, lit: false });
    }
    if all.len() > usize::from(here.is_some()) {
        out.push(Fix { title: format!("{} ({})", t("Дать имена всем выражениям", "Name all the expressions"), all.len()), edits: all.iter().map(edit).collect(), pick: None, lit: false });
    }
}

/// A query's text as it goes inside "name AS (": two spaces in.
fn indented(tx: &Text, r: &Range<usize>) -> String {
    let text = tx.text(r);
    // (A string over lines stays as it is.)
    if r.clone().any(|k| matches!(tx.toks[k].kind, Tk::Str | Tk::Quoted) && tx.toks[k].text(tx.src).contains('\n')) {
        return format!("  {text}");
    }
    let col = tx.col(r.start);
    let mut out = String::new();
    for (i, l) in text.lines().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let blank = l.chars().take_while(|c| *c == ' ' || *c == '\t').count();
        let l = if i == 0 { l } else { &l[blank.min(col)..] };
        if !l.trim().is_empty() {
            out.push_str("  ");
            out.push_str(l);
        }
    }
    out
}

/// The WITH of a query starting at token `k`: its CTEs (name's token,
/// closing bracket's), and the main SELECT's token.
fn with_of(tx: &Text, k: usize) -> Option<(Vec<(usize, usize)>, usize)> {
    let mut j = k + 1 + usize::from(tx.up(k + 1) == "RECURSIVE");
    let mut list = Vec::new();
    loop {
        let name = j;
        ident_text(tx.src, tx.toks.get(j)?)?;
        j += 1;
        if tx.is(j, Tk::Open) {
            j = close_of(&tx.toks, j)? + 1;
        }
        if tx.up(j) != "AS" {
            return None;
        }
        j += 1;
        while matches!(tx.up(j).as_str(), "NOT" | "MATERIALIZED") {
            j += 1;
        }
        let c = tx.is(j, Tk::Open).then(|| close_of(&tx.toks, j)).flatten()?;
        list.push((name, c));
        j = c + 1;
        if !tx.is(j, Tk::Comma) {
            return Some((list, j));
        }
        j += 1;
    }
}

fn to_cte(tx: &Text, opens: &[Option<usize>], at: usize, pick: Option<Range<usize>>, out: &mut Vec<Fix>) {
    // The outermost query: where WITH goes.
    let Some(root) = opens.iter().rev().find_map(|&o| tx.query(o, at)) else { return };
    let first = root.open.map_or(0, |o| o + 1);
    // Back over a UNION's earlier sides, to its WITH when it has one.
    let start = {
        let mut depth = 0;
        let mut s = root.sel;
        let mut k = root.sel;
        while k > first {
            k -= 1;
            match tx.toks[k].kind {
                Tk::Close => depth += 1,
                Tk::Open => depth -= 1,
                Tk::Semi if depth == 0 => break,
                _ if depth == 0 && matches!(tx.up(k).as_str(), "SELECT" | "WITH") => s = k,
                _ if depth == 0 && matches!(tx.up(k).as_str(), "BEGIN" | "LOOP" | "THEN" | "ELSE" | "DO") => break,
                _ => {}
            }
        }
        s
    };
    let with = if tx.up(start) == "WITH" { Some(match with_of(tx, start) { Some(w) => w, None => return }) } else { None };
    let kw = |w: &str| tx.kw(&root, w);
    let word = |n: &str| tx.toks.iter().any(|t| matches!(t.kind, Tk::Word | Tk::Quoted) && super::unquote_any(t.text(tx.src)).eq_ignore_ascii_case(n));
    // A subquery in FROM / JOIN around the caret (or the one picked).
    let sub = opens.iter().flatten().copied().find_map(|o| {
        let c = close_of(&tx.toks, o)?;
        if !matches!(tx.up(o + 1).as_str(), "SELECT") || o == 0 {
            return None;
        }
        let in_from = matches!(tx.up(o - 1).as_str(), "FROM" | "JOIN") || tx.is(o - 1, Tk::Comma) && opens.iter().find_map(|&p| if p.is_none_or(|p| p < o) { tx.query(p, tx.toks[o].start) } else { None }).is_some_and(|q| q.from.is_some_and(|f| f < o && q.clauses.iter().all(|c| c.1 <= f || c.1 > o)));
        let mut a = c + 1;
        a += usize::from(tx.up(a) == "AS");
        let alias = tx.toks.get(a).filter(|t| matches!(t.kind, Tk::Word | Tk::Quoted))?;
        // (t (a, b): its columns named apart: left as it is.)
        (in_from && !tx.is(a + 1, Tk::Open)).then(|| (o, c, a, alias.text(tx.src).to_string()))
    });
    if let Some((o, c, a, alias)) = sub.filter(|s| pick.as_ref().is_none_or(|p| p.start >= tx.toks[s.0].start && p.end <= tx.toks[s.2].end)) {
        // Queries between with a WITH of their own: their names may be used.
        let own_with = opens.iter().flatten().any(|&p| p <= o && Some(p) != root.open && tx.up(p + 1) == "WITH");
        // The same name for something else here: another for the CTE.
        let plain = super::unquote_any(&alias).to_string();
        let taken = tx.toks.iter().enumerate().any(|(k, t)| k != a && matches!(t.kind, Tk::Word | Tk::Quoted) && super::unquote_any(t.text(tx.src)).eq_ignore_ascii_case(&plain) && !tx.is(k + 1, Tk::Dot) && !(k > 0 && tx.is(k - 1, Tk::Dot)));
        let mut name = alias.clone();
        let mut n = 1;
        while n == 1 && taken || n > 1 && word(&name) {
            name = if n == 1 { format!("{}_q", plain) } else { format!("{}_q{n}", plain) };
            n += 1;
        }
        if !own_with {
            let body = indented(tx, &(o + 1..c));
            let cte = format!("{name} {} (\n{body}\n)", kw("AS"));
            // Inside a CTE: before it (later ones aren't seen there).
            let put = match &with {
                Some((list, _)) => match list.iter().find(|(n, e)| *n < o && o < *e) {
                    Some((n, _)) => (tx.toks[*n].start, format!("{cte}, ")),
                    None => (tx.toks[list.last().unwrap().1].end, format!(", {cte}")),
                },
                None => (tx.toks[start].start, format!("{} {cte}\n{}", kw("WITH"), " ".repeat(if tx.leads_line(start) { tx.col(start) } else { 0 }))),
            };
            let gone = tx.toks[o].start..tx.toks[a].end;
            let with_name = if n > 1 { format!("{name} {alias}") } else { alias.clone() };
            out.push(Fix { title: format!("{} {name}", t("Вынести подзапрос в CTE", "Move the subquery to a CTE")), edits: vec![(put.0..put.0, put.1), (gone, with_name)], pick: Some((1, 0..0)), lit: true });
        }
    }
    // The whole query into a CTE, read from it: only a statement that's
    // just a query.
    if root.open.is_some() || start != 0 {
        return;
    }
    let mut end = tx.toks.len();
    while end > 0 && matches!(tx.toks[end - 1].kind, Tk::Semi | Tk::Slash) {
        end -= 1;
    }
    if tx.toks[..end].iter().any(|t| t.kind == Tk::Semi) || pick.as_ref().is_some_and(|p| p.start > tx.toks[0].end || p.end + 1 < tx.toks[end - 1].end) {
        return;
    }
    let mut name = "q".to_string();
    let mut n = 2;
    while word(&name) {
        name = format!("q{n}");
        n += 1;
    }
    let main = with.as_ref().map_or(0, |w| w.1);
    if main >= end || tx.up(main) != "SELECT" {
        return;
    }
    let body = indented(tx, &(main..end));
    let tail = format!("\n{} *\n  {} {name}", kw("SELECT"), kw("FROM"));
    let cte = format!("{name} {} (\n{body}\n){tail}", kw("AS"));
    let (from, head) = match &with {
        Some((list, _)) => (tx.toks[list.last().unwrap().1].end, format!(", {cte}")),
        None => (tx.toks[0].start, format!("{} {cte}", kw("WITH"))),
    };
    out.push(Fix { title: t("Обернуть весь запрос в CTE", "Wrap the whole query in a CTE").into(), edits: vec![(from..tx.toks[end - 1].end, head)], pick: None, lit: pick.is_some() });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rels() -> Vec<Relation> {
        let r = |n: &str, cols: &[&str]| Relation { schema: "public".into(), name: n.into(), cols: cols.iter().map(|a| (a.to_string(), "int".to_string())).collect(), ..Default::default() };
        vec![r("orders", &["id", "status", "customer_id"]), r("customers", &["id", "name"])]
    }

    fn all(src: &str) -> (String, Vec<Fix>) {
        crate::i18n::set_ru(false);
        let p = src.find('|').unwrap();
        let s = src.replacen('|', "", 1);
        let k = vec![Constraint { schema: "public".into(), table: "orders".into(), name: "fk".into(), cols: vec!["customer_id".into()], ref_schema: "public".into(), ref_table: "customers".into(), ref_cols: vec!["id".into()] }];
        let f = fixes(&s, p..p, Dialect::Postgres, &rels(), &[], &k, true);
        (s, f)
    }

    /// The text once the action whose title starts so is done.
    fn done(src: &str, title: &str) -> String {
        let (s, f) = all(src);
        match f.iter().find(|x| x.title.starts_with(title)) {
            Some(x) => x.apply(&s).0,
            None => format!("none of {:?}", f.iter().map(|x| &x.title).collect::<Vec<_>>()),
        }
    }

    fn has(src: &str, title: &str) -> bool {
        all(src).1.iter().any(|x| x.title.starts_with(title))
    }

    #[test]
    fn star_into_columns() {
        assert_eq!(done("select 1; select |* from orders", "Expand"), "select 1; select id, status, customer_id from orders");
        assert_eq!(done("select o.*, c.name from orders o join customers c on c.id = o.customer_id|", "Expand"), "select o.id, o.status, o.customer_id, c.name from orders o join customers c on c.id = o.customer_id");
        assert!(!has("select count(*|) from orders", "Expand"));
        assert!(!has("select |* from nowhere", "Expand"));
    }

    #[test]
    fn group_by_completed() {
        assert_eq!(done("select status, count(*)| from orders", "Add GROUP BY"), "select status, count(*) from orders GROUP BY status".replace("GROUP BY", "group by"));
        assert_eq!(done("SELECT o.status, upper(x) u, COUNT(*)|\n  FROM orders o\n WHERE id > 1\n ORDER BY 2;", "Add GROUP BY"), "SELECT o.status, upper(x) u, COUNT(*)\n  FROM orders o\n WHERE id > 1\n GROUP BY o.status, upper(x)\n ORDER BY 2;");
        assert_eq!(done("select status, customer_id, sum(id)| from orders group by status", "Add to"), "select status, customer_id, sum(id) from orders group by status, customer_id");
        // Grouped already: by name, by its number, without its table; nothing to group.
        for ok in [
            "select o.status, count(*)| from orders o group by status",
            "select upper(status) u, count(*)| from orders group by u",
            "select status, count(*)| from orders group by 1",
            "select count(*)|, 1, 'x' from orders",
            "select status, count(*) over (partition by id)| from orders",
            "select status| from orders",
            "select status, (select count(*) from customers)| from orders",
            "select status, count(*)| from orders group by rollup(status)",
            "select status, listagg(id) within group (order by id)| from orders group by status",
        ] {
            assert!(!has(ok, "Add"), "{ok}: {}", done(ok, "Add"));
        }
        // The query the caret's in.
        assert_eq!(done("select * from (select status, max(id)| from orders) t", "Add GROUP BY"), "select * from (select status, max(id) from orders group by status) t");
    }

    #[test]
    fn join_gets_its_condition() {
        assert_eq!(done("select 1 from orders o join customers c|", "Add the condition"), "select 1 from orders o join customers c on c.id = o.customer_id");
        assert_eq!(done("SELECT 1 FROM orders o LEFT JOIN customers c| WHERE o.id = 1", "Add the condition"), "SELECT 1 FROM orders o LEFT JOIN customers c ON c.id = o.customer_id WHERE o.id = 1");
        assert!(!has("select 1 from orders o join customers c on c.id = o.customer_id|", "Add"));
        assert!(!has("select 1 from orders o cross join customers c|", "Add"));
    }

    #[test]
    fn tables_tied() {
        assert_eq!(done("select 1 from orders o, customers c|", "Tie"), "select 1 from orders o, customers c where c.id = o.customer_id");
        assert_eq!(done("SELECT 1\n  FROM orders o,\n       customers c|\n ORDER BY 1", "Tie"), "SELECT 1\n  FROM orders o,\n       customers c\n WHERE c.id = o.customer_id\n ORDER BY 1");
        assert_eq!(done("select 1 from orders o, customers c where o.id = 1| limit 1", "Tie"), "select 1 from orders o, customers c where c.id = o.customer_id and o.id = 1 limit 1");
        assert_eq!(done("select 1 from orders o, customers c where o.id = 1| or o.id = 2", "Tie"), "select 1 from orders o, customers c where c.id = o.customer_id and (o.id = 1 or o.id = 2)");
        assert_eq!(done("select 1 from orders o, customers c|", "Meant"), "select 1 from orders o cross join customers c");
        assert!(!has("select 1 from orders o, customers c where c.id = o.customer_id|", "Tie"));
    }

    #[test]
    fn expressions_named() {
        assert_eq!(done("select sum(o.id|), count(*) from orders o", "Name the column"), "select sum(o.id) as sum_id, count(*) from orders o");
        assert_eq!(done("SELECT status, SUM(id), COUNT(*), MAX(id) m, COUNT(*)| FROM orders", "Name all"), "SELECT status, SUM(id) AS sum_id, COUNT(*) AS cnt, MAX(id) m, COUNT(*) AS cnt_2 FROM orders");
        let (s, f) = all("select sum(id|) from orders");
        let (text, at) = f.iter().find(|x| x.title.starts_with("Name the")).unwrap().apply(&s);
        assert_eq!(&text[at], "sum_id");
        assert!(!has("select 1 from orders where id in (select max(id|) from orders)", "Name"));
        assert!(!has("select id|, status s from orders", "Name"));
    }

    #[test]
    fn subquery_to_cte() {
        assert_eq!(
            done("SELECT *\n  FROM (SELECT id|,\n               status\n          FROM orders) t\n WHERE t.id = 1", "Move"),
            "WITH t AS (\n  SELECT id,\n         status\n    FROM orders\n)\nSELECT *\n  FROM t\n WHERE t.id = 1"
        );
        // After the CTEs there; before the one it's in; another name when taken.
        assert_eq!(done("with a as (select 1 x) select * from a join (select id| from orders) b on b.id = a.x", "Move"), "with a as (select 1 x), b as (\n  select id from orders\n) select * from a join b on b.id = a.x");
        assert_eq!(done("with a as (select * from (select id| from orders) z) select * from a", "Move"), "with z as (\n  select id from orders\n), a as (select * from z) select * from a");
        assert_eq!(done("select * from (select id| from orders) customers, customers c", "Move"), "with customers_q as (\n  select id from orders\n)\nselect * from customers_q customers, customers c");
        assert_eq!(done("insert into x select * from (select id| from orders) t", "Move"), "insert into x with t as (\n  select id from orders\n)\nselect * from t");
        assert!(!has("select * from orders where id in (select id| from customers)", "Move"));
    }

    #[test]
    fn whole_query_to_cte() {
        assert_eq!(done("select id|\n  from orders;", "Wrap"), "with q as (\n  select id\n    from orders\n)\nselect *\n  from q;");
        assert_eq!(done("with a as (select 1 x) select x| from a", "Wrap"), "with a as (select 1 x), q as (\n  select x from a\n)\nselect *\n  from q");
        assert_eq!(done("select 1 union select 2|", "Wrap"), "with q as (\n  select 1 union select 2\n)\nselect *\n  from q");
        assert!(!has("delete from orders where id in (select 1|)", "Wrap"));
        assert!(all("update orders set id = 1|").1.is_empty());
        assert!(all("select 'open| from orders").1.is_empty());
    }

    /// Wherever the caret is, whatever's offered leaves a query that runs
    /// (checked by SQLite), and half-typed code doesn't upset it.
    #[test]
    fn every_place_stays_valid() {
        let c = rusqlite::Connection::open_in_memory().unwrap();
        c.execute_batch("create table orders (id int, status text, customer_id int); create table customers (id int, name text);").unwrap();
        let mut done = 0;
        for q in [
            "select * from orders o join customers c on c.id = o.customer_id where o.id > 1 order by 1 limit 5;",
            "SELECT o.status, count(*), max(o.id) + 1, 'ё' -- итог\n  FROM orders o\n  JOIN customers c\n WHERE o.id > 0\n HAVING count(*) > 1\n ORDER BY 2",
            "with a as (select id, count(*) n from orders group by id), b as (select * from (select * from customers) z) select a.*, upper(b.name) from a, b where a.id = b.id",
            "select case when id > 1 then 'a' else 'b' end, sum(id) from (select id, status from orders union all select id, name from customers) u group by 1",
            "select o.status, max(c.id) from orders o, customers c where o.id > 1 or o.id < 0 group by o.status",
            "select status, (select max(id) from customers c where c.id = o.id), count(*) over (partition by status) from orders o",
            "select * from (select id,\n       name -- имя\n  from customers) c left join (select customer_id, sum(id) from orders group by customer_id) o on o.customer_id = c.id",
            "insert into orders select id, name, count(*) from (select * from customers) x group by id, name",
        ] {
            c.prepare(q).unwrap_or_else(|e| panic!("{q}: {e}"));
            for p in (0..=q.len()).filter(|&p| q.is_char_boundary(p)) {
                for f in fixes(q, p..p, Dialect::Sqlite, &rels(), &[], &[], true) {
                    let (out, at) = f.apply(q);
                    assert!(out.get(at).is_some());
                    c.prepare(&out).unwrap_or_else(|e| panic!("{}\n{q}\n→ {out}\n{e}", f.title));
                    done += 1;
                }
                // Cut short there; a pick from there on.
                for d in [Dialect::Oracle, Dialect::Postgres] {
                    fixes(&q[..p], p..p, d, &rels(), &[], &[], true);
                    fixes(q, p..q.len(), d, &rels(), &[], &[], true);
                }
            }
        }
        assert!(done > 500, "{done}");
        let pl = "create or replace procedure p is\nbegin\n  for r in (select status, count(*) from (select * from orders) t) loop\n    select max(id) into x from orders;\n  end loop;\nend;\n/\n";
        for p in 0..=pl.len() {
            for f in fixes(pl, p..p, Dialect::Oracle, &rels(), &[], &[], true) {
                f.apply(pl);
            }
        }
    }
}
