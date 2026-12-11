//! Words shown in the code that aren't in it (dimmed, in a little frame):
//! the name a lower UNION side's column gets (the first side's), and a
//! call's parameter names before its arguments — `f(‹p_id =>›42)`.

use std::ops::Range;

use super::complete::{ident_text, routines_named};
use super::lex::{self, Tk, Tok};
use super::Dialect;
use crate::db::Routine;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Inlay {
    /// Shown right before this byte.
    pub at: usize,
    pub label: String,
    /// A parameter's: inside its call's brackets (hidden while the caret or
    /// the mouse is there). None: a UNION side's name (shown at its line's
    /// end, taking no room).
    pub call: Option<Range<usize>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Want {
    pub union_names: bool,
    pub params: bool,
}

/// Every inlay of `src`, by place.
pub fn find(src: &str, d: Dialect, routines: &[Routine], w: Want) -> Vec<Inlay> {
    let mut out = Vec::new();
    if src.len() > 400_000 || !(w.union_names || w.params) {
        return out;
    }
    for r in super::split(src, d, false) {
        let part = &src[r.clone()];
        let toks: Vec<Tok> = lex::lex(part, d).into_iter().filter(|t| !t.trivia()).collect();
        let mut here = Vec::new();
        if w.union_names {
            union_names(part, &toks, &mut here);
        }
        if w.params {
            calls(part, &toks, d, routines, &mut here);
        }
        out.extend(here.into_iter().map(|i| Inlay { at: r.start + i.at, label: i.label, call: i.call.map(|c| r.start + c.start..r.start + c.end) }));
    }
    if w.params && src.contains('@') {
        directive_calls(src, d, &mut out);
    }
    out.sort_by_key(|i| i.at);
    out.dedup_by_key(|i| i.at);
    out
}

fn up(src: &str, t: &Tok) -> String {
    t.text(src).to_ascii_uppercase()
}

fn set_op(w: &str) -> bool {
    matches!(w, "UNION" | "INTERSECT" | "EXCEPT" | "MINUS")
}

/// A SELECT list's item: where it is, the name it gives its column.
#[derive(Debug)]
pub(crate) struct Item {
    pub range: Range<usize>,
    pub name: Option<String>,
    pub star: bool,
}

/// The items of the SELECT list starting at token `k` (right after SELECT).
pub(crate) fn select_list(src: &str, toks: &[Tok], mut k: usize) -> Vec<Item> {
    while toks.get(k).is_some_and(|t| t.kind == Tk::Keyword && matches!(up(src, t).as_str(), "DISTINCT" | "ALL" | "UNIQUE")) {
        k += 1;
        // (DISTINCT ON (…))
        if toks.get(k).is_some_and(|t| t.is_kw(src, "on")) && toks.get(k + 1).is_some_and(|t| t.kind == Tk::Open) {
            let mut depth = 0;
            k += 1;
            while k < toks.len() {
                match toks[k].kind {
                    Tk::Open => depth += 1,
                    Tk::Close => {
                        depth -= 1;
                        if depth == 0 {
                            k += 1;
                            break;
                        }
                    }
                    _ => {}
                }
                k += 1;
            }
        }
    }
    let mut spans: Vec<Range<usize>> = Vec::new();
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
                spans.push(from..j);
                from = j + 1;
            }
            Tk::Semi if depth == 0 => {
                end = j;
                break;
            }
            Tk::Keyword if depth == 0 && matches!(up(src, t).as_str(), "FROM" | "INTO" | "WHERE" | "GROUP" | "ORDER" | "HAVING" | "LIMIT" | "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" | "WINDOW" | "FETCH" | "OFFSET" | "SETTINGS" | "FORMAT" | "BULK") => {
                end = j;
                break;
            }
            _ => {}
        }
    }
    if from < end {
        spans.push(from..end);
    }
    let mut out = Vec::new();
    for s in spans {
        let it = &toks[s];
        let (Some(first), Some(last)) = (it.first(), it.last()) else { continue };
        let star = last.text(src) == "*";
        let prev = it.len().checked_sub(2).map(|k| &it[k]);
        let as_ = prev.is_some_and(|p| p.is_kw(src, "as")) && it.len() > 2;
        let bare = it.len() > 1 && matches!(last.kind, Tk::Word | Tk::Quoted) && prev.is_some_and(|p| super::complete::ends_expr(src, p) && p.kind != Tk::Dot);
        let name = if as_ || bare {
            ident_text(src, last)
        } else if matches!(last.kind, Tk::Word | Tk::Quoted) && it.iter().all(|t| matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Dot)) {
            // a, t.a: the column's own name.
            ident_text(src, last)
        } else {
            None
        };
        out.push(Item { range: first.start..last.end, name, star });
    }
    out
}

/// The SELECTs of each UNION / INTERSECT / EXCEPT chain (token indices of
/// their SELECT words), the first side first.
pub(crate) fn chains(src: &str, toks: &[Tok]) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    // Per bracket depth: its chain so far, a set operator just seen.
    let mut stack: Vec<(Vec<usize>, bool)> = vec![(Vec::new(), false)];
    for (k, t) in toks.iter().enumerate() {
        match t.kind {
            Tk::Open => stack.push((Vec::new(), false)),
            Tk::Close => {
                if stack.len() > 1 {
                    let (c, _) = stack.pop().unwrap();
                    if c.len() > 1 {
                        out.push(c);
                    }
                }
            }
            Tk::Keyword => {
                let w = up(src, t);
                let top = stack.last_mut().unwrap();
                if set_op(&w) {
                    top.1 = true;
                } else if w == "SELECT" {
                    if top.1 {
                        top.0.push(k);
                        top.1 = false;
                    } else {
                        let c = std::mem::replace(&mut top.0, vec![k]);
                        if c.len() > 1 {
                            out.push(c);
                        }
                    }
                } else if top.1 && !matches!(w.as_str(), "ALL" | "DISTINCT") {
                    top.1 = false;
                }
            }
            _ => {
                let top = stack.last_mut().unwrap();
                top.1 = false;
            }
        }
    }
    for (c, _) in stack {
        if c.len() > 1 {
            out.push(c);
        }
    }
    out
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn union_names(src: &str, toks: &[Tok], out: &mut Vec<Inlay>) {
    for chain in chains(src, toks) {
        let top = select_list(src, toks, chain[0] + 1);
        if top.iter().any(|i| i.star) {
            continue;
        }
        for &s in &chain[1..] {
            for (i, it) in select_list(src, toks, s + 1).iter().enumerate() {
                if it.star {
                    break;
                }
                let Some(n) = top.get(i).and_then(|t| t.name.as_ref()) else { continue };
                if it.name.as_ref().is_some_and(|m| same(m, n)) {
                    continue;
                }
                out.push(Inlay { at: it.range.end, label: n.clone(), call: None });
            }
        }
    }
}

/// Typing an alias in a lower UNION side's column (after "x AS" or "x"):
/// the name the first side gives that column. `stmt`: the statement's
/// text, `start` where the word typed starts in it.
pub fn union_name_at(stmt: &str, d: Dialect, start: usize) -> Option<String> {
    let toks: Vec<Tok> = lex::lex(stmt, d).into_iter().filter(|t| !t.trivia()).collect();
    // The token before the word typed: AS, or one an expression ends with.
    let b = &toks[toks.iter().rposition(|t| t.end <= start)?];
    if !(b.is_kw(stmt, "as") || super::complete::ends_expr(stmt, b)) {
        return None;
    }
    // Where the item ends: right there, or with the word typed.
    let end = toks.iter().find(|t| t.start == start).map_or(b.end, |t| t.end);
    for chain in chains(stmt, &toks) {
        let top = select_list(stmt, &toks, chain[0] + 1);
        for &s in &chain[1..] {
            let list = select_list(stmt, &toks, s + 1);
            if let Some(i) = list.iter().position(|it| it.range.start <= b.start && it.range.end == end) {
                return top.get(i).and_then(|t| t.name.clone());
            }
        }
    }
    None
}

/// A call's arguments (byte ranges) from its "(" at `open`; None when the
/// bracket isn't closed. Named ones (p => x) end the list.
fn args(src: &str, toks: &[Tok], open: usize) -> Option<(Vec<Range<usize>>, bool)> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut from = open + 1;
    let mut named = false;
    for j in open + 1..toks.len() {
        match toks[j].kind {
            Tk::Open => depth += 1,
            Tk::Close if depth == 0 => {
                if from < j {
                    out.push(toks[from].start..toks[j - 1].end);
                }
                return Some((out, named));
            }
            Tk::Close => depth -= 1,
            Tk::Comma if depth == 0 => {
                if from < j {
                    out.push(toks[from].start..toks[j - 1].end);
                }
                from = j + 1;
            }
            Tk::Op if depth == 0 && toks[j].text(src) == "=>" => {
                // Named from here on: what's before it only.
                named = true;
                if j > from + 1 {
                    return None;
                }
                return Some((out, named));
            }
            Tk::Semi => return None,
            _ => {}
        }
    }
    None
}

/// The parameter names a built-in function is written with in its help
/// (substr(s, from [, count]) → s, from, count); stops at "…".
fn builtin_params(name: &str, d: Dialect) -> Vec<String> {
    let Some(e) = super::help::lookup(name, d, true).filter(|e| e.kind == 'f') else { return Vec::new() };
    let sig = e.sig.split(" | ").next().unwrap_or("");
    let sig = sig.split(" / ").next().unwrap_or("");
    let (Some(a), Some(z)) = (sig.find('('), sig.rfind(')')) else { return Vec::new() };
    if a >= z || !sig[..a].trim().eq_ignore_ascii_case(name) {
        return Vec::new();
    }
    let mut out = Vec::new();
    for p in sig[a + 1..z].replace(['[', ']'], "").split(',') {
        let p = p.trim();
        if p.is_empty() || !p.chars().all(|c| c.is_alphanumeric() || c == '_') {
            break;
        }
        out.push(p.to_string());
    }
    out
}

/// Not worth a word: one-letter names, a lone "expr".
fn telling(p: &str) -> bool {
    p.chars().count() > 1 && !matches!(p.to_ascii_lowercase().as_str(), "expr" | "value" | "arg")
}

fn calls(src: &str, toks: &[Tok], d: Dialect, routines: &[Routine], out: &mut Vec<Inlay>) {
    let call_stmt = toks.first().is_some_and(|t| t.is_word(src, "call") || t.is_word(src, "exec") || t.is_word(src, "execute") || t.is_word(src, "begin"));
    for k in 1..toks.len() {
        if toks[k].kind != Tk::Open {
            continue;
        }
        let name_t = &toks[k - 1];
        if !matches!(name_t.kind, Tk::Word | Tk::Quoted | Tk::Keyword) || name_t.end != toks[k].start && name_t.kind == Tk::Keyword {
            continue;
        }
        let Some(name) = ident_text(src, name_t) else { continue };
        let qual = (k >= 3 && toks[k - 2].kind == Tk::Dot).then(|| ident_text(src, &toks[k - 3])).flatten();
        let Some((given, _)) = args(src, toks, k) else { continue };
        if given.is_empty() {
            continue;
        }
        let Some((params, arrow)) = params_of(&name, qual.as_deref(), name_t.kind == Tk::Quoted, given.len(), d, routines, call_stmt) else { continue };
        // (A built-in's one parameter says nothing.)
        if params.len() < 2 && routines_named(routines, qual.as_deref(), &name).is_empty() {
            continue;
        }
        let call = close_of(toks, k).map(|c| toks[k].end..c);
        for (a, p) in given.iter().zip(&params) {
            if p.is_empty() || !arrow && !telling(p) {
                continue;
            }
            // (An argument named as its parameter says it itself.)
            let text = &src[a.clone()];
            let last = text.rsplit('.').next().unwrap_or(text).trim_matches('"');
            if same(last, p) {
                continue;
            }
            out.push(Inlay { at: a.start, label: if arrow { format!("{p} =>") } else { format!("{p}:") }, call: call.clone() });
        }
    }
}

/// A call's parameters: the database's own routine's first (named: p => x,
/// the one taking `n` arguments if there are several), then a built-in's.
fn params_of(name: &str, qual: Option<&str>, quoted: bool, n: usize, d: Dialect, routines: &[Routine], call_stmt: bool) -> Option<(Vec<String>, bool)> {
    let found = routines_named(routines, qual, name);
    if !found.is_empty() {
        let pick = found.iter().find(|r| passed(r, d, call_stmt).len() == n).or_else(|| found.iter().find(|r| passed(r, d, call_stmt).len() >= n)).or(found.first()).copied()?;
        return Some((passed(pick, d, call_stmt), matches!(d, Dialect::Postgres | Dialect::Oracle)));
    }
    if qual.is_none() && !quoted {
        let p = builtin_params(name, d);
        if !p.is_empty() {
            return Some((p, false));
        }
    }
    None
}

/// The start of the bracket closing the one at `toks[open]`.
fn close_of(toks: &[Tok], open: usize) -> Option<usize> {
    let mut depth = 0;
    for t in &toks[open + 1..] {
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close if depth == 0 => return Some(t.start),
            Tk::Close => depth -= 1,
            Tk::Semi => return None,
            _ => {}
        }
    }
    None
}

/// The call the caret is in, for the parameters' hint while typing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sig {
    /// Its "(".
    pub open: usize,
    pub name: String,
    pub params: Vec<String>,
    /// Named as "p =>" (PostgreSQL, Oracle routines) or "p:".
    pub arrow: bool,
    /// The parameter the caret is at.
    pub cur: usize,
    /// Its package or schema, as written.
    pub qual: Option<String>,
    /// The parameters' types (when the database said; "" not known) and
    /// which may be left out.
    pub types: Vec<String>,
    pub optional: Vec<bool>,
    /// A function's result type ("" a procedure, or not known).
    pub ret: String,
    /// Its other overloads: "(a NUMBER, b VARCHAR2) → NUMBER".
    pub others: Vec<String>,
}

/// A routine's parameters as a call passes them, written out.
fn overload_text(r: &Routine, d: Dialect, call_stmt: bool) -> String {
    let args: Vec<String> = r.args.iter().filter(|a| !(d == Dialect::Postgres && !call_stmt && a.mode.eq_ignore_ascii_case("OUT"))).map(|a| {
        let x = if a.ty.is_empty() { a.name.clone() } else { format!("{} {}", a.name, a.ty) };
        if a.default { format!("[{x}]") } else { x }
    }).collect();
    let mut s = format!("({})", args.join(", "));
    if !r.ret.is_empty() {
        s += &format!(" → {}", r.ret);
    }
    s
}

/// The types, result and other overloads of the routine a Sig is of.
fn enrich(s: &mut Sig, d: Dialect, routines: &[Routine], call_stmt: bool) {
    let found = super::complete::routines_named(routines, s.qual.as_deref(), &s.name);
    let n = s.cur + 1;
    let Some(pick) = found.iter().position(|r| passed(r, d, call_stmt).len() == n).or_else(|| found.iter().position(|r| passed(r, d, call_stmt).len() >= n)).or((!found.is_empty()).then_some(0)) else { return };
    let r = found[pick];
    let args: Vec<&crate::db::Arg> = r.args.iter().filter(|a| !(d == Dialect::Postgres && !call_stmt && a.mode.eq_ignore_ascii_case("OUT"))).collect();
    if args.len() != s.params.len() {
        return;
    }
    s.types = args.iter().map(|a| a.ty.clone()).collect();
    s.optional = args.iter().map(|a| a.default).collect();
    s.ret = r.ret.clone();
    let mine = overload_text(r, d, call_stmt);
    let mut seen = vec![mine];
    for (k, o) in found.iter().enumerate() {
        let t = overload_text(o, d, call_stmt);
        if k != pick && !seen.contains(&t) {
            seen.push(t.clone());
            s.others.push(t);
        }
    }
}

/// The innermost call around `caret` whose parameters are known.
pub fn signature_at(src: &str, d: Dialect, routines: &[Routine], caret: usize) -> Option<Sig> {
    if caret > src.len() || src.len() > 400_000 {
        return None;
    }
    // In a directive's comment: the script's own @fun.
    if let Some(t) = lex::lex(src, d).into_iter().find(|t| t.kind == Tk::LineComment && t.start + 2 <= caret && caret <= t.end) {
        let c = t.text(src);
        if !c.contains('@') || !crate::script::alone(src, t.start) {
            return None;
        }
        let funs = script_funs(src, d);
        let base = t.start + 2;
        let code = &src[base..caret];
        let toks: Vec<Tok> = lex::lex(code, Dialect::Generic).into_iter().filter(|t| !t.trivia()).collect();
        return innermost(code, &toks, |name, _qual, _q, _n| funs.iter().find(|(f, _)| same(f, name)).map(|(_, p)| (p.clone(), false))).map(|mut s| {
            s.open += base;
            s
        });
    }
    let r = super::split(src, d, false).into_iter().take_while(|r| r.start <= caret).last()?;
    let part = &src[r.start..caret];
    let toks: Vec<Tok> = lex::lex(part, d).into_iter().filter(|t| !t.trivia()).collect();
    let call_stmt = toks.first().is_some_and(|t| t.is_word(part, "call") || t.is_word(part, "exec") || t.is_word(part, "execute") || t.is_word(part, "begin"));
    innermost(part, &toks, |name, qual, quoted, n| params_of(name, qual, quoted, n, d, routines, call_stmt)).map(|mut s| {
        s.open += r.start;
        enrich(&mut s, d, routines, call_stmt);
        s
    })
}

/// The unclosed brackets at the end of `toks`, innermost first, the first
/// that's a call `lookup` knows.
fn innermost(src: &str, toks: &[Tok], lookup: impl Fn(&str, Option<&str>, bool, usize) -> Option<(Vec<String>, bool)>) -> Option<Sig> {
    // (Its "(" and the commas in it so far.)
    let mut stack: Vec<(usize, usize)> = Vec::new();
    for (j, t) in toks.iter().enumerate() {
        match t.kind {
            Tk::Open => stack.push((j, 0)),
            Tk::Close => {
                stack.pop();
            }
            Tk::Comma => {
                if let Some(top) = stack.last_mut() {
                    top.1 += 1;
                }
            }
            Tk::Semi => stack.clear(),
            _ => {}
        }
    }
    for &(k, commas) in stack.iter().rev() {
        if k == 0 {
            continue;
        }
        let name_t = &toks[k - 1];
        if !matches!(name_t.kind, Tk::Word | Tk::Quoted | Tk::Keyword) || name_t.end != toks[k].start && name_t.kind == Tk::Keyword {
            continue;
        }
        let Some(name) = ident_text(src, name_t) else { continue };
        let qual = (k >= 3 && toks[k - 2].kind == Tk::Dot).then(|| ident_text(src, &toks[k - 3])).flatten();
        if let Some((params, arrow)) = lookup(&name, qual.as_deref(), name_t.kind == Tk::Quoted, commas + 1) {
            if params.is_empty() {
                return None;
            }
            return Some(Sig { open: toks[k].start, name, params, arrow, cur: commas, qual, types: Vec::new(), optional: Vec::new(), ret: String::new(), others: Vec::new() });
        }
        // (A bracket that's no call: the call around it.)
        if !matches!(name_t.kind, Tk::Keyword) && name_t.kind != Tk::Quoted {
            return None;
        }
    }
    None
}

/// A script's @fun names and their parameters.
fn script_funs(src: &str, d: Dialect) -> Vec<(String, Vec<String>)> {
    crate::script::fun_names(src, d)
        .into_iter()
        .map(|(n, p)| {
            let p = p.trim().trim_start_matches('(').trim_end_matches(')');
            (n, p.split(',').map(|x| x.split('=').next().unwrap_or("").trim().to_string()).filter(|x| !x.is_empty()).collect())
        })
        .collect()
}

/// A routine's parameters a call gives (PostgreSQL's functions: not their OUT ones).
fn passed(r: &Routine, d: Dialect, call_stmt: bool) -> Vec<String> {
    r.args.iter().filter(|a| !(d == Dialect::Postgres && !call_stmt && a.mode.eq_ignore_ascii_case("OUT"))).map(|a| a.name.clone()).collect()
}

/// A script's own @fun called in its directives: part(‹t:›'calls', ‹n:›7).
fn directive_calls(src: &str, d: Dialect, out: &mut Vec<Inlay>) {
    let funs = script_funs(src, d);
    if funs.is_empty() {
        return;
    }
    for t in lex::lex(src, d).iter().filter(|t| t.kind == Tk::LineComment) {
        let c = t.text(src);
        if !c.contains('@') || !crate::script::alone(src, t.start) {
            continue;
        }
        // (Not the @fun line itself.)
        let body = c.trim_start_matches('-').trim_start();
        if body.starts_with("@fun") || body.starts_with("@function") {
            continue;
        }
        // (After its "--": the rest lexed as code.)
        let base = t.start + 2;
        let c = &c[2..];
        let toks: Vec<Tok> = lex::lex(c, Dialect::Generic).into_iter().filter(|t| !t.trivia()).collect();
        for k in 1..toks.len() {
            if toks[k].kind != Tk::Open || !matches!(toks[k - 1].kind, Tk::Word | Tk::Keyword) {
                continue;
            }
            let name = toks[k - 1].text(c);
            let Some((_, params)) = funs.iter().find(|(n, _)| same(n, name)) else { continue };
            let Some((given, _)) = args(c, &toks, k) else { continue };
            let call = close_of(&toks, k).map(|e| base + toks[k].end..base + e);
            for (a, p) in given.iter().zip(params) {
                if same(&c[a.clone()], p) {
                    continue;
                }
                out.push(Inlay { at: base + a.start, label: format!("{p}:"), call: call.clone() });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Arg;

    fn shown(src: &str, d: Dialect, routines: &[Routine]) -> String {
        let mut s = src.to_string();
        for i in find(src, d, routines, Want { union_names: true, params: true }).iter().rev() {
            s.insert_str(i.at, &format!("‹{}›", i.label));
        }
        s
    }

    #[test]
    fn union_sides_get_the_first_sides_names() {
        let q = "select o.id, o.total as amount, 1 as kind from orders o\nunion all\nselect a.id, a.sum, 2 kind from archive a\nunion\nselect id, x as amount, 3 from old";
        assert_eq!(shown(q, Dialect::Postgres, &[]), "select o.id, o.total as amount, 1 as kind from orders o\nunion all\nselect a.id, a.sum‹amount›, 2 kind from archive a\nunion\nselect id, x as amount, 3‹kind› from old");
        // Brackets: each chain its own; a star stops it.
        assert_eq!(shown("select * from (select a from t union select b from u) x", Dialect::Postgres, &[]), "select * from (select a from t union select b‹a› from u) x");
        assert_eq!(shown("select * from t union select b from u", Dialect::Postgres, &[]), "select * from t union select b from u");
        // Not a chain: two statements.
        assert_eq!(shown("select a from t;\nselect b from u", Dialect::Postgres, &[]), "select a from t;\nselect b from u");
    }

    #[test]
    fn calls_get_their_parameters_names() {
        let r = vec![Routine { ret: String::new(), schema: "public".into(), package: String::new(), name: "add_order".into(), args: vec![Arg { name: "p_user".into(), ..Default::default() }, Arg { name: "p_total".into(), ..Default::default() }, Arg { name: "p_out".into(), mode: "OUT".into(), ..Default::default() }] }];
        assert_eq!(shown("select add_order(42, p_total)", Dialect::Postgres, &r), "select add_order(‹p_user =>›42, p_total)");
        // Named from the start: nothing to add.
        assert_eq!(shown("select add_order(p_user => 1, p_total => 2)", Dialect::Postgres, &r), "select add_order(p_user => 1, p_total => 2)");
        // Built-ins: from their help, one-letter names left out.
        assert_eq!(shown("select substr(name, 2, 3) from t", Dialect::Postgres, &[]), "select substr(name, ‹from:›2, ‹count:›3) from t");
        assert_eq!(shown("select upper(name) from t", Dialect::Postgres, &[]), "select upper(name) from t");
    }

    #[test]
    fn a_union_sides_alias_hinted() {
        let q = "select o.id, o.total as amount from orders o union all select a.id, a.sum as ";
        assert_eq!(union_name_at(q, Dialect::Postgres, q.len()).as_deref(), Some("amount"));
        let q = "select o.id, o.total as amount from orders o union all select a.id, a.sum am";
        assert_eq!(union_name_at(q, Dialect::Postgres, q.len() - 2).as_deref(), Some("amount"));
        let q = "select o.id, o.total as amount from orders o union all select a.id, a.sum am from x";
        assert_eq!(union_name_at(q, Dialect::Postgres, q.len() - 9).as_deref(), Some("amount"));
        // Not an alias's place: a column's name, the first side.
        let q = "select o.id, o.total as amount from orders o union all select a.id, a.su";
        assert_eq!(union_name_at(q, Dialect::Postgres, q.len() - 2), None);
        let q = "select o.id, o.total as am";
        assert_eq!(union_name_at(q, Dialect::Postgres, q.len() - 2), None);
    }

    #[test]
    fn the_call_the_caret_is_in() {
        let r = vec![Routine { ret: String::new(), schema: "public".into(), package: String::new(), name: "add_order".into(), args: vec![Arg { name: "p_user".into(), ..Default::default() }, Arg { name: "p_total".into(), ..Default::default() }] }];
        let q = "select add_order(42, ";
        let s = signature_at(q, Dialect::Postgres, &r, q.len()).unwrap();
        assert_eq!((s.name.as_str(), s.cur, s.arrow, s.open), ("add_order", 1, true, 16));
        assert_eq!(s.params, vec!["p_user", "p_total"]);
        // Inside a bracket in it, inside a built-in in it.
        let q = "select add_order((1 + 2), substr(x, ";
        assert_eq!(signature_at(q, Dialect::Postgres, &r, q.len()).map(|s| (s.name, s.cur)), Some(("substr".into(), 1)));
        let q = "select add_order((1 + ";
        assert_eq!(signature_at(q, Dialect::Postgres, &r, q.len()).map(|s| (s.name, s.cur)), Some(("add_order".into(), 0)));
        // Closed already, or no call.
        let q = "select add_order(1, 2) ";
        assert_eq!(signature_at(q, Dialect::Postgres, &r, q.len()), None);
        assert_eq!(signature_at("select (1 + ", Dialect::Postgres, &r, 12), None);
        // A script's @fun in a directive.
        let q = "-- @fun part(t, n = 1)\n-- @end fun\n-- @print(part('x', ";
        assert_eq!(signature_at(q, Dialect::Postgres, &[], q.len()).map(|s| (s.name, s.cur, s.params)), Some(("part".into(), 1, vec!["t".to_string(), "n".to_string()])));
    }

    #[test]
    fn signature_has_types_and_overloads() {
        let a = |n: &str, ty: &str, default: bool| Arg { name: n.into(), ty: ty.into(), mode: "IN".into(), default };
        let r = vec![
            Routine { schema: "SYS".into(), package: "DBMS_RANDOM".into(), name: "VALUE".into(), args: vec![], ret: "NUMBER".into() },
            Routine { schema: "SYS".into(), package: "DBMS_RANDOM".into(), name: "VALUE".into(), args: vec![a("LOW", "NUMBER", false), a("HIGH", "NUMBER", false)], ret: "NUMBER".into() },
            Routine { schema: "SYS".into(), package: "DBMS_RANDOM".into(), name: "STRING".into(), args: vec![a("OPT", "CHAR", false), a("LEN", "NUMBER", true)], ret: "VARCHAR2".into() },
        ];
        let q = "select dbms_random.value(1, ";
        let s = signature_at(q, Dialect::Oracle, &r, q.len()).unwrap();
        assert_eq!((s.cur, s.types.clone(), s.ret.as_str()), (1, vec!["NUMBER".to_string(), "NUMBER".to_string()], "NUMBER"));
        assert_eq!(s.others, vec!["() → NUMBER"]);
        let q = "select dbms_random.string('x', ";
        let s = signature_at(q, Dialect::Oracle, &r, q.len()).unwrap();
        assert_eq!((s.optional.clone(), s.ret.as_str(), s.others.len()), (vec![false, true], "VARCHAR2", 0));
    }

    #[test]
    fn calls_inlays_know_their_brackets() {
        let q = "select substr(name, 2, 3) from t";
        let v = find(q, Dialect::Postgres, &[], Want { union_names: true, params: true });
        assert!(v.iter().all(|i| i.call == Some(14..24)), "{v:?}");
    }

    #[test]
    fn a_scripts_functions_too() {
        let s = "-- @fun part(t, n = 1)\n--   @ret t + n\n-- @end fun\n-- @print(part('calls', 7))\nselect 1";
        assert_eq!(shown(s, Dialect::Postgres, &[]), "-- @fun part(t, n = 1)\n--   @ret t + n\n-- @end fun\n-- @print(part(‹t:›'calls', ‹n:›7))\nselect 1");
    }
}
