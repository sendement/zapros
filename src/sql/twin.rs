//! A package's function or procedure in its two places: where it's
//! declared (the specification, or ahead in the body) and its body — to go
//! from one to the other. The text may be a part of the package, the other
//! one given beside.

use std::ops::Range;

use super::Dialect;
use super::lex::{self, Tk, Tok};
use super::outline::{self, Ent, Entity};

/// A place of it: its name there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    /// In the other part.
    pub other: bool,
    pub at: Range<usize>,
}

/// What's at a place of the text: a subprogram's name, and where it's
/// declared and where its body is (None: nowhere, or it's right there).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Twin {
    pub name: String,
    pub decl: Option<Place>,
    pub body: Option<Place>,
}

struct Sub {
    other: bool,
    /// Its package (or type), no schema.
    owner: String,
    e: Entity,
}

fn bare(s: &str) -> &str {
    super::unquote_any(s.rsplit('.').next().unwrap_or(s))
}

fn eq(a: &str, b: &str) -> bool {
    super::unquote_any(a).to_lowercase() == super::unquote_any(b).to_lowercase()
}

/// The packages' functions and procedures.
fn subs(src: &str, other: bool, d: Dialect, out: &mut Vec<Sub>) {
    let mut owner = String::new();
    for e in outline::outline(src, d) {
        if e.depth == 0 {
            owner = bare(&e.name).to_string();
        } else if matches!(e.kind, Ent::Function | Ent::Procedure) && !e.name.is_empty() {
            out.push(Sub { other, owner: owner.clone(), e });
        }
    }
}

fn name_of(e: &Entity) -> Range<usize> {
    e.at..e.at + e.name.len()
}

/// Its parameters and what it returns, as compared: no spaces, comments,
/// case or defaults (the body may leave those out).
fn signature(src: &str, e: &Entity) -> String {
    let from = name_of(e).end;
    let mut s = String::new();
    let (mut depth, mut skip) = (0, false);
    for t in lex::lex(&src[from..e.range.end.max(from)], Dialect::Oracle).iter().filter(|t| !t.trivia()) {
        let w = t.text(&src[from..]).to_lowercase();
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close => {
                depth -= 1;
                if depth == 0 {
                    skip = false;
                }
            }
            Tk::Comma if depth == 1 => skip = false,
            Tk::Semi if depth == 0 => break,
            _ if depth == 0 && matches!(w.as_str(), "is" | "as" | "deterministic" | "pipelined" | "parallel_enable" | "result_cache") => break,
            _ if depth == 1 && (w == "default" || w.starts_with(':')) => skip = true,
            _ => {}
        }
        if !skip {
            s += &w;
            s.push(' ');
        }
    }
    s
}

/// The one like `from` among those declared (or with a body): the same
/// parameters (overloads), else the same one in order, else the first.
fn like<'a>(all: &'a [Sub], texts: (&str, &str), from: &Sub, decl: bool) -> Option<&'a Sub> {
    let text = |s: &Sub| if s.other { texts.1 } else { texts.0 };
    let same = |s: &&Sub| eq(&s.e.name, &from.e.name) && s.e.kind == from.e.kind && eq(&s.owner, &from.owner);
    let c: Vec<&Sub> = all.iter().filter(same).filter(|s| s.e.decl == decl).collect();
    if c.len() < 2 {
        return c.first().copied();
    }
    let sig = signature(text(from), &from.e);
    if let Some(s) = c.iter().find(|s| signature(text(s), &s.e) == sig) {
        return Some(s);
    }
    let nth = all.iter().filter(same).filter(|s| s.e.decl == from.e.decl).position(|s| s.other == from.other && s.e.at == from.e.at).unwrap_or(0);
    c.get(nth).or(c.first()).copied()
}

/// The name at `at` (its place, the word), unless it's another's
/// (`emp.total`, `other_pkg.run`): `owner` is the package around.
fn word_at(src: &str, at: usize, owner: &str, d: Dialect) -> Option<(Range<usize>, String)> {
    let toks: Vec<Tok> = lex::lex(src, d).into_iter().filter(|t| !t.trivia()).collect();
    let named = |t: &Tok| matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword);
    let k = toks.iter().position(|t| named(t) && t.start <= at && at < t.end).or_else(|| toks.iter().position(|t| named(t) && t.end == at))?;
    if k >= 2 && toks[k - 1].kind == Tk::Dot && !eq(toks[k - 2].text(src), owner) {
        return None;
    }
    // (A qualifier itself.)
    if toks.get(k + 1).is_some_and(|t| t.kind == Tk::Dot) {
        return None;
    }
    Some((toks[k].start..toks[k].end, toks[k].text(src).to_string()))
}

struct Found {
    all: Vec<Sub>,
    /// The one meant (an index in `all`).
    of: usize,
    /// Its own heading is at the place (not a call of it).
    heading: bool,
}

fn find(here: &str, other: Option<&str>, at: usize, d: Dialect, around: bool) -> Option<Found> {
    let mut all = Vec::new();
    subs(here, false, d, &mut all);
    if let Some(o) = other {
        subs(o, true, d, &mut all);
    }
    if all.is_empty() {
        return None;
    }
    // (The END's name is past the last member: the text's own package.)
    let owner = outline::outline(here, d).into_iter().filter(|e| e.depth == 0 && e.range.start <= at && at <= e.range.end).map(|e| bare(&e.name).to_string()).next_back()?;
    if let Some((_, w)) = word_at(here, at, &owner, d) {
        if let Some(of) = all.iter().position(|s| !s.other && name_of(&s.e).start <= at && at <= name_of(&s.e).end) {
            return Some(Found { all, of, heading: true });
        }
        let mine = |s: &Sub| eq(&s.owner, &owner) && eq(&s.e.name, &w);
        // (A name after its own END: that one of the overloads.)
        let own = all.iter().position(|s| !s.other && mine(s) && s.e.range.contains(&at));
        // A call: its body here, there; else where it's declared.
        let rank = |s: &Sub| (s.e.decl, s.other);
        if let Some(of) = own.or_else(|| (0..all.len()).filter(|&i| mine(&all[i])).min_by_key(|&i| rank(&all[i]))) {
            return Some(Found { all, of, heading: false });
        }
    }
    if !around {
        return None;
    }
    let of = all.iter().position(|s| !s.other && s.e.range.start <= at && at <= s.e.range.end)?;
    Some(Found { all, of, heading: true })
}

fn place(s: &Sub) -> Place {
    Place { other: s.other, at: name_of(&s.e) }
}

/// The subprogram named at `at` (else the one around it): its two places.
pub fn twin(here: &str, other: Option<&str>, at: usize, d: Dialect) -> Option<Twin> {
    let f = find(here, other, at, d, true)?;
    let s = &f.all[f.of];
    let texts = (here, other.unwrap_or(""));
    // (Its own heading: it's there already.)
    let go = |decl: bool| if f.heading && s.e.decl == decl { None } else { like(&f.all, texts, s, decl).map(place) };
    Some(Twin { name: s.e.name.clone(), decl: go(true), body: go(false) })
}

/// Ctrl+click on the name at `at`: from a heading to the other place, from
/// a call to the body (or where it's declared).
pub fn jump(here: &str, other: Option<&str>, at: usize, d: Dialect) -> Option<Place> {
    let f = find(here, other, at, d, false)?;
    let s = &f.all[f.of];
    if f.heading {
        return like(&f.all, (here, other.unwrap_or("")), s, !s.e.decl).map(place);
    }
    Some(place(s))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEC: &str = "create or replace package shop.p as\n  function vat(x number default 1) return number;\n  function vat(s varchar2) return number;\n  procedure run;\n  procedure gone;\nend p;\n";
    const BODY: &str = "create or replace package body shop.p as\n  function helper return number;\n  function vat(s varchar2) return number is begin return 0; end;\n  function vat(x number) return number is begin return helper() + o.run; end vat;\n  function helper return number is begin return 1; end helper;\n  procedure run is\n  begin\n    p.run; other.run;\n    dbms_output.put_line(vat('a'));\n  end run;\nend p;\n";

    fn nth(s: &str, w: &str, n: usize) -> usize {
        s.match_indices(w).nth(n).unwrap().0
    }

    #[test]
    fn there_and_back() {
        let d = Dialect::Oracle;
        // The body's overload → the same one's declaration (its default aside).
        let p = jump(BODY, Some(SPEC), nth(BODY, "vat(x", 0) + 1, d).unwrap();
        assert!(p.other && p.at.start == nth(SPEC, "vat(x", 0), "{p:?}");
        let p = jump(BODY, Some(SPEC), nth(BODY, "vat(s", 0), d).unwrap();
        assert!(p.other && p.at.start == nth(SPEC, "vat(s", 0));
        // And back.
        let p = jump(SPEC, Some(BODY), nth(SPEC, "vat(x", 0), d).unwrap();
        assert!(p.other && p.at.start == nth(BODY, "vat(x", 0));
        let p = jump(SPEC, Some(BODY), nth(SPEC, "run", 0) + 3, d).unwrap();
        assert!(p.other && p.at.start == nth(BODY, "run is", 0));
        // Declared ahead in the body itself.
        let p = jump(BODY, Some(SPEC), nth(BODY, "helper", 0), d).unwrap();
        assert_eq!(p, Place { other: false, at: nth(BODY, "helper", 2)..nth(BODY, "helper", 2) + 6 });
        // No body: nowhere.
        assert_eq!(jump(SPEC, Some(BODY), nth(SPEC, "gone", 0), d), None);
    }

    #[test]
    fn calls_and_ends() {
        let d = Dialect::Oracle;
        // A call → the body; its package's name before it is fine.
        let run = nth(BODY, "run is", 0);
        assert_eq!(jump(BODY, Some(SPEC), nth(BODY, "p.run;", 0) + 2, d).unwrap().at.start, run);
        assert_eq!(jump(BODY, Some(SPEC), nth(BODY, "helper()", 0), d).unwrap().at.start, nth(BODY, "helper", 2));
        // Another's: not ours.
        assert_eq!(jump(BODY, Some(SPEC), nth(BODY, "other.run", 0) + 7, d), None);
        assert_eq!(jump(BODY, Some(SPEC), nth(BODY, "o.run", 0) + 2, d), None);
        // The name after END: its own heading.
        assert_eq!(jump(BODY, Some(SPEC), nth(BODY, "end vat", 0) + 4, d).unwrap().at.start, nth(BODY, "vat(x", 0));
        assert_eq!(jump("select 1 from dual", None, 8, d), None);
    }

    #[test]
    fn both_places_for_the_menu() {
        let d = Dialect::Oracle;
        // Inside a body, on no name of ours: the one around.
        let t = twin(BODY, Some(SPEC), nth(BODY, "dbms_output", 0), d).unwrap();
        assert_eq!((t.name.as_str(), t.body), ("run", None));
        assert!(t.decl.unwrap().other);
        // A call: both.
        let t = twin(BODY, Some(SPEC), nth(BODY, "vat('a')", 0), d).unwrap();
        assert!(t.decl.is_some() && t.body.is_some());
        // The whole package in one text.
        let whole = format!("{SPEC}/\n{BODY}/\n");
        let p = jump(&whole, None, nth(&whole, "run;", 0), d).unwrap();
        assert!(!p.other && p.at.start == nth(&whole, "run is", 0));
    }
}
