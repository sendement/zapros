//! The kanban: tabs made cards. A card is a tab (its text the card's), a
//! main one or a child of another card; a new main card gets a workspace of
//! its own, its tab the first there. And the archive: what's closed goes
//! there (a file each), not away.

use std::path::PathBuf;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::config::{COLORS, Cell, CellKind, Notebook, Rgb, Session, Tab, Workspace};
use crate::i18n::t;

/// What a tab is as a card.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    /// It's on the kanban (the rest is only kept, if it's not).
    pub on: bool,
    /// Its main card's tab ("": it's a main one).
    pub parent: String,
    /// Its number, among the main ones or its main card's children (0: not
    /// given yet), and whose (that card's id, "": the main ones').
    pub no: u32,
    pub no_in: String,
    /// Its place in its column: these go up.
    pub at: f64,
    /// How urgent: a grade's id ("": not said).
    pub urgency: String,
    /// Its outline.
    pub color: Option<Rgb>,
    /// Its own words, where the tab can't take them (an object's code, a
    /// board, a script's file).
    pub note: String,
    /// Its column's id ("": none).
    pub column: String,
    /// Colour labels (the notebooks' cells' ones).
    pub labels: Vec<u8>,
    /// Due by ("YYYY-MM-DD"; "": no date).
    pub due: String,
    /// Shown by its first words only.
    pub folded: bool,
    /// Blocks of code folded on the card (their cells' ids).
    pub shut: Vec<String>,
    /// Its children's list folded.
    pub kids_shut: bool,
}

/// A grade of urgency, as set on the kanban.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Urgency {
    pub id: String,
    /// "": the usual one's, in the interface's language.
    pub name: String,
    pub color: Rgb,
}

impl Default for Urgency {
    fn default() -> Self {
        Self { id: crate::db::new_id(), name: String::new(), color: COLORS[0] }
    }
}

impl Urgency {
    pub fn title(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.clone();
        }
        match self.id.as_str() {
            "low" => t("Низкая", "Low"),
            "mid" => t("Средняя", "Medium"),
            "high" => t("Высокая", "High"),
            "now" => t("Срочно", "Urgent"),
            _ => t("без имени", "untitled"),
        }
        .to_string()
    }
}

/// From the least urgent.
pub fn default_urgency() -> Vec<Urgency> {
    [("low", [76, 175, 80]), ("mid", [253, 216, 53]), ("high", [239, 108, 0]), ("now", [229, 57, 53])].into_iter().map(|(id, color)| Urgency { id: id.into(), name: String::new(), color }).collect()
}

impl Card {
    pub fn due(&self) -> Option<NaiveDate> {
        self.due.parse().ok()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Column {
    pub id: String,
    /// "": the usual one's, in the interface's language.
    pub name: String,
    pub color: Rgb,
    /// What stands here is done.
    pub done: bool,
}

impl Default for Column {
    fn default() -> Self {
        Self { id: crate::db::new_id(), name: String::new(), color: COLORS[0], done: false }
    }
}

impl Column {
    pub fn title(&self) -> String {
        if !self.name.trim().is_empty() {
            return self.name.clone();
        }
        match self.id.as_str() {
            "todo" => t("Надо", "To do"),
            "doing" => t("В работе", "In progress"),
            "review" => t("На проверке", "In review"),
            "done" => t("Готово", "Done"),
            _ => t("без имени", "untitled"),
        }
        .to_string()
    }
}

pub fn default_columns() -> Vec<Column> {
    [("todo", [120, 144, 156]), ("doing", [92, 140, 230]), ("review", [239, 108, 0]), ("done", [76, 175, 80])]
        .into_iter()
        .map(|(id, color)| Column { id: id.into(), name: String::new(), color, done: id == "done" })
        .collect()
}

/// A date as typed: 31.12.2026, 31.12 (the next such), 2026-12-31.
pub fn parse_date(s: &str, today: NaiveDate) -> Option<NaiveDate> {
    use chrono::Datelike;
    let s = s.trim();
    if let Ok(d) = s.parse() {
        return Some(d);
    }
    let n: Vec<u32> = s.trim_end_matches('.').split('.').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
    match n[..] {
        [d, m] => (0..8).filter_map(|k| NaiveDate::from_ymd_opt(today.year() + k, m, d)).find(|x| *x >= today),
        [d, m, y] => NaiveDate::from_ymd_opt(if y < 100 { 2000 + y as i32 } else { y as i32 }, m, d),
        _ => None,
    }
}

pub fn show_date(d: NaiveDate) -> String {
    d.format(if crate::i18n::is_ru() { "%d.%m.%Y" } else { "%Y-%m-%d" }).to_string()
}

/// A piece of a card's text as shown on it.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub kind: CellKind,
    pub text: String,
    /// What it's folded by (a block of code).
    pub id: String,
}

/// A card's pieces: the first words whole, of the rest so many lines.
pub fn pieces(tab: &Tab, mut lines: usize) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let mut add = |kind: CellKind, text: &str, id: String| {
        let whole = out.is_empty() && kind == CellKind::Markdown;
        let n = if whole { 300 } else { lines };
        let all = text.trim_matches('\n');
        let mut s = all.split('\n').take(n).map(|l| cut(l, 2000)).collect::<Vec<_>>().join("\n");
        if s.trim().is_empty() {
            return;
        }
        if !whole {
            lines -= s.split('\n').count();
        }
        if all.split('\n').nth(n).is_some() {
            s += "\n…";
        }
        out.push(Piece { kind, text: s, id });
    };
    if crate::card_text::noted(tab) {
        for (k, b) in crate::card_text::parse(&tab.card.note).into_iter().enumerate() {
            add(b.kind, &b.text, format!("note{k}"));
        }
    }
    if crate::card_text::has_text(tab) {
        match tab.notebook.as_ref().filter(|n| n.on) {
            Some(nb) => nb.cells.iter().for_each(|c| add(c.kind, &c.text, c.id.clone())),
            None => add(CellKind::Sql, &tab.text, "script".into()),
        }
    }
    out
}

/// A card's checklist's items: (ticked, all).
pub fn tab_checks(tab: &Tab) -> (usize, usize) {
    let md = tab.notebook.iter().filter(|n| n.on).flat_map(|n| &n.cells).filter(|c| c.kind == CellKind::Markdown).map(|c| c.text.as_str());
    md.chain(std::iter::once(tab.card.note.as_str())).map(checks).fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1))
}

/// At most `n` letters.
fn cut(s: &str, n: usize) -> String {
    s.char_indices().nth(n).map_or(s.to_string(), |(b, _)| format!("{}…", &s[..b]))
}

/// A checklist's items: (ticked, all).
pub fn checks(md: &str) -> (usize, usize) {
    let mut n = (0, 0);
    for l in md.lines().map(str::trim_start) {
        if let Some(r) = l.strip_prefix("- [").or_else(|| l.strip_prefix("* [")) {
            match r.get(..2) {
                Some("x]" | "X]") => n = (n.0 + 1, n.1 + 1),
                Some(" ]") => n.1 += 1,
                _ => {}
            }
        }
    }
    n
}

/// A description's tab.
pub fn about_tab(text: &str) -> Tab {
    Tab { title: t("Описание", "Description").into(), notebook: Some(notebook(text)), about: true, ..Default::default() }
}

/// A notebook of a card's text.
fn notebook(text: &str) -> Notebook {
    let mut tab = Tab { notebook: Some(Notebook { on: true, cells: Vec::new() }), ..Default::default() };
    crate::card_text::put(&mut tab, text, &mut Vec::new(), |_| false).ok();
    tab.notebook.unwrap_or_default()
}

/// What a new card is made of.
#[derive(Clone, Debug, Default)]
pub struct New {
    /// A tab there is (None: a new one).
    pub tab: Option<String>,
    pub title: String,
    pub text: String,
    pub conn: Option<String>,
    pub card: Card,
}

/// Cards from before they were tabs of the user's choice: a workspace's marks
/// go to its description, its marked tabs are that card's children.
pub fn upgrade(s: &mut Session) {
    if std::mem::replace(&mut s.tab_cards, true) {
        return;
    }
    let mut at = 0.0;
    for ws in &mut s.workspaces {
        upgrade_ws(ws, &mut at);
    }
}

fn upgrade_ws(ws: &mut Workspace, at: &mut f64) {
    let old = std::mem::take(&mut ws.card);
    let marked = |c: &Card| !c.column.is_empty() || !c.labels.is_empty() || !c.due.is_empty();
    let color = Some(ws.color);
    if marked(&old) && !ws.tabs.iter().any(|x| x.about) {
        // (Its ids the same however many windows do this.)
        let mut x = about_tab("");
        x.id = format!("about-{}", ws.id);
        x.notebook.iter_mut().flat_map(|n| &mut n.cells).for_each(|c| c.id = format!("about-{}", ws.id));
        ws.tabs.insert(0, x);
        ws.active += 1;
    }
    let mut main = String::new();
    if let Some(x) = ws.tabs.iter_mut().find(|x| x.about) {
        *at += 1.0;
        x.card = Card { on: true, at: *at, color, ..old };
        main = x.id.clone();
    }
    for x in ws.tabs.iter_mut().filter(|x| !x.about && marked(&x.card)) {
        *at += 1.0;
        (x.card.on, x.card.at, x.card.color, x.card.parent) = (true, *at, color, main.clone());
    }
}

/// Something in the archive: a whole workspace, or a tab with what its
/// workspace was.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    pub id: String,
    /// Local "YYYY-MM-DD HH:MM:SS".
    pub when: String,
    pub whole: bool,
    /// (A tab's: with that tab only.)
    pub ws: Workspace,
    /// Its cards are tabs (see `upgrade`).
    pub tab_cards: bool,
    /// Its texts, lower-cased, to search in.
    #[serde(skip)]
    pub hay: String,
}

impl Item {
    pub fn title(&self) -> &str {
        if self.whole { &self.ws.name } else { self.ws.tabs.first().map_or("", |x| &x.title) }
    }
}

#[derive(Default)]
pub struct Archive {
    pub list: Vec<Item>,
    seen: Option<std::time::SystemTime>,
}

fn dir() -> PathBuf {
    crate::config::data_dir().join("archive")
}

fn path_of(id: &str) -> PathBuf {
    dir().join(format!("{id}.json"))
}

impl Archive {
    /// The files read again when something came or went (another window's
    /// too).
    pub fn refresh(&mut self) {
        let now = std::fs::metadata(dir()).and_then(|m| m.modified()).ok();
        if now == self.seen {
            return;
        }
        self.seen = now;
        // (Written once and never changed: those known aren't read again.)
        let mut old: std::collections::HashMap<String, Item> = std::mem::take(&mut self.list).into_iter().map(|i| (i.id.clone(), i)).collect();
        for e in std::fs::read_dir(dir()).into_iter().flatten().flatten() {
            let p = e.path();
            if p.extension().is_none_or(|x| x != "json") {
                continue;
            }
            let id = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
            let item = old.remove(&id).or_else(|| {
                let mut i: Item = serde_json::from_str(&std::fs::read_to_string(&p).ok()?).ok()?;
                i.id = id;
                i.hay = std::iter::once(i.ws.name.to_lowercase()).chain(i.ws.tabs.iter().map(|x| format!("{}\n{}\n{}", x.title, x.card.note, x.full_text()).to_lowercase())).collect::<Vec<_>>().join("\n");
                Some(i)
            });
            self.list.extend(item);
        }
        self.list.sort_by(|a, b| (&b.when, &b.id).cmp(&(&a.when, &a.id)));
    }

    fn put(&mut self, whole: bool, ws: Workspace) -> std::io::Result<()> {
        let item = Item { id: crate::db::new_id(), when: chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string(), whole, ws, tab_cards: true, hay: String::new() };
        crate::config::save(&path_of(&item.id), &item)?;
        self.seen = None;
        Ok(())
    }

    /// Gone for good.
    pub fn delete(&mut self, id: &str) {
        std::fs::remove_file(path_of(id)).ok();
        self.seen = None;
        self.list.retain(|i| i.id != id);
    }
}

/// A move of a card taken back: its column and place before.
pub struct Undo {
    id: String,
    column: String,
    at: f64,
}

/// Where a tab's worth keeping once closed: it has something of its own (not
/// a view of what's kept elsewhere, nor code only looked at).
fn worth(tab: &Tab) -> bool {
    if tab.kanban {
        return false;
    }
    if tab.card.on {
        return true;
    }
    if tab.board.is_some() || tab.dash.is_some() || tab.lock == Some(true) {
        return false;
    }
    tab.compare.as_ref().is_some_and(|c| !c.left.text.trim().is_empty() || !c.right.text.trim().is_empty()) || !tab.text.trim().is_empty() || tab.other.is_some() || tab.notebook.as_ref().is_some_and(|n| n.cells.iter().any(|c| !c.text.trim().is_empty() || c.saved.is_some()))
}

impl App {
    pub fn ws_at(&self, id: &str) -> Option<usize> {
        self.session.workspaces.iter().position(|w| w.id == id)
    }

    pub fn tab_at(&self, id: &str) -> Option<(usize, usize)> {
        self.session.workspaces.iter().enumerate().find_map(|(w, ws)| ws.tabs.iter().position(|x| x.id == id).map(|k| (w, k)))
    }

    pub fn card_of(&self, id: &str) -> Option<&Card> {
        self.find_tab(id).map(|x| &x.card)
    }

    pub fn card_mut(&mut self, id: &str) -> Option<&mut Card> {
        let (w, k) = self.tab_at(id)?;
        Some(&mut self.session.workspaces[w].tabs[k].card)
    }

    /// The cards, as (workspace, tab), in their order.
    pub fn cards(&self) -> Vec<(usize, usize)> {
        let mut v: Vec<(usize, usize)> = self.session.workspaces.iter().enumerate().flat_map(|(w, ws)| ws.tabs.iter().enumerate().filter(|(_, x)| x.card.on && !x.kanban).map(move |(k, _)| (w, k))).collect();
        v.sort_by(|a, b| self.session.workspaces[a.0].tabs[a.1].card.at.total_cmp(&self.session.workspaces[b.0].tabs[b.1].card.at));
        v
    }

    /// A card's name: its tab's (a description's: its workspace's).
    pub fn card_title(&self, id: &str) -> String {
        let Some((w, k)) = self.tab_at(id) else { return String::new() };
        let ws = &self.session.workspaces[w];
        if ws.tabs[k].about && !ws.name.trim().is_empty() { ws.name.clone() } else { crate::ui::tab_title(&ws.tabs[k]) }
    }

    /// A child's main card, if it's on the kanban.
    pub fn parent_card(&self, c: &Card) -> Option<&Tab> {
        if c.parent.is_empty() { None } else { self.find_tab(&c.parent).filter(|x| x.card.on) }
    }

    /// A number for each card with none yet, with one from elsewhere (it was
    /// another's child) or with one another card has.
    pub fn number_cards(&mut self) {
        let cards: Vec<(usize, usize, String)> = self.cards().into_iter().map(|(w, k)| (w, k, self.parent_card(&self.session.workspaces[w].tabs[k].card).map(|p| p.id.clone()).unwrap_or_default())).collect();
        // (Of two the same it stays with the lesser id: the same one in
        // every window.)
        let mut held: std::collections::HashMap<(String, u32), String> = Default::default();
        let mut last: std::collections::HashMap<String, u32> = Default::default();
        for (w, k, of) in &cards {
            let x = &self.session.workspaces[*w].tabs[*k];
            let (no, id) = (x.card.no, x.id.clone());
            if no > 0 && x.card.no_in == *of {
                let h = held.entry((of.clone(), no)).or_insert_with(|| id.clone());
                if id < *h {
                    *h = id;
                }
                let l = last.entry(of.clone()).or_default();
                *l = no.max(*l);
            }
        }
        let mut changed = false;
        for (w, k, of) in cards {
            let x = &mut self.session.workspaces[w].tabs[k];
            if x.card.no_in == of && held.get(&(of.clone(), x.card.no)) == Some(&x.id) {
                continue;
            }
            let l = last.entry(of.clone()).or_default();
            *l += 1;
            (x.card.no, x.card.no_in) = (*l, of);
            changed = true;
        }
        if changed {
            self.touch();
        }
    }

    /// A card's number as shown: "3", a child's with its main one's: "3 | 1".
    pub fn card_no(&self, c: &Card) -> String {
        match self.parent_card(c) {
            Some(p) => format!("{} | {}", p.card.no, c.no),
            None => c.no.to_string(),
        }
    }

    /// The grade of a card's urgency.
    pub fn urgency_of(&self, c: &Card) -> Option<&Urgency> {
        self.session.urgency.iter().find(|u| u.id == c.urgency)
    }

    /// The place of a card's column (None: it stands in none).
    pub fn column_of(&self, c: &Card) -> Option<usize> {
        self.session.columns.iter().position(|x| x.id == c.column)
    }

    /// To a tab.
    pub fn go_tab(&mut self, id: &str) {
        let Some((w, k)) = self.tab_at(id) else { return };
        self.session.active = w;
        self.session.workspaces[w].active = k;
        self.rt.entry(id.to_string()).or_default().ed.focus = true;
        self.touch();
    }

    /// The kanban in its tab: where it's open, else beside the current one.
    pub fn open_kanban(&mut self, archive: bool) {
        self.kanban.archive = archive;
        let at = self.session.workspaces.iter().enumerate().find_map(|(w, ws)| ws.tabs.iter().position(|x| x.kanban).map(|k| (w, k)));
        if let Some((w, k)) = at {
            self.session.active = w;
            self.session.workspaces[w].active = k;
        } else if self.ws().tabs.len() == 1 && self.tab().blank() {
            let tab = self.tab_mut();
            tab.title = t("Канбан", "Kanban").into();
            tab.kanban = true;
        } else {
            self.new_tab_next(Some(t("Канбан", "Kanban").into()), String::new(), None);
            self.tab_mut().kanban = true;
        }
        self.touch();
    }

    /// A card made: of a tab there is, or with a new one (not gone to).
    pub fn make_card(&mut self, n: New) -> Option<String> {
        let title = n.title.trim().to_string();
        let at = self.cards().last().map_or(0.0, |(w, k)| self.session.workspaces[*w].tabs[*k].card.at) + 1.0;
        let parent = self.parent_card(&n.card).map(|x| x.id.clone()).unwrap_or_default();
        let mut card = Card { on: true, at, parent, no: 0, ..n.card };
        let id = if let Some(id) = n.tab {
            card.note = std::mem::take(&mut self.card_mut(&id)?.note);
            *self.card_mut(&id)? = card;
            if self.find_tab(&id).is_some_and(|x| crate::card_text::of(x) != n.text) {
                self.put_card_text(&id, &n.text, &mut Vec::new());
            }
            self.name_card(&id, title, n.conn);
            id
        } else if card.parent.is_empty() {
            let color = card.color.unwrap_or_else(|| self.free_color());
            card.color = Some(color);
            let mut tab = about_tab(&n.text);
            tab.card = card;
            let id = tab.id.clone();
            self.session.workspaces.push(Workspace { name: title, color, conn: n.conn, tabs: vec![tab], ..Default::default() });
            id
        } else {
            let (w, _) = self.tab_at(&card.parent)?;
            let tab = Tab { title, conn: n.conn, card, notebook: Some(notebook(&n.text)), ..Default::default() };
            let id = tab.id.clone();
            self.session.workspaces[w].tabs.push(tab);
            id
        };
        self.number_cards();
        self.touch();
        Some(id)
    }

    /// A colour no workspace has yet, while there is one.
    pub fn free_color(&self) -> Rgb {
        let used = |c: &&Rgb| self.session.workspaces.iter().any(|w| w.color == **c);
        *COLORS.iter().find(|c| !used(c)).unwrap_or(&COLORS[self.session.workspaces.len() % COLORS.len()])
    }

    /// A card's name and connection (a description's: its workspace's).
    pub fn name_card(&mut self, id: &str, title: String, conn: Option<String>) {
        let Some((w, k)) = self.tab_at(id) else { return };
        let ws = &mut self.session.workspaces[w];
        if ws.tabs[k].about {
            (ws.name, ws.conn) = (title, conn);
        } else {
            (ws.tabs[k].title, ws.tabs[k].conn) = (title, conn);
        }
        self.touch();
    }

    /// A card's text, as typed in it, to its tab. False: it can't be so; the
    /// tab stays.
    pub fn put_card_text(&mut self, id: &str, text: &str, gone: &mut Vec<Cell>) -> bool {
        if self.sync.held_elsewhere(id) {
            return false;
        }
        let Some((w, k)) = self.tab_at(id) else { return false };
        let tab = &mut self.session.workspaces[w].tabs[k];
        let dashes = &self.dashes;
        if crate::card_text::put(tab, text, gone, |c| !dashes.used_by(id, Some(c)).is_empty()).is_err() {
            self.toast(t("Этот блок нужен дашборду: убрать его можно во вкладке", "A dashboard needs this cell: it can be taken out in the tab"));
            return false;
        }
        if tab.path.is_some() && !crate::card_text::noted(tab) {
            tab.modified = true;
        }
        self.hold_tab(id);
        true
    }

    /// A card to a column ("": none), before another (None: after the last
    /// there).
    pub fn move_card(&mut self, id: &str, column: &str, before: Option<&str>) {
        let Some((was, at)) = self.card_of(id).map(|c| (c.column.clone(), c.at)) else { return };
        let col = |app: &App, c: &Card| app.column_of(c).map(|k| app.session.columns[k].id.clone()).unwrap_or_default();
        let there = |app: &App| -> Vec<(String, f64)> { app.cards().into_iter().map(|(w, k)| &app.session.workspaces[w].tabs[k]).filter(|x| x.id != id && col(app, &x.card) == column).map(|x| (x.id.clone(), x.card.at)).collect() };
        let mut others = there(self);
        let place = |v: &[(String, f64)]| match before.and_then(|b| v.iter().position(|x| x.0 == b)) {
            Some(0) => v[0].1 - 1.0,
            Some(k) => (v[k - 1].1 + v[k].1) / 2.0,
            None => v.last().map_or(at, |x| at.max(x.1 + 1.0)),
        };
        let mut to = place(&others);
        // (No room between two: all of them placed anew.)
        if others.iter().any(|x| x.1 == to) {
            for (k, (other, _)) in others.iter().enumerate() {
                if let Some(c) = self.card_mut(other) {
                    c.at = k as f64;
                }
            }
            others = there(self);
            to = place(&others);
        }
        if was == column && to == at {
            return;
        }
        if let Some(c) = self.card_mut(id) {
            (c.column, c.at) = (column.to_string(), to);
        }
        self.kanban.undo.push(Undo { id: id.to_string(), column: was, at });
        self.touch();
    }

    /// The last move taken back.
    pub fn undo_card(&mut self) {
        while let Some(u) = self.kanban.undo.pop() {
            // (Archived since: nothing to take back.)
            let Some(c) = self.card_mut(&u.id) else { continue };
            (c.column, c.at) = (u.column, u.at);
            self.touch();
            return;
        }
    }

    /// Off the kanban; its tab stays as it is.
    pub fn drop_card(&mut self, id: &str) {
        if let Some(c) = self.card_mut(id) {
            c.on = false;
        }
        self.touch();
    }

    /// A card's tab to the archive (a description's: the whole workspace).
    pub fn archive_card(&mut self, id: &str) {
        let Some((w, k)) = self.tab_at(id) else { return };
        if self.session.workspaces[w].tabs[k].about {
            let ws = self.session.workspaces[w].id.clone();
            self.ask_close_ws(&ws);
        } else {
            self.ask_close_tabs(w, vec![id.to_string()]);
        }
    }

    pub fn delete_column(&mut self, id: &str) {
        self.session.columns.retain(|c| c.id != id);
        for ws in &mut self.session.workspaces {
            for c in ws.tabs.iter_mut().map(|x| &mut x.card) {
                if c.column == id {
                    c.column.clear();
                }
            }
        }
        self.touch();
    }

    // The archive.

    pub fn toast_archived(&mut self, text: &str) {
        let key = crate::keys::label(&self.settings.keys, crate::keys::Cmd::Reopen);
        self.toast(format!("{text} {key}"));
    }

    /// A tab about to close: kept in the archive if there's something to
    /// keep. False: it couldn't be written (the tab stays then).
    pub fn archive_tab(&mut self, wi: usize, ti: usize) -> Result<bool, ()> {
        let ws = &self.session.workspaces[wi];
        if !worth(&ws.tabs[ti]) {
            return Ok(false);
        }
        let w = Workspace { tabs: vec![ws.tabs[ti].clone()], active: 0, ..ws.clone() };
        self.archive_put(false, w)
    }

    fn archive_put(&mut self, whole: bool, ws: Workspace) -> Result<bool, ()> {
        match self.archive.put(whole, ws) {
            Ok(()) => Ok(true),
            Err(e) => {
                self.toast(format!("{}: {e}", t("Не записать в архив, вкладка оставлена", "Can't write to the archive, the tab is kept")));
                Err(())
            }
        }
    }

    /// A workspace closed by the user: asked first when something of it
    /// would be lost or missed.
    pub fn ask_close_ws(&mut self, id: &str) {
        let Some(w) = self.ws_at(id) else { return };
        let ids: Vec<String> = self.session.workspaces[w].tabs.iter().map(|x| x.id.clone()).collect();
        if ids.iter().any(|i| self.drafts_in_tab(i) > 0) {
            self.edit_ask.push(crate::edit_ui::Then::CloseWs { id: id.to_string(), ids });
        } else if ids.iter().any(|i| self.dashes.uses.contains_key(i)) {
            self.close_ask = Some(crate::dash_ui::CloseAsk::Ws { id: id.to_string(), ids });
        } else {
            self.close_ws_now(id);
        }
    }

    /// The workspace to the archive with all its tabs.
    pub fn close_ws_now(&mut self, id: &str) {
        let Some(w) = self.ws_at(id) else { return };
        let mut ws = self.session.workspaces[w].clone();
        ws.tabs.retain(|x| !x.kanban);
        ws.active = 0;
        let kept = ws.tabs.iter().any(|x| x.about || worth(x));
        if kept && self.archive_put(true, ws).is_err() {
            return;
        }
        let gone = self.session.workspaces.remove(w);
        for x in &gone.tabs {
            self.stop_tab(&x.id);
        }
        if self.session.workspaces.is_empty() {
            self.session.workspaces.push(Workspace { name: format!("{} 1", t("Пространство", "Workspace")), ..Default::default() });
        }
        if self.session.active > w || self.session.active >= self.session.workspaces.len() {
            self.session.active = self.session.active.saturating_sub(1);
        }
        // The kanban open in it goes on in the next one.
        let shown = gone.tabs.get(gone.active).is_some_and(|x| x.kanban);
        if let Some(k) = gone.tabs.into_iter().find(|x| x.kanban) {
            let ws = self.ws_mut();
            if ws.tabs.len() == 1 && ws.tabs[0].blank() {
                ws.tabs.clear();
            }
            ws.tabs.push(k);
            ws.active = if shown { ws.tabs.len() - 1 } else { ws.active.min(ws.tabs.len() - 1) };
        }
        if kept {
            self.toast_archived(t("Пространство в архиве, вернуть его:", "The workspace is in the archive, bring it back:"));
        }
        self.touch();
    }

    /// Back from the archive (`go`: and to it).
    pub fn restore(&mut self, id: &str, go: bool) {
        self.archive.refresh();
        let Some(item) = self.archive.list.iter().find(|i| i.id == id).cloned() else { return };
        let mut ws = item.ws;
        if !item.tab_cards {
            let mut at = self.cards().last().map_or(0.0, |(w, k)| self.session.workspaces[*w].tabs[*k].card.at);
            upgrade_ws(&mut ws, &mut at);
        }
        // (Back in another way already: ids of their own.)
        for x in &mut ws.tabs {
            if self.find_tab(&x.id).is_some() {
                x.id = crate::db::new_id();
            }
            // (Its number given to another meanwhile: a new one.)
            if self.cards().into_iter().map(|(w, k)| &self.session.workspaces[w].tabs[k].card).any(|c| (c.no, &c.no_in) == (x.card.no, &x.card.no_in)) {
                x.card.no = 0;
            }
        }
        let first = ws.tabs.first().map(|x| x.id.clone());
        let wid = ws.id.clone();
        match self.ws_at(&wid) {
            Some(w) => {
                let to = &mut self.session.workspaces[w];
                for mut x in ws.tabs {
                    x.about &= !to.tabs.iter().any(|y| y.about);
                    if x.about {
                        to.tabs.insert(0, x);
                        to.active += 1;
                    } else {
                        to.tabs.push(x);
                    }
                }
            }
            None => {
                if ws.tabs.is_empty() {
                    ws.tabs.push(Tab::default());
                }
                self.session.workspaces.push(ws);
            }
        }
        if go {
            let shown = self.ws_at(&wid).filter(|_| item.whole).map(|w| &self.session.workspaces[w]).map(|w| w.tabs[w.active.min(w.tabs.len() - 1)].id.clone());
            self.go_tab(&shown.or(first).unwrap_or_default());
        }
        // In the session's file first, then out of the archive.
        self.touch();
        self.save_session();
        if !self.dirty {
            self.archive.delete(id);
        }
    }

    /// The last closed, back (Ctrl+Shift+T).
    pub fn reopen_last(&mut self) {
        self.archive.refresh();
        match self.archive.list.first().map(|i| i.id.clone()) {
            Some(id) => self.restore(&id, true),
            None => self.toast(t("В архиве пусто", "The archive is empty")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_as_typed() {
        let d = |y, m, d| NaiveDate::from_ymd_opt(y, m, d);
        let today = d(2026, 12, 30).unwrap();
        assert_eq!(parse_date("31.12", today), d(2026, 12, 31));
        assert_eq!(parse_date("5.1", today), d(2027, 1, 5));
        assert_eq!(parse_date("29.02", today), d(2028, 2, 29));
        assert_eq!(parse_date("05.01.27", today), d(2027, 1, 5));
        assert_eq!(parse_date("2027-01-05", today), d(2027, 1, 5));
        for bad in ["", "31.02.2027", "завтра", "5", "1.2.3.4"] {
            assert_eq!(parse_date(bad, today), None, "{bad}");
        }
    }

    #[test]
    fn shown_on_a_card() {
        assert_eq!(checks("# Витрина\n\n- [x] один\n- [ ] **два**\n- три\nещё"), (1, 2));
        let tab = about_tab("раз\nдва\n```sql\nselect 1\nfrom t\n```");
        let texts = |tab: &Tab, n| pieces(tab, n).into_iter().map(|p| (p.kind, p.text)).collect::<Vec<_>>();
        assert_eq!(texts(&tab, 9), [(CellKind::Markdown, "раз\nдва".into()), (CellKind::Sql, "select 1\nfrom t".into())]);
        // The first words whole, the rest cut.
        assert_eq!(texts(&tab, 1), [(CellKind::Markdown, "раз\nдва".into()), (CellKind::Sql, "select 1\n…".into())]);
        // One that can't be typed in: the card's own words, then its code.
        let locked = Tab { lock: Some(true), text: "create view v".into(), card: Card { note: "Зачем\n- [ ] да".into(), ..Default::default() }, ..Default::default() };
        assert_eq!(texts(&locked, 9), [(CellKind::Markdown, "Зачем\n- [ ] да".into()), (CellKind::Sql, "create view v".into())]);
        assert_eq!(tab_checks(&locked), (0, 1));
        assert!(pieces(&Tab { board: Some("b".into()), text: "x".into(), ..Default::default() }, 9).is_empty());
    }

    #[test]
    fn older_cards_become_tabs() {
        let mark = |c: &str| Card { column: c.into(), ..Default::default() };
        let tab = |id: &str, c: Card| Tab { id: id.into(), card: c, ..Default::default() };
        let bare = Workspace { card: mark("todo"), tabs: vec![tab("a", mark("done")), tab("b", Card::default())], ..Default::default() };
        let plain = Workspace { tabs: vec![tab("c", Card::default()), tab("d", mark("doing"))], ..Default::default() };
        let mut s = Session { workspaces: vec![bare, plain], ..Default::default() };
        upgrade(&mut s);
        let w = &s.workspaces[0];
        assert!(w.tabs.len() == 3 && w.active == 1 && w.card == Card::default());
        assert!(w.tabs[0].about && w.tabs[0].card.on && w.tabs[0].card.column == "todo");
        assert!(w.tabs[1].card.on && w.tabs[1].card.parent == w.tabs[0].id && !w.tabs[2].card.on);
        assert!(!s.workspaces[1].tabs[0].card.on && s.workspaces[1].tabs[1].card.on && s.workspaces[1].tabs[1].card.parent.is_empty());
        // Once: one taken off the kanban after stays off.
        s.workspaces[0].tabs[0].card.on = false;
        let now = serde_json::to_string(&s).unwrap();
        upgrade(&mut s);
        assert_eq!(serde_json::to_string(&s).unwrap(), now);
    }
}
