//! A card's text: its tab's notebook as one Markdown text, the SQL cells as
//! ```sql blocks. Typed in the card it goes back to the cells, those
//! untouched staying what they were (their results, labels, sessions).

use crate::config::{Cell, CellKind, Notebook, Tab};

/// A piece of the text: Markdown, or a block of SQL.
#[derive(Clone, Debug, PartialEq)]
pub struct Bit {
    pub kind: CellKind,
    pub text: String,
}

/// A fence line's backticks and what follows them.
fn fence(line: &str) -> Option<(usize, &str)> {
    let l = line.trim();
    let n = l.chars().take_while(|c| *c == '`').count();
    (n >= 3 && !l[n..].contains('`')).then(|| (n, l[n..].trim()))
}

fn is_sql(info: &str) -> bool {
    info.eq_ignore_ascii_case("sql")
}

/// The line closing a fence of `n` opened just before `from`.
fn closing(lines: &[&str], from: usize, n: usize) -> Option<usize> {
    (from..lines.len()).find(|k| fence(lines[*k]).is_some_and(|(m, info)| m >= n && info.is_empty()))
}

/// The text's pieces; a block not closed (yet) is still Markdown.
pub fn parse(text: &str) -> Vec<Bit> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut out = Vec::new();
    let mut md: Vec<&str> = Vec::new();
    let flush = |md: &mut Vec<&str>, out: &mut Vec<Bit>| {
        let s = std::mem::take(md).join("\n");
        if !s.trim().is_empty() {
            out.push(Bit { kind: CellKind::Markdown, text: s.trim_matches('\n').to_string() });
        }
    };
    let mut k = 0;
    while k < lines.len() {
        let end = fence(lines[k]).and_then(|(n, info)| closing(&lines, k + 1, n).map(|e| (e, is_sql(info))));
        match end {
            Some((e, true)) => {
                flush(&mut md, &mut out);
                out.push(Bit { kind: CellKind::Sql, text: lines[k + 1..e].join("\n") });
                k = e + 1;
            }
            Some((e, false)) => {
                md.extend(&lines[k..=e]);
                k = e + 1;
            }
            None => {
                md.push(lines[k]);
                k += 1;
            }
        }
    }
    flush(&mut md, &mut out);
    out
}

/// The byte ranges of the SQL within its ```sql blocks, to colour.
pub fn sql_ranges(text: &str) -> Vec<std::ops::Range<usize>> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut at = Vec::with_capacity(lines.len() + 1);
    let mut n = 0;
    for l in &lines {
        at.push(n);
        n += l.len() + 1;
    }
    let mut out = Vec::new();
    let mut k = 0;
    while k < lines.len() {
        match fence(lines[k]).map(|(n, info)| (closing(&lines, k + 1, n), is_sql(info))) {
            Some((e, sql)) => {
                let e = e.unwrap_or(lines.len());
                if sql && e > k + 1 {
                    out.push(at[k + 1]..at[e - 1] + lines[e - 1].len());
                }
                k = e + 1;
            }
            None => k += 1,
        }
    }
    out
}

fn block(sql: &str) -> String {
    let n = sql.lines().filter_map(fence).map(|f| f.0 + 1).max().unwrap_or(3);
    let f = "`".repeat(n);
    format!("{f}sql\n{sql}\n{f}")
}

pub fn compose(cells: &[Cell]) -> String {
    cells
        .iter()
        .filter_map(|c| match c.kind {
            CellKind::Sql => Some(block(&c.text)),
            CellKind::Markdown => (!c.text.trim().is_empty()).then(|| c.text.trim_matches('\n').to_string()),
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// Whether a tab has a text of its own a card can show (not a view of what's
/// kept elsewhere).
pub fn has_text(tab: &Tab) -> bool {
    tab.board.is_none() && tab.dash.is_none() && tab.compare.is_none() && !tab.kanban
}

/// Whether it may be changed from the card (an object's code may not).
pub fn may_edit(tab: &Tab) -> bool {
    has_text(tab) && tab.lock.is_none() && tab.other.is_none()
}

/// Its card's words are the card's own: the tab can't take them (or would
/// have to become another thing: a script's file).
pub fn noted(tab: &Tab) -> bool {
    !may_edit(tab) || (!tab.is_notebook() && (tab.path.is_some() || tab.text.len() > 200_000))
}

/// Whether a card's text starts with words, as it should.
pub fn themed(text: &str) -> bool {
    parse(text).first().is_some_and(|b| b.kind == CellKind::Markdown)
}

/// A card's text to type in: its tab's, or its own words.
pub fn of(tab: &Tab) -> String {
    if noted(tab) {
        return tab.card.note.clone();
    }
    match tab.notebook.as_ref().filter(|n| n.on) {
        Some(nb) => compose(&nb.cells),
        None if tab.full_text().trim().is_empty() => String::new(),
        None => block(&tab.full_text()),
    }
}

/// The card's text back to its tab. `gone`: cells dropped so far while it's
/// typed (a fence half erased takes a block with it): they come back as they
/// were with their text. Err: the id of a cell `keep` doesn't let go.
pub fn put(tab: &mut Tab, text: &str, gone: &mut Vec<Cell>, keep: impl Fn(&str) -> bool) -> Result<(), String> {
    if noted(tab) {
        tab.card.note = text.to_string();
        return Ok(());
    }
    let bits = parse(text);
    if !tab.is_notebook() {
        // A script stays one while there's nothing but it.
        match &bits[..] {
            [] => tab.text.clear(),
            [b] if b.kind == CellKind::Sql => tab.text = b.text.clone(),
            _ => tab.notebook = Some(Notebook { on: true, cells: merge(&[], gone, bits) }),
        }
        return Ok(());
    }
    let Some(nb) = tab.notebook.as_mut() else { return Ok(()) };
    let new = merge(&nb.cells, gone, bits);
    let lost: Vec<Cell> = nb.cells.iter().filter(|c| !new.iter().any(|n| n.id == c.id)).cloned().collect();
    if let Some(c) = lost.iter().find(|c| keep(&c.id)) {
        return Err(c.id.clone());
    }
    gone.retain(|g| !new.iter().any(|n| n.id == g.id));
    gone.extend(lost.into_iter().filter(|c| !c.text.trim().is_empty()));
    nb.cells = new;
    Ok(())
}

/// Cells of `bits`: each the old one it was, or a new one.
fn merge(old: &[Cell], gone: &[Cell], bits: Vec<Bit>) -> Vec<Cell> {
    // (Markdown cells in a row are one piece in the text.)
    let mut runs: Vec<Vec<&Cell>> = Vec::new();
    for c in old {
        if c.kind == CellKind::Markdown && c.text.trim().is_empty() {
            continue;
        }
        match runs.last_mut() {
            Some(r) if c.kind == CellKind::Markdown && r[0].kind == c.kind => r.push(c),
            _ => runs.push(vec![c]),
        }
    }
    let text = |r: &[&Cell]| match r[0].kind {
        CellKind::Sql => r[0].text.clone(),
        CellKind::Markdown => r.iter().map(|c| c.text.trim_matches('\n')).collect::<Vec<_>>().join("\n\n"),
    };
    let same = |r: &[&Cell], b: &Bit| r[0].kind == b.kind && text(r) == b.text;
    // Which run each piece was: those the same at both ends, then by text
    // anywhere, then the changed ones in their order.
    let mut from: Vec<Option<usize>> = vec![None; bits.len()];
    let mut free = vec![true; runs.len()];
    let n = bits.len().min(runs.len());
    let head = (0..n).take_while(|k| same(&runs[*k], &bits[*k])).count();
    let tail = (0..n - head).take_while(|k| same(&runs[runs.len() - 1 - k], &bits[bits.len() - 1 - k])).count();
    for k in (0..head).chain(bits.len() - tail..bits.len()) {
        let r = if k < head { k } else { runs.len() + k - bits.len() };
        from[k] = Some(r);
        free[r] = false;
    }
    let middle = head..bits.len() - tail;
    for k in middle.clone() {
        if let Some(r) = (0..runs.len()).find(|r| free[*r] && same(&runs[*r], &bits[k])) {
            from[k] = Some(r);
            free[r] = false;
        }
    }
    let mut back: Vec<Option<Cell>> = vec![None; bits.len()];
    let mut spare: Vec<&Cell> = gone.iter().filter(|g| !old.iter().any(|c| c.id == g.id)).collect();
    for k in middle.clone().filter(|k| from[*k].is_none()).collect::<Vec<_>>() {
        if let Some(i) = spare.iter().position(|g| same(&[g], &bits[k])) {
            back[k] = Some(spare.remove(i).clone());
        } else if let Some(r) = (0..runs.len()).find(|r| free[*r] && runs[*r][0].kind == bits[k].kind) {
            from[k] = Some(r);
            free[r] = false;
        }
    }
    let mut out = Vec::new();
    for (k, b) in bits.into_iter().enumerate() {
        match (back[k].take(), from[k]) {
            (Some(c), _) => out.push(c),
            (None, Some(r)) if same(&runs[r], &b) => out.extend(runs[r].iter().map(|c| (*c).clone())),
            (None, Some(r)) => out.extend(share(&runs[r], b.text)),
            (None, None) => out.push(Cell { kind: b.kind, text: b.text, ..Default::default() }),
        }
    }
    if out.is_empty() {
        out.push(Cell { kind: CellKind::Markdown, text: String::new(), ..old.first().filter(|c| c.kind == CellKind::Markdown).cloned().unwrap_or_default() });
    }
    out
}

/// A changed text shared out to the run of cells it was: those before and
/// after the change keep theirs.
fn share(run: &[&Cell], text: String) -> Vec<Cell> {
    let mut mid = run;
    let mut s = text.as_str();
    let (mut a, mut z) = (Vec::new(), Vec::new());
    while mid.len() > 1 {
        let Some(rest) = s.strip_prefix(mid[0].text.trim_matches('\n')).and_then(|r| r.strip_prefix("\n\n")) else { break };
        a.push(mid[0].clone());
        (s, mid) = (rest, &mid[1..]);
    }
    while mid.len() > 1 {
        let last = mid[mid.len() - 1];
        let Some(rest) = s.strip_suffix(last.text.trim_matches('\n')).and_then(|r| r.strip_suffix("\n\n")) else { break };
        z.push(last.clone());
        (s, mid) = (rest, &mid[..mid.len() - 1]);
    }
    if !s.trim().is_empty() || (a.is_empty() && z.is_empty()) {
        let s = if mid[0].kind == CellKind::Markdown { s.trim_matches('\n') } else { s };
        a.push(Cell { text: s.to_string(), ..mid[0].clone() });
    }
    a.extend(z.into_iter().rev());
    a
}

/// Enter after "```" or "```sql": the block made whole, the caret in it.
/// None: not such a line, or its block is closed already.
pub fn open_block(text: &str, caret: usize) -> Option<(String, usize)> {
    let start = text[..caret].rfind('\n').map_or(0, |i| i + 1);
    let end = text[caret..].find('\n').map_or(text.len(), |i| caret + i);
    let line = &text[start..end];
    if !text[caret..end].trim().is_empty() {
        return None;
    }
    let (n, info) = fence(line)?;
    if !info.is_empty() && !is_sql(info) {
        return None;
    }
    // Not the closing one, nor within a block.
    let mut inside: Option<usize> = None;
    for (m, i) in text[..start].split('\n').filter_map(fence) {
        inside = match inside {
            None => Some(m),
            Some(o) if i.is_empty() && m >= o => None,
            o => o,
        };
    }
    let next = text[end..].split('\n').filter_map(fence).next();
    if inside.is_some() || next.is_some_and(|(_, i)| i.is_empty()) {
        return None;
    }
    let ticks = "`".repeat(n);
    let lead = &line[..line.len() - line.trim_start().len()];
    let top = format!("{}{lead}{ticks}sql\n", &text[..start]);
    let at = top.len();
    Some((format!("{top}\n{lead}{ticks}{}", &text[end..]), at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(kind: CellKind, text: &str) -> Cell {
        Cell { kind, text: text.into(), ..Default::default() }
    }
    const MD: CellKind = CellKind::Markdown;
    const SQL: CellKind = CellKind::Sql;

    fn book(cells: Vec<Cell>) -> Tab {
        Tab { notebook: Some(Notebook { on: true, cells }), ..Default::default() }
    }
    fn cells(t: &Tab) -> Vec<(CellKind, &str)> {
        t.notebook.as_ref().unwrap().cells.iter().map(|c| (c.kind, c.text.as_str())).collect()
    }
    fn ids(t: &Tab) -> Vec<String> {
        t.notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect()
    }

    #[test]
    fn cells_to_text_and_back() {
        let sql = "\n  select '```'\n```\nfrom t\n";
        let t = book(vec![cell(MD, "# Раз\n\nдва"), cell(MD, "три"), cell(SQL, sql), cell(SQL, ""), cell(MD, "```json\n{}\n```")]);
        let mut u = t.clone();
        put(&mut u, &of(&t), &mut Vec::new(), |_| false).unwrap();
        assert_eq!((cells(&u), ids(&u)), (cells(&t), ids(&t)));
        // Not closed: not a block yet.
        assert_eq!(parse("a\n```sql\nselect 1").len(), 1);
        assert_eq!(parse("a\n```SQL\nselect 1\n```\nb"), [Bit { kind: MD, text: "a".into() }, Bit { kind: SQL, text: "select 1".into() }, Bit { kind: MD, text: "b".into() }]);
        let s = "я\n```sql\nselect 1\n```\nb\n```sql\nx";
        assert_eq!(sql_ranges(s).into_iter().map(|r| &s[r]).collect::<Vec<_>>(), ["select 1", "x"]);
        assert!(sql_ranges("```sql\n```").is_empty());
    }

    #[test]
    fn a_change_leaves_the_rest() {
        let mut t = book(vec![cell(MD, "раз"), cell(MD, "два"), cell(MD, "три"), cell(SQL, "select 1"), cell(SQL, "select 2"), cell(MD, "конец")]);
        t.notebook.as_mut().unwrap().cells[3].labels = vec![2];
        let was = ids(&t);
        let whole = of(&t);
        let mut gone = Vec::new();
        // Every way of typing it over, letter by letter: the same cells.
        let mut s = whole.clone();
        for (from, to) in [("два", "дважды"), ("select 1", "select 10")] {
            s = s.replace(from, to);
            put(&mut t, &s, &mut gone, |_| false).unwrap();
        }
        assert_eq!(ids(&t), was);
        assert_eq!(cells(&t)[1..4], [(MD, "дважды"), (MD, "три"), (SQL, "select 10")]);
        // A fence half erased, then whole again: the block back as it was.
        let broken = s.replacen("```sql\nselect 10", "``sql\nselect 10", 1);
        put(&mut t, &broken, &mut gone, |_| false).unwrap();
        assert!(!ids(&t).contains(&was[3]));
        put(&mut t, &s, &mut gone, |_| false).unwrap();
        let nb = t.notebook.as_ref().unwrap();
        let c = nb.cells.iter().find(|c| c.id == was[3]).expect("the same cell");
        assert_eq!((c.text.as_str(), &c.labels), ("select 10", &vec![2]));
        // One put between, one taken out; one that's needed stays.
        let more = s.replace("```sql\nselect 2\n```", "```sql\nselect 5\n```\n\n```sql\nselect 2\n```");
        put(&mut t, &more, &mut gone, |_| false).unwrap();
        assert!(ids(&t).contains(&was[4]) && cells(&t).contains(&(SQL, "select 5")));
        let less = more.replace("```sql\nselect 2\n```", "");
        let before = cells(&t).len();
        assert_eq!(put(&mut t, &less, &mut gone, |id| id == was[4]), Err(was[4].clone()));
        assert_eq!(cells(&t).len(), before);
        put(&mut t, &less, &mut gone, |_| false).unwrap();
        assert!(!ids(&t).contains(&was[4]) && ids(&t).contains(&was[5]));
        // Nothing left: an empty text cell.
        put(&mut t, "", &mut gone, |_| false).unwrap();
        assert_eq!(cells(&t), [(MD, "")]);
        let v = ids(&t);
        assert_eq!(v.iter().collect::<std::collections::HashSet<_>>().len(), v.len());
    }

    #[test]
    fn a_script_becomes_a_notebook_with_words() {
        let mut t = Tab { text: "select 1;\nselect 2;\n".into(), ..Default::default() };
        let s = of(&t);
        put(&mut t, &s, &mut Vec::new(), |_| false).unwrap();
        assert!(!t.is_notebook() && t.text == "select 1;\nselect 2;\n");
        put(&mut t, &format!("Зачем\n\n{s}"), &mut Vec::new(), |_| false).unwrap();
        assert_eq!(cells(&t), [(MD, "Зачем"), (SQL, "select 1;\nselect 2;\n")]);
    }

    #[test]
    fn blocks_opened_by_enter() {
        assert_eq!(open_block("да\n```", "да\n```".len()), Some(("да\n```sql\n\n```".into(), "да\n```sql\n".len())));
        let two = "```\n\n```sql\nx\n```";
        assert_eq!(open_block(two, 3).unwrap().0, "```sql\n\n```\n\n```sql\nx\n```");
        // The closing one; one closed already; another language's.
        for (s, at) in [("```sql\nx\n```", 12), ("```sql\nx\n```", 6), ("```json", 7), ("``", 2)] {
            assert_eq!(open_block(s, at), None, "{s}");
        }
    }
}
