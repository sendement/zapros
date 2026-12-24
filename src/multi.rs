//! Several carets at once: typed text, deletions and moves go to each of
//! them. Pure: the editor passes the keys on and draws what's here.

use std::ops::Range;

/// A caret with its pick (bytes; none: both the same).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caret {
    pub anchor: usize,
    pub head: usize,
    /// The column (characters) it keeps going up and down.
    want: Option<usize>,
    /// The later added, the larger: the last one is the text's own caret.
    turn: u32,
}

impl Caret {
    pub fn range(&self) -> Range<usize> {
        self.anchor.min(self.head)..self.anchor.max(self.head)
    }

    fn to(self, head: usize, pick: bool) -> Caret {
        Caret { anchor: if pick { self.anchor } else { head }, head, want: None, ..self }
    }
}

/// The carets, by their place in the text, apart from each other.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Carets(Vec<Caret>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Move {
    Left,
    Right,
    WordLeft,
    WordRight,
    Up,
    Down,
    Home,
    End,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    /// A letter or more typed; with brackets and quotes in pairs.
    Type(String, bool),
    /// One piece for each caret, or the same on all.
    Paste(Vec<String>),
    Backspace { word: bool, pairs: bool },
    Delete { word: bool },
    Enter { tab: usize },
    Tab { tab: usize },
    Untab { tab: usize },
}

/// More aren't made (all the same words of a huge script).
const MOST: usize = 5000;

fn word_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '#')
}

fn line_start(t: &str, at: usize) -> usize {
    t[..at].rfind('\n').map_or(0, |i| i + 1)
}

fn line_end(t: &str, at: usize) -> usize {
    t[at..].find('\n').map_or(t.len(), |i| at + i)
}

fn before(t: &str, at: usize) -> usize {
    t[..at].char_indices().next_back().map_or(0, |(i, _)| i)
}

fn after(t: &str, at: usize) -> usize {
    t[at..].chars().next().map_or(at, |c| at + c.len_utf8())
}

/// Over spaces, then over a word (or a run of signs).
fn word_before(t: &str, at: usize) -> usize {
    let a = t[..at].trim_end_matches([' ', '\t']).len();
    let Some(c) = t[..a].chars().next_back() else { return a };
    if c == '\n' {
        return if a == at { a - 1 } else { a };
    }
    t[..a].trim_end_matches(|x: char| word_char(x) == word_char(c) && !x.is_whitespace()).len()
}

fn word_after(t: &str, at: usize) -> usize {
    let len = t.len();
    let Some(c) = t[at..].chars().next() else { return at };
    if c == '\n' {
        return at + 1;
    }
    let a = if c.is_whitespace() { at } else { len - t[at..].trim_start_matches(|x: char| word_char(x) == word_char(c) && !x.is_whitespace()).len() };
    len - t[a..].trim_start_matches([' ', '\t']).len()
}

fn col(t: &str, at: usize) -> usize {
    t[line_start(t, at)..at].chars().count()
}

/// The place at column `col` of the line that starts at `ls`.
fn at_col(t: &str, ls: usize, col: usize) -> usize {
    let e = line_end(t, ls);
    t[ls..e].char_indices().nth(col).map_or(e, |(i, _)| ls + i)
}

fn above(t: &str, at: usize, want: usize) -> Option<usize> {
    let ls = line_start(t, at);
    (ls > 0).then(|| at_col(t, line_start(t, ls - 1), want))
}

fn below(t: &str, at: usize, want: usize) -> Option<usize> {
    let e = line_end(t, at);
    (e < t.len()).then(|| at_col(t, e + 1, want))
}

/// The word at (or right before) `at`.
pub fn word_at(t: &str, at: usize) -> Option<Range<usize>> {
    let a = t[..at].trim_end_matches(word_char).len();
    let b = t.len() - t[at..].trim_start_matches(word_char).len();
    (a < b).then_some(a..b)
}

/// The places of `what` (case aside: SQL's names don't mind it); a whole
/// word picked: whole words only.
fn same(t: &str, what: &Range<usize>) -> Vec<Range<usize>> {
    let pat: Vec<char> = t[what.clone()].chars().flat_map(char::to_lowercase).collect();
    if pat.is_empty() {
        return Vec::new();
    }
    let whole = word_at(t, what.start).as_ref() == Some(what);
    let mut out = Vec::new();
    let mut at = 0;
    while at < t.len() && out.len() < MOST {
        // (Letter by letter: a lowered one may take other bytes.)
        let mut n = 0;
        let mut end = None;
        for (i, c) in t[at..].char_indices() {
            let mut ok = true;
            for l in c.to_lowercase() {
                ok &= pat.get(n) == Some(&l);
                n += 1;
            }
            if !ok {
                break;
            }
            if n == pat.len() {
                end = Some(at + i + c.len_utf8());
                break;
            }
        }
        match end.filter(|&e| !whole || word_at(t, at) == Some(at..e)) {
            Some(e) => {
                out.push(at..e);
                at = e;
            }
            None => at = after(t, at),
        }
    }
    out
}

/// Where `at` comes to after the edits (by place, apart). At an edit's
/// start it's before what's put in, unless `past`.
pub fn moved(edits: &[(Range<usize>, String)], at: usize, past: bool) -> usize {
    let mut d = 0isize;
    for (r, with) in edits {
        if r.start > at || r.start == at && !(past && r.is_empty()) {
            break;
        }
        if at < r.end {
            return (r.start as isize + d) as usize + with.len();
        }
        d += with.len() as isize - r.len() as isize;
    }
    (at as isize + d) as usize
}

impl Carets {
    /// From the text's own caret (anchor, head).
    pub fn one(anchor: usize, head: usize) -> Self {
        Carets(vec![Caret { anchor, head, want: None, turn: 0 }])
    }

    /// One on each of these picks (the first: the text's own caret).
    pub fn picks(ranges: &[Range<usize>]) -> Self {
        let n = ranges.len() as u32;
        let mut m = Carets(ranges.iter().enumerate().map(|(k, r)| Caret { anchor: r.start, head: r.end, want: None, turn: n - k as u32 }).collect());
        m.settle();
        m
    }

    pub fn all(&self) -> &[Caret] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// The last one added: the text's own caret.
    pub fn main(&self) -> Caret {
        *self.0.iter().max_by_key(|c| c.turn).unwrap()
    }

    /// In a text of such: all its places are there.
    pub fn fit(&self, t: &str) -> bool {
        self.0.iter().all(|c| t.is_char_boundary(c.anchor) && t.is_char_boundary(c.head))
    }

    /// By place; those that came together are one.
    fn settle(&mut self) {
        self.0.sort_by_key(|c| (c.range().start, c.range().end));
        let mut out: Vec<Caret> = Vec::with_capacity(self.0.len());
        for c in self.0.drain(..) {
            if let Some(l) = out.last_mut() {
                let (a, b) = (l.range(), c.range());
                // (Picks side by side are two; a caret at a pick's edge is in it.)
                if b.start < a.end || b.start == a.end && (a.is_empty() || b.is_empty()) {
                    let keep = if c.turn > l.turn { c } else { *l };
                    let (s, e) = (a.start, a.end.max(b.end));
                    let back = if keep.range().is_empty() { if c.range().is_empty() { l.head < l.anchor } else { c.head < c.anchor } } else { keep.head < keep.anchor };
                    *l = Caret { anchor: if back { e } else { s }, head: if back { s } else { e }, want: keep.want, turn: keep.turn };
                    continue;
                }
            }
            out.push(c);
        }
        self.0 = out;
    }

    fn add(&mut self, anchor: usize, head: usize, want: Option<usize>) {
        let turn = self.main().turn + 1;
        self.0.push(Caret { anchor, head, want, turn });
        self.settle();
    }

    /// Alt and a click: a caret there; one already there goes.
    pub fn toggle(&mut self, at: usize) {
        match self.0.iter().position(|c| c.range().start <= at && at <= c.range().end) {
            Some(k) if self.0.len() > 1 => {
                self.0.remove(k);
            }
            Some(_) => {}
            None => self.add(at, at, None),
        }
    }

    /// One more a line up from the top one, or down from the bottom one.
    pub fn add_line(&mut self, t: &str, up: bool) {
        if self.0.len() >= MOST {
            return;
        }
        let c = if up { self.0[0] } else { self.0[self.0.len() - 1] };
        let want = c.want.unwrap_or_else(|| col(t, c.head));
        if let Some(at) = if up { above(t, c.head, want) } else { below(t, c.head, want) } {
            self.add(at, at, Some(want));
        }
    }

    /// With nothing picked: the words at the carets. Else the next place
    /// of the last one's text (round from the top) is picked too.
    pub fn add_next(&mut self, t: &str) {
        if self.pick_words(t) {
            return;
        }
        let m = self.main().range();
        let all = same(t, &m);
        let free = |r: &&Range<usize>| !self.0.iter().any(|c| c.range().start < r.end && r.start < c.range().end);
        if let Some(r) = all.iter().filter(free).find(|r| r.start >= m.end).or_else(|| all.iter().find(free)) {
            self.add(r.start, r.end, None);
        }
    }

    /// Every place of the last one's text (or of the word there).
    pub fn add_all(&mut self, t: &str) {
        let m = self.main();
        let r = if m.range().is_empty() { word_at(t, m.head) } else { Some(m.range()) };
        let Some(r) = r else { return };
        let turn = self.0.len() as u32;
        self.0 = same(t, &r).into_iter().enumerate().map(|(i, x)| Caret { anchor: x.start, head: x.end, want: None, turn: if x == r { u32::MAX / 2 } else { turn + i as u32 } }).collect();
        if self.0.is_empty() {
            *self = Carets::one(r.start, r.end);
        }
    }

    fn pick_words(&mut self, t: &str) -> bool {
        if self.0.iter().any(|c| !c.range().is_empty()) {
            return false;
        }
        for c in &mut self.0 {
            if let Some(r) = word_at(t, c.head) {
                *c = Caret { anchor: r.start, head: r.end, want: None, ..*c };
            }
        }
        self.settle();
        true
    }

    /// The last one added goes.
    pub fn drop_last(&mut self) {
        if self.0.len() > 1 {
            let t = self.main().turn;
            self.0.retain(|c| c.turn != t);
        }
    }

    pub fn go(&mut self, t: &str, m: Move, pick: bool) {
        for c in &mut self.0 {
            let r = c.range();
            let h = c.head;
            *c = match m {
                // (A pick let go: to its side.)
                Move::Left if !pick && !r.is_empty() => c.to(r.start, false),
                Move::Right if !pick && !r.is_empty() => c.to(r.end, false),
                Move::Left => c.to(before(t, h), pick),
                Move::Right => c.to(after(t, h), pick),
                Move::WordLeft => c.to(word_before(t, h), pick),
                Move::WordRight => c.to(word_after(t, h), pick),
                Move::Home => c.to(line_start(t, h), pick),
                Move::End => c.to(line_end(t, h), pick),
                Move::Up | Move::Down => {
                    let want = c.want.unwrap_or_else(|| col(t, h));
                    let to = if m == Move::Up { above(t, h, want).unwrap_or(0) } else { below(t, h, want).unwrap_or(t.len()) };
                    Caret { want: Some(want), ..c.to(to, pick) }
                }
            };
        }
        self.settle();
    }

    /// What's picked, a line each.
    pub fn text(&self, t: &str) -> String {
        self.0.iter().filter(|c| !c.range().is_empty()).map(|c| &t[c.range()]).collect::<Vec<_>>().join("\n")
    }

    /// What a paste puts in: as many lines as carets, one each; else all
    /// of it on each.
    pub fn pieces(&self, paste: &str) -> Vec<String> {
        let lines: Vec<&str> = paste.strip_suffix('\n').unwrap_or(paste).split('\n').map(|l| l.trim_end_matches('\r')).collect();
        if lines.len() == self.0.len() { lines.into_iter().map(String::from).collect() } else { vec![paste.replace("\r\n", "\n")] }
    }

    /// Does it at every caret; the replacements made (by place, as of the
    /// text before).
    pub fn edit(&mut self, t: &mut String, e: &Edit) -> Vec<(Range<usize>, String)> {
        if let Edit::Untab { tab } = e {
            return self.shift_lines(t, *tab, true);
        }
        if let Edit::Tab { tab } = e {
            if self.0.iter().any(|c| t[c.range()].contains('\n')) {
                return self.shift_lines(t, *tab, false);
            }
        }
        let mut edits: Vec<(Range<usize>, String)> = Vec::with_capacity(self.0.len());
        let mut out: Vec<Caret> = Vec::with_capacity(self.0.len());
        let (mut d, mut last) = (0isize, 0usize);
        for (i, c) in self.0.iter().enumerate() {
            // (What's replaced, with what, the pick after from its start.)
            let (mut r, with, sel) = piece(t, c.range(), e, i);
            // (Two carets' deletions may reach over each other.)
            r.start = r.start.max(last);
            r.end = r.end.max(r.start);
            last = r.end;
            let base = (r.start as isize + d) as usize;
            let sel = (sel.0.min(with.len()), sel.1.min(with.len()));
            out.push(Caret { anchor: base + sel.0, head: base + sel.1, want: None, turn: c.turn });
            d += with.len() as isize - r.len() as isize;
            edits.push((r, with));
        }
        edits.retain(|(r, w)| t[r.clone()] != **w);
        apply(t, &edits);
        self.0 = out;
        self.settle();
        edits
    }

    fn shift_lines(&mut self, t: &mut String, tab: usize, back: bool) -> Vec<(Range<usize>, String)> {
        let mut starts: Vec<usize> = Vec::new();
        for c in &self.0 {
            let r = c.range();
            // (A pick ending at a line's start doesn't touch that line.)
            let end = if r.end > r.start && t[..r.end].ends_with('\n') { r.end - 1 } else { r.end };
            let mut ls = line_start(t, r.start);
            loop {
                if starts.last().is_none_or(|&l| l < ls) {
                    starts.push(ls);
                }
                let e = line_end(t, ls);
                if e >= end {
                    break;
                }
                ls = e + 1;
            }
        }
        let edits: Vec<(Range<usize>, String)> = starts
            .into_iter()
            .filter_map(|ls| {
                let line = &t[ls..line_end(t, ls)];
                if !back {
                    return (!line.trim().is_empty()).then(|| (ls..ls, " ".repeat(tab)));
                }
                let n = if line.starts_with('\t') { 1 } else { line.len() - line.trim_start_matches(' ').len() }.min(tab);
                (n > 0).then(|| (ls..ls + n, String::new()))
            })
            .collect();
        for c in &mut self.0 {
            let r = c.range();
            (c.anchor, c.head) = (moved(&edits, c.anchor, c.anchor > r.start || r.is_empty()), moved(&edits, c.head, c.head > r.start || r.is_empty()));
            c.want = None;
        }
        apply(t, &edits);
        self.settle();
        edits
    }
}

fn apply(t: &mut String, edits: &[(Range<usize>, String)]) {
    if edits.is_empty() {
        return;
    }
    let mut new = String::with_capacity(t.len() + edits.iter().map(|e| e.1.len()).sum::<usize>());
    let mut at = 0;
    for (r, with) in edits {
        new.push_str(&t[at..r.start]);
        new.push_str(with);
        at = r.end;
    }
    new.push_str(&t[at..]);
    *t = new;
}

/// One caret's edit: what's replaced, with what, (anchor, head) after, from
/// its start.
fn piece(t: &str, r: Range<usize>, e: &Edit, i: usize) -> (Range<usize>, String, (usize, usize)) {
    let put = |r: Range<usize>, s: String| {
        let n = s.len();
        (r, s, (n, n))
    };
    let (a, b) = (r.start, r.end);
    match e {
        Edit::Type(s, pairs) => {
            let mut it = s.chars();
            if let (true, Some(ch), None) = (*pairs, it.next(), it.next()) {
                let next = t[b..].chars().next();
                let prev = t[..a].chars().next_back();
                let room = next.is_none_or(|n| n.is_whitespace() || ")],;".contains(n));
                match ch {
                    ')' | ']' | '\'' | '"' if a == b && next == Some(ch) => return put(a..a + 1, s.clone()),
                    '(' | '[' => {
                        let close = if ch == '(' { ')' } else { ']' };
                        if a != b {
                            return (r.clone(), format!("{ch}{}{close}", &t[r]), (1, 1 + b - a));
                        }
                        if room {
                            return (r, format!("{ch}{close}"), (1, 1));
                        }
                    }
                    '\'' | '"' if a == b && room && prev.is_none_or(|c| !c.is_alphanumeric() && c != ch) => return (r, format!("{ch}{ch}"), (1, 1)),
                    _ => {}
                }
            }
            put(r, s.clone())
        }
        Edit::Paste(p) => put(r, p.get(i).or(p.first()).cloned().unwrap_or_default()),
        Edit::Backspace { .. } | Edit::Delete { .. } if a != b => put(r, String::new()),
        Edit::Backspace { word: true, .. } => put(word_before(t, a)..a, String::new()),
        Edit::Backspace { pairs, .. } => {
            let pair = a > 0 && matches!(t.get(a - 1..a + 1), Some("()" | "[]" | "''" | "\"\""));
            put(before(t, a)..if *pairs && pair { a + 1 } else { a }, String::new())
        }
        Edit::Delete { word } => put(a..if *word { word_after(t, a) } else { after(t, a) }, String::new()),
        Edit::Enter { tab } => {
            let s = crate::editor::new_line(t, a, b, *tab);
            let at = s.find("$0").unwrap_or(s.len());
            (r, s.replacen("$0", "", 1), (at, at))
        }
        Edit::Tab { tab } => put(r, " ".repeat(tab - col(t, a) % tab)),
        Edit::Untab { .. } => put(a..a, String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `|` a caret, `[…]` a pick (head at its end); the last is the main.
    fn parse(s: &str) -> (String, Carets) {
        let (mut t, mut v, mut from) = (String::new(), Vec::new(), None);
        for c in s.chars() {
            match c {
                '|' => v.push((t.len(), t.len())),
                '⟦' => from = Some(t.len()),
                '⟧' => v.push((from.take().unwrap(), t.len())),
                _ => t.push(c),
            }
        }
        let c = v.into_iter().enumerate().map(|(i, (anchor, head))| Caret { anchor, head, want: None, turn: i as u32 }).collect();
        (t, Carets(c))
    }

    fn show(t: &str, c: &Carets) -> String {
        let mut s = t.to_string();
        for c in c.0.iter().rev() {
            let r = c.range();
            if r.is_empty() {
                s.insert(r.start, '|');
            } else {
                s.insert(r.end, '⟧');
                s.insert(r.start, '⟦');
            }
        }
        s
    }

    fn after_edits(s: &str, e: &[Edit]) -> String {
        let (mut t, mut c) = parse(s);
        for e in e {
            let old = t.clone();
            let ed = c.edit(&mut t, e);
            let mut again = old;
            apply(&mut again, &ed);
            assert_eq!(again, t);
            assert!(c.fit(&t));
        }
        show(&t, &c)
    }

    fn ty(s: &str) -> Edit {
        Edit::Type(s.into(), true)
    }

    const BACK: Edit = Edit::Backspace { word: false, pairs: true };

    #[test]
    fn typing_and_deleting() {
        assert_eq!(after_edits("a|, b|, ё|", &[ty("x"), ty("ж")]), "axж|, bxж|, ёxж|");
        assert_eq!(after_edits("⟦id⟧, ⟦id⟧", &[ty("n")]), "n|, n|");
        assert_eq!(after_edits("aё| bж|", &[BACK]), "a| b|");
        assert_eq!(after_edits("|aё |bж", &[Edit::Delete { word: false }]), "|ё |ж");
        // Come together: one.
        assert_eq!(after_edits("a|b|c", &[BACK]), "|c");
        assert_eq!(after_edits("a|b|c", &[Edit::Delete { word: false }]), "a|");
        assert_eq!(after_edits("foo bar| foo baz|", &[Edit::Backspace { word: true, pairs: true }]), "foo | foo |");
        assert_eq!(after_edits("ab|cd|", &[Edit::Backspace { word: true, pairs: true }]), "|");
        assert_eq!(after_edits("|a  b\n|c", &[Edit::Delete { word: true }]), "|b\n|");
    }

    #[test]
    fn pairs() {
        assert_eq!(after_edits("f|, g|", &[ty("("), ty("a"), ty(")")]), "f(a)|, g(a)|");
        assert_eq!(after_edits("f|, g|", &[ty("("), BACK]), "f|, g|");
        assert_eq!(after_edits("⟦a⟧, ⟦b⟧", &[ty("(")]), "(⟦a⟧), (⟦b⟧)");
        assert_eq!(after_edits(" |, |", &[ty("'"), ty("x"), ty("'")]), " 'x'|, 'x'|");
        assert_eq!(after_edits("|, |", &[Edit::Type("(".into(), false)]), "(|, (|");
    }

    #[test]
    fn lines() {
        assert_eq!(after_edits("  a|b\nc|d", &[Edit::Enter { tab: 2 }]), "  a\n  |b\nc\n|d");
        assert_eq!(after_edits("a|b\nabc|d", &[Edit::Tab { tab: 4 }]), "a   |b\nabc |d");
        assert_eq!(after_edits("⟦a\nb⟧\n\nc|", &[Edit::Tab { tab: 2 }]), "⟦  a\n  b⟧\n\n  c|");
        assert_eq!(after_edits("    a|\n b|\n|c", &[Edit::Untab { tab: 2 }]), "  a|\nb|\n|c");
        assert_eq!(after_edits("  |  a|", &[Edit::Untab { tab: 2 }]), "|  a|");
    }

    #[test]
    fn pasting() {
        let (mut t, mut c) = parse("a|\nb|");
        assert_eq!(c.pieces("1\r\n2\n"), ["1", "2"]);
        let p = Edit::Paste(c.pieces("1\n2"));
        c.edit(&mut t, &p);
        assert_eq!(t, "a1\nb2");
        let p = Edit::Paste(c.pieces("x\ny\nz"));
        c.edit(&mut t, &p);
        assert_eq!(show(&t, &c), "a1x\ny\nz|\nb2x\ny\nz|");
        assert_eq!(parse("⟦a⟧ ⟦b⟧ |").1.text("a b "), "a\nb");
    }

    #[test]
    fn moving() {
        let go = |s: &str, m: &[(Move, bool)]| {
            let (t, mut c) = parse(s);
            m.iter().for_each(|(m, p)| c.go(&t, *m, *p));
            show(&t, &c)
        };
        assert_eq!(go("a|ё b|c", &[(Move::Right, false)]), "aё| bc|");
        assert_eq!(go("⟦ab⟧ ⟦cd⟧", &[(Move::Left, false)]), "|ab |cd");
        assert_eq!(go("|foo.bar |x", &[(Move::WordRight, true)]), "⟦foo⟧.bar ⟦x⟧");
        assert_eq!(go("foo.bar|", &[(Move::WordLeft, false), (Move::WordLeft, false)]), "foo|.bar");
        // The column's kept over a short line.
        assert_eq!(go("abcd|\na\nabcde|f", &[(Move::Down, false), (Move::Down, false)]), "abcd\na\nabcd|ef|");
        assert_eq!(go("ab|c\nde|f", &[(Move::Home, true)]), "⟦ab⟧c\n⟦de⟧f");
        assert_eq!(go("ab|c\nde|f", &[(Move::End, false)]), "abc|\ndef|");
        assert_eq!(go("a|b|", &[(Move::Home, false)]), "|ab");
    }

    #[test]
    fn same_words() {
        let t = "select id, ID, o.id, grid, id_x from t where id = 1";
        let mut c = Carets::one(8, 8);
        c.add_next(t);
        assert_eq!(show(t, &c), "select ⟦id⟧, ID, o.id, grid, id_x from t where id = 1");
        c.add_next(t);
        c.add_next(t);
        assert_eq!(show(t, &c), "select ⟦id⟧, ⟦ID⟧, o.⟦id⟧, grid, id_x from t where id = 1");
        assert_eq!(&t[c.main().range()], "id");
        c.drop_last();
        assert_eq!(&t[c.main().range()], "ID");
        for _ in 0..5 {
            c.add_next(t);
        }
        assert_eq!(c.len(), 4);
        let mut all = Carets::one(8, 8);
        all.add_all(t);
        assert_eq!(show(t, &all), show(t, &c));
        assert_eq!(all.main().range(), 7..9);
        // A part of a word: anywhere. Round from the top.
        let mut c = Carets::one(23, 25);
        c.add_next("select id, ID, o.id, grid, id_x");
        assert_eq!(c.len(), 2);
        let mut c = Carets::one(0, 4);
        c.add_next("ёж ЁЖ İx");
        assert_eq!(c.len(), 2);
    }

    #[test]
    fn added_by_line_and_click() {
        let t = "abcd\na\nabcd";
        let mut c = Carets::one(3, 3);
        c.add_line(t, false);
        c.add_line(t, false);
        c.add_line(t, false);
        assert_eq!(show(t, &c), "abc|d\na|\nabc|d");
        c.toggle(6);
        assert_eq!(show(t, &c), "abc|d\na\nabc|d");
        c.toggle(0);
        assert_eq!((c.len(), c.main().head), (3, 0));
        let mut one = Carets::one(1, 1);
        one.toggle(1);
        one.add_line("ab", true);
        assert_eq!(one.len(), 1);
    }

    /// Any keys in any order: the places stay in the text, apart.
    #[test]
    fn whatever_is_done() {
        let t0 = "select ё, (id) from t\n  where 'x' = \"y\"\n\n\tand id in (1, 2);\n";
        let mut seed = 7u64;
        let mut rnd = |n: u64| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        for _ in 0..400 {
            let mut t = t0.to_string();
            let at = t.char_indices().nth(rnd(t.chars().count() as u64) as usize).unwrap().0;
            let mut c = Carets::one(at, at);
            for _ in 0..25 {
                match rnd(18) {
                    0 => c.add_line(&t, false),
                    1 => c.add_line(&t, true),
                    2 => c.add_next(&t),
                    3 => c.add_all(&t),
                    4 => {
                        let at = t.char_indices().nth(rnd(t.chars().count() as u64 + 1) as usize).map_or(t.len(), |x| x.0);
                        c.toggle(at);
                    }
                    5 => c.drop_last(),
                    k @ 6..=8 => {
                        let m = [Move::Left, Move::Right, Move::WordLeft, Move::WordRight, Move::Up, Move::Down, Move::Home, Move::End][rnd(8) as usize];
                        c.go(&t, m, k == 6);
                    }
                    k => {
                        let w = rnd(2) == 0;
                        let e = match k {
                            9 => ty("ё"),
                            10 => ty("("),
                            11 => ty("'"),
                            12 => BACK,
                            13 => Edit::Backspace { word: w, pairs: w },
                            14 => Edit::Delete { word: w },
                            15 => Edit::Enter { tab: 4 },
                            16 => Edit::Tab { tab: 4 },
                            _ => Edit::Untab { tab: 4 },
                        };
                        c.edit(&mut t, &e);
                    }
                }
                assert!(c.fit(&t) && c.len() > 0, "{t:?} {c:?}");
                assert!(c.0.windows(2).all(|w| w[0].range().end <= w[1].range().start && w[0].range() != w[1].range()), "{t:?} {c:?}");
                assert!(t.len() < 100_000);
            }
        }
    }
}
