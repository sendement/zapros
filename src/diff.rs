//! What differs between two things: texts line by line (and word by word
//! inside a changed line), two plans step by step, two results row by row
//! by a key — the columns one lacks, the rows only one has, the fields
//! that differ.

use std::collections::HashMap;
use std::ops::Range;

use crate::db::Table;
use crate::plan::Plan;

/// A line of the two sides, side by side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Same(usize, usize),
    /// Only on the left.
    Del(usize),
    /// Only on the right.
    Add(usize),
    /// A line changed: the left's in place of the right's.
    Change(usize, usize),
}

/// The longest common run of `a` and `b` by `eq`: pairs of indexes.
fn lcs<T>(a: &[T], b: &[T], eq: impl Fn(&T, &T) -> bool) -> Vec<(usize, usize)> {
    // The ends that agree, kept out of the table.
    let mut pre = 0;
    while pre < a.len() && pre < b.len() && eq(&a[pre], &b[pre]) {
        pre += 1;
    }
    let mut suf = 0;
    while suf < a.len() - pre && suf < b.len() - pre && eq(&a[a.len() - 1 - suf], &b[b.len() - 1 - suf]) {
        suf += 1;
    }
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    let mut out: Vec<(usize, usize)> = (0..pre).map(|i| (i, i)).collect();
    // (Too big a middle for the table: nothing in common there.)
    if !am.is_empty() && !bm.is_empty() && am.len() * bm.len() <= 6_000_000 {
        let (n, m) = (am.len(), bm.len());
        let mut t = vec![0u32; (n + 1) * (m + 1)];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                t[i * (m + 1) + j] = if eq(&am[i], &bm[j]) { t[(i + 1) * (m + 1) + j + 1] + 1 } else { t[(i + 1) * (m + 1) + j].max(t[i * (m + 1) + j + 1]) };
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < n && j < m {
            if eq(&am[i], &bm[j]) {
                out.push((pre + i, pre + j));
                i += 1;
                j += 1;
            } else if t[(i + 1) * (m + 1) + j] >= t[i * (m + 1) + j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    out.extend((0..suf).map(|k| (a.len() - suf + k, b.len() - suf + k)));
    out
}

/// Pairs into side-by-side lines: what's between two common ones goes as
/// changes (left beside right), the rest as only one side's.
fn align(n: usize, m: usize, common: &[(usize, usize)]) -> Vec<Line> {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    for &(ci, cj) in common.iter().chain(std::iter::once(&(n, m))) {
        let (dl, dr) = (ci - i, cj - j);
        for k in 0..dl.max(dr) {
            out.push(match (k < dl, k < dr) {
                (true, true) => Line::Change(i + k, j + k),
                (true, false) => Line::Del(i + k),
                _ => Line::Add(j + k),
            });
        }
        if ci < n {
            out.push(Line::Same(ci, cj));
        }
        (i, j) = (ci + 1, cj + 1);
    }
    out
}

/// The lines in common. Long texts are cut at the lines each has once
/// (the longest run of them in both), so the table stays small.
fn common_lines(a: &[&str], b: &[&str], off: (usize, usize), out: &mut Vec<(usize, usize)>) {
    let eq = |x: &&str, y: &&str| x.trim_end() == y.trim_end();
    let pre = a.iter().zip(b).take_while(|(x, y)| eq(x, y)).count();
    let suf = a[pre..].iter().rev().zip(b[pre..].iter().rev()).take_while(|(x, y)| eq(x, y)).count();
    let (am, bm) = (&a[pre..a.len() - suf], &b[pre..b.len() - suf]);
    out.extend((0..pre).map(|i| (off.0 + i, off.1 + i)));
    let mid = (off.0 + pre, off.1 + pre);
    if am.len() * bm.len() <= 2_000_000 {
        out.extend(lcs(am, bm, eq).into_iter().map(|(i, j)| (mid.0 + i, mid.1 + j)));
    } else {
        // Lines once here and once there, by their place here.
        let mut seen: HashMap<&str, ([usize; 2], [usize; 2])> = HashMap::new();
        for (k, side) in [am, bm].into_iter().enumerate() {
            for (i, s) in side.iter().enumerate() {
                let e = seen.entry(s.trim_end()).or_default();
                e.0[k] += 1;
                e.1[k] = i;
            }
        }
        let mut once: Vec<(usize, usize)> = seen.into_values().filter(|e| e.0 == [1, 1]).map(|e| (e.1[0], e.1[1])).collect();
        once.sort_unstable();
        // The longest run going down on both sides.
        let mut tails: Vec<usize> = Vec::new();
        let mut back = vec![usize::MAX; once.len()];
        for (k, p) in once.iter().enumerate() {
            let at = tails.partition_point(|&t| once[t].1 < p.1);
            if at > 0 {
                back[k] = tails[at - 1];
            }
            if at == tails.len() { tails.push(k) } else { tails[at] = k }
        }
        let mut run = Vec::new();
        let mut k = tails.last().copied().unwrap_or(usize::MAX);
        while k != usize::MAX {
            run.push(once[k]);
            k = back[k];
        }
        run.reverse();
        let (mut i, mut j) = (0, 0);
        // (None: nothing in common in between.)
        if !run.is_empty() {
            for (x, y) in run {
                common_lines(&am[i..x], &bm[j..y], (mid.0 + i, mid.1 + j), out);
                out.push((mid.0 + x, mid.1 + y));
                (i, j) = (x + 1, y + 1);
            }
            common_lines(&am[i..], &bm[j..], (mid.0 + i, mid.1 + j), out);
        }
    }
    out.extend((0..suf).map(|k| (off.0 + a.len() - suf + k, off.1 + b.len() - suf + k)));
}

/// The lines to show of a comparison with long stretches alike left out:
/// each line, or how many are skipped.
pub fn folded(lines: &[Line], around: usize) -> Vec<Result<Line, usize>> {
    let mut keep = vec![false; lines.len()];
    for (i, l) in lines.iter().enumerate() {
        if !matches!(l, Line::Same(..)) {
            let to = (i + around + 1).min(lines.len());
            keep[i.saturating_sub(around)..to].fill(true);
        }
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let n = keep[i..].iter().take_while(|k| !**k).count();
        // (One or two: shown, as long as the note about them.)
        if n > 2 {
            out.push(Err(n));
            i += n;
            continue;
        }
        out.push(Ok(lines[i].clone()));
        i += 1;
    }
    out
}

/// Two texts line by line (trailing spaces aside).
pub fn lines(a: &str, b: &str) -> Vec<Line> {
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let mut common = Vec::new();
    common_lines(&la, &lb, (0, 0), &mut common);
    align(la.len(), lb.len(), &common)
}

/// Words and signs of a line, as byte ranges.
fn tokens(s: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (i, c) in s.char_indices() {
        let word = c.is_alphanumeric() || c == '_';
        match (word, start) {
            (true, None) => start = Some(i),
            (false, Some(st)) => {
                out.push(st..i);
                start = None;
            }
            _ => {}
        }
        if !word && !c.is_whitespace() {
            out.push(i..i + c.len_utf8());
        }
    }
    if let Some(st) = start {
        out.push(st..s.len());
    }
    out
}

/// What differs inside a changed line: the left's and the right's ranges.
pub fn words(a: &str, b: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (ta, tb) = (tokens(a), tokens(b));
    let common = lcs(&ta, &tb, |x, y| a[x.clone()] == b[y.clone()]);
    let (mut ka, mut kb) = (vec![false; ta.len()], vec![false; tb.len()]);
    for (i, j) in common {
        ka[i] = true;
        kb[j] = true;
    }
    let pick = |t: &[Range<usize>], k: &[bool]| t.iter().zip(k).filter(|(_, k)| !**k).map(|(r, _)| r.clone()).collect::<Vec<_>>();
    (pick(&ta, &ka), pick(&tb, &kb))
}

/// The two plans' steps side by side: the same step (what it does, on
/// what) paired, the rest one side's.
pub fn plans(a: &Plan, b: &Plan) -> Vec<(Option<usize>, Option<usize>)> {
    let (oa, ob) = (a.order(), b.order());
    let key = |p: &Plan, i: usize| format!("{}\u{1}{}", p.nodes[i].op.to_lowercase(), p.nodes[i].object.to_lowercase());
    let (ka, kb): (Vec<String>, Vec<String>) = (oa.iter().map(|&i| key(a, i)).collect(), ob.iter().map(|&i| key(b, i)).collect());
    let common = lcs(&ka, &kb, |x, y| x == y);
    align(oa.len(), ob.len(), &common)
        .into_iter()
        .flat_map(|l| match l {
            Line::Same(i, j) => vec![(Some(oa[i]), Some(ob[j]))],
            Line::Del(i) => vec![(Some(oa[i]), None)],
            Line::Add(j) => vec![(None, Some(ob[j]))],
            // (Another step in its place: each on its own line.)
            Line::Change(i, j) => vec![(Some(oa[i]), None), (None, Some(ob[j]))],
        })
        .collect()
}

/// A row on both sides whose fields differ.
#[derive(Clone, Debug, PartialEq)]
pub struct RowChange {
    pub left: usize,
    pub right: usize,
    /// (column, the left's value, the right's).
    pub cells: Vec<(String, Option<String>, Option<String>)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct DataDiff {
    pub only_left_cols: Vec<String>,
    pub only_right_cols: Vec<String>,
    /// The key the rows were matched by (columns' names).
    pub key: Vec<String>,
    /// Picked by itself (not given).
    pub key_auto: bool,
    /// The whole row is the key: rows are there or not, never "changed".
    pub whole_row: bool,
    pub only_left: Vec<usize>,
    pub only_right: Vec<usize>,
    pub changed: Vec<RowChange>,
    pub same: usize,
    /// Keys more than once on a side (matched in order).
    pub repeated: usize,
}

impl DataDiff {
    pub fn equal(&self) -> bool {
        self.only_left_cols.is_empty() && self.only_right_cols.is_empty() && self.only_left.is_empty() && self.only_right.is_empty() && self.changed.is_empty()
    }
}

/// Two values the same: as text, or as numbers ("10.5" and "10.50").
pub fn same_value(a: &Option<String>, b: &Option<String>) -> bool {
    match (a, b) {
        (Some(x), Some(y)) => x == y || x.trim().parse::<f64>().ok().zip(y.trim().parse::<f64>().ok()).is_some_and(|(p, q)| p == q),
        (None, None) => true,
        _ => false,
    }
}

/// Two results compared: columns by name (any case); rows by `key`
/// (columns' names; empty: the first common column when its values are
/// unique on both sides, else the whole row).
pub fn data(l: &Table, r: &Table, key: &[String]) -> DataDiff {
    let low = |s: &str| s.to_lowercase();
    let mut d = DataDiff::default();
    let rcol = |name: &str| r.cols.iter().position(|c| low(&c.name) == low(name));
    let common: Vec<(usize, usize)> = l.cols.iter().enumerate().filter_map(|(i, c)| rcol(&c.name).map(|j| (i, j))).collect();
    d.only_left_cols = l.cols.iter().filter(|c| rcol(&c.name).is_none()).map(|c| c.name.clone()).collect();
    d.only_right_cols = r.cols.iter().filter(|c| !l.cols.iter().any(|x| low(&x.name) == low(&c.name))).map(|c| c.name.clone()).collect();
    if common.is_empty() {
        d.only_left = (0..l.rows.len()).collect();
        d.only_right = (0..r.rows.len()).collect();
        return d;
    }
    let unique = |t: &Table, c: usize| {
        let mut seen = std::collections::HashSet::new();
        t.rows.iter().all(|row| row.get(c).cloned().flatten().is_some_and(|v| seen.insert(v)))
    };
    // The key's columns: (left, right) indexes.
    let given: Vec<(usize, usize)> = key.iter().filter(|k| !k.trim().is_empty()).filter_map(|k| common.iter().copied().find(|(i, _)| low(&l.cols[*i].name) == low(k.trim()))).collect();
    let kc: Vec<(usize, usize)> = if !given.is_empty() {
        given
    } else {
        d.key_auto = true;
        let (i, j) = common[0];
        if unique(l, i) && unique(r, j) { vec![(i, j)] } else { common.clone() }
    };
    d.whole_row = kc.len() == common.len();
    d.key = kc.iter().map(|(i, _)| l.cols[*i].name.clone()).collect();
    // (Numbers as numbers in the key too: 1 and 1.0 are one.)
    let norm = |v: &Option<String>| match v {
        None => "\u{0}NULL".to_string(),
        Some(s) => s.trim().parse::<f64>().map_or_else(|_| s.clone(), |f| format!("{f}")),
    };
    let key_of = |row: &Vec<Option<String>>, right: bool| kc.iter().map(|(i, j)| norm(&row.get(if right { *j } else { *i }).cloned().flatten())).collect::<Vec<_>>().join("\u{1}");
    let mut on_right: HashMap<String, Vec<usize>> = HashMap::new();
    for (k, row) in r.rows.iter().enumerate() {
        on_right.entry(key_of(row, true)).or_default().push(k);
    }
    d.repeated = on_right.values().filter(|v| v.len() > 1).map(|v| v.len() - 1).sum();
    let mut used = vec![false; r.rows.len()];
    for (k, row) in l.rows.iter().enumerate() {
        let hit = on_right.get_mut(&key_of(row, false)).and_then(|v| if v.is_empty() { None } else { Some(v.remove(0)) });
        let Some(rk) = hit else {
            d.only_left.push(k);
            continue;
        };
        used[rk] = true;
        let other = &r.rows[rk];
        let cells: Vec<(String, Option<String>, Option<String>)> = common
            .iter()
            .filter(|(i, j)| !kc.contains(&(*i, *j)))
            .filter_map(|(i, j)| {
                let (a, b) = (row.get(*i).cloned().flatten(), other.get(*j).cloned().flatten());
                (!same_value(&a, &b)).then(|| (l.cols[*i].name.clone(), a, b))
            })
            .collect();
        if cells.is_empty() {
            d.same += 1;
        } else {
            d.changed.push(RowChange { left: k, right: rk, cells });
        }
    }
    d.only_right = (0..r.rows.len()).filter(|k| !used[*k]).collect();
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Col;

    fn table(cols: &[&str], rows: &[&[&str]]) -> Table {
        Table {
            cols: cols.iter().map(|c| Col { name: c.to_string(), ..Default::default() }).collect(),
            rows: rows.iter().map(|r| r.iter().map(|v| if *v == "NULL" { None } else { Some(v.to_string()) }).collect()).collect(),
            more: false,
        }
    }

    #[test]
    fn long_texts_changed_at_both_ends() {
        let a: Vec<String> = (0..4000).map(|i| if i % 5 == 0 { "end;".into() } else { format!("  line {i};") }).collect();
        let mut b = a.clone();
        b[1] = "  line one;".into();
        b.remove(2000);
        b.insert(3000, "  added;".into());
        b[3998] = "  last;".into();
        let l = lines(&a.join("\n"), &b.join("\n"));
        let n = l.iter().filter(|l| !matches!(l, Line::Same(..))).count();
        assert_eq!(n, 4, "{:?}", l.iter().filter(|l| !matches!(l, Line::Same(..))).collect::<Vec<_>>());
        let f = folded(&l, 3);
        assert!(f.len() < 40 && f.iter().any(|r| matches!(r, Err(n) if *n > 900)), "{}", f.len());
        assert_eq!(f.iter().map(|r| match r { Ok(_) => 1, Err(n) => *n }).sum::<usize>(), l.len());
    }

    #[test]
    fn texts() {
        let a = "select id, total\nfrom orders\nwhere total > 10\norder by id";
        let b = "select id, total, note\nfrom orders\nwhere total > 10\n  and note is not null\norder by id";
        assert_eq!(lines(a, b), [Line::Change(0, 0), Line::Same(1, 1), Line::Same(2, 2), Line::Add(3), Line::Same(3, 4)]);
        let (l, r) = words("select id, total", "select id, total, note");
        assert!(l.is_empty());
        assert_eq!(r.iter().map(|x| &"select id, total, note"[x.clone()]).collect::<Vec<_>>(), [",", "note"]);
        assert_eq!(lines("a\nb", "a\nb"), [Line::Same(0, 0), Line::Same(1, 1)]);
        assert_eq!(lines("x", ""), [Line::Del(0)]);
    }

    #[test]
    fn results_by_key() {
        let l = table(&["id", "name", "total"], &[&["1", "Анна", "10.50"], &["2", "Bob", "7"], &["3", "Карл", "NULL"]]);
        let r = table(&["ID", "name", "total", "note"], &[&["1", "Анна", "10.5"], &["2", "Bob", "8"], &["4", "Dan", "1"]]);
        let d = data(&l, &r, &[]);
        assert_eq!(d.key, ["id"]);
        assert!(d.key_auto && !d.whole_row);
        assert_eq!(d.only_right_cols, ["note"]);
        assert_eq!(d.same, 1, "10.50 and 10.5 are one number");
        assert_eq!(d.changed, [RowChange { left: 1, right: 1, cells: vec![("total".into(), Some("7".into()), Some("8".into()))] }]);
        assert_eq!((d.only_left.as_slice(), d.only_right.as_slice()), (&[2][..], &[2][..]));
        assert!(!d.equal());
        // A key given; no unique first column: the whole row.
        let d = data(&l, &r, &["name".into()]);
        assert_eq!(d.key, ["name"]);
        let l2 = table(&["kind", "n"], &[&["a", "1"], &["a", "2"]]);
        let r2 = table(&["kind", "n"], &[&["a", "2"], &["a", "1"]]);
        let d = data(&l2, &r2, &[]);
        assert!(d.whole_row && d.equal(), "{d:?}");
        assert!(data(&l2, &l2, &[]).equal());
    }

    #[test]
    fn plans_aligned() {
        use crate::plan::{Node, Plan};
        let mk = |ops: &[(&str, &str, usize)]| {
            let mut p = Plan::default();
            for (i, (op, obj, depth)) in ops.iter().enumerate() {
                p.nodes.push(Node { op: op.to_string(), object: obj.to_string(), depth: *depth, ..Default::default() });
                if *depth == 0 {
                    p.roots.push(i);
                } else {
                    let parent = (0..i).rev().find(|&k| p.nodes[k].depth < *depth).unwrap();
                    p.nodes[parent].children.push(i);
                }
            }
            p
        };
        let a = mk(&[("Hash Join", "", 0), ("Seq Scan", "orders o", 1), ("Seq Scan", "customers c", 1)]);
        let b = mk(&[("Hash Join", "", 0), ("Index Scan", "orders o", 1), ("Seq Scan", "customers c", 1)]);
        assert_eq!(plans(&a, &b), [(Some(0), Some(0)), (Some(1), None), (None, Some(1)), (Some(2), Some(2))]);
    }
}
