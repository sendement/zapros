//! The kanban: the workspaces and their tabs seen as cards. A main card is
//! a workspace, its description that workspace's first tab, its children
//! the other tabs; the cards stand in a column in their tabs' order.
//! And the archive: what's closed goes there (a file each), not away.

use std::path::PathBuf;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::card_text::Bit;
use crate::config::{COLORS, Cell, CellKind, Notebook, Rgb, Tab, Workspace};
use crate::i18n::t;

/// What a workspace or a tab is as a card.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Card {
    /// Its column's id ("": none).
    pub column: String,
    /// Colour labels (the notebooks' cells' ones).
    pub labels: Vec<u8>,
    /// Due by ("YYYY-MM-DD"; "": no date).
    pub due: String,
    /// Shown on the kanban as its name only.
    pub folded: bool,
}

impl Card {
    /// Something was set for it as a card (how it's shown aside).
    pub fn marked(&self) -> bool {
        !self.column.is_empty() || !self.labels.is_empty() || !self.due.is_empty()
    }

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

/// A card: a workspace or a tab, by its id.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Key {
    Ws(String),
    Tab(String),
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

/// A tab's pieces as shown on its card: at most so many lines of them.
pub fn pieces(tab: &Tab, mut lines: usize) -> Vec<Bit> {
    let mut out = Vec::new();
    let mut add = |kind: CellKind, text: &str| {
        let s = text.trim_matches('\n').split('\n').take(lines).map(|l| cut(l, 400)).collect::<Vec<_>>().join("\n");
        if !s.trim().is_empty() {
            lines -= s.split('\n').count();
            out.push(Bit { kind, text: s });
        }
    };
    if !crate::card_text::has_text(tab) {
        return out;
    }
    match tab.notebook.as_ref().filter(|n| n.on) {
        Some(nb) => nb.cells.iter().for_each(|c| add(c.kind, &c.text)),
        None => add(CellKind::Sql, &tab.text),
    }
    out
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
    /// A child of this workspace (None: a main card).
    pub parent: Option<String>,
    pub title: String,
    pub text: String,
    pub conn: Option<String>,
    pub card: Card,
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
                i.hay = std::iter::once(i.ws.name.to_lowercase()).chain(i.ws.tabs.iter().map(|x| format!("{}\n{}", x.title, x.full_text()).to_lowercase())).collect::<Vec<_>>().join("\n");
                Some(i)
            });
            self.list.extend(item);
        }
        self.list.sort_by(|a, b| (&b.when, &b.id).cmp(&(&a.when, &a.id)));
    }

    fn put(&mut self, whole: bool, ws: Workspace) -> std::io::Result<()> {
        let item = Item { id: crate::db::new_id(), when: chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f").to_string(), whole, ws, hay: String::new() };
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

/// A move of a card taken back: its column and its list's order before.
pub struct Undo {
    key: Key,
    column: String,
    order: Vec<String>,
}

/// Where a tab's worth keeping once closed: it has something of its own (not
/// a view of what's kept elsewhere, nor code only looked at).
fn worth(tab: &Tab) -> bool {
    if tab.kanban {
        return false;
    }
    if tab.card.marked() {
        return true;
    }
    if tab.board.is_some() || tab.dash.is_some() || tab.lock == Some(true) {
        return false;
    }
    tab.compare.as_ref().is_some_and(|c| !c.left.text.trim().is_empty() || !c.right.text.trim().is_empty()) || !tab.text.trim().is_empty() || tab.other.is_some() || tab.notebook.as_ref().is_some_and(|n| n.cells.iter().any(|c| !c.text.trim().is_empty() || c.saved.is_some()))
}

/// `v[from]` put before the one with id `before` (None: after the last of
/// `last`, or left where it is).
fn reorder<T>(v: &mut Vec<T>, from: usize, before: Option<usize>, last: Option<usize>) {
    let to = match (before, last) {
        (Some(b), _) => b,
        (None, Some(l)) => l + 1,
        (None, None) => return,
    };
    if to == from {
        return;
    }
    let x = v.remove(from);
    v.insert(if to > from { to - 1 } else { to }, x);
}

impl App {
    pub fn ws_at(&self, id: &str) -> Option<usize> {
        self.session.workspaces.iter().position(|w| w.id == id)
    }

    pub fn tab_at(&self, id: &str) -> Option<(usize, usize)> {
        self.session.workspaces.iter().enumerate().find_map(|(w, ws)| ws.tabs.iter().position(|x| x.id == id).map(|k| (w, k)))
    }

    pub fn card_of(&self, key: &Key) -> Option<&Card> {
        match key {
            Key::Ws(id) => self.ws_at(id).map(|w| &self.session.workspaces[w].card),
            Key::Tab(id) => self.find_tab(id).map(|x| &x.card),
        }
    }

    pub fn card_mut(&mut self, key: &Key) -> Option<&mut Card> {
        match key {
            Key::Ws(id) => self.ws_at(id).map(|w| &mut self.session.workspaces[w].card),
            Key::Tab(id) => self.tab_at(id).map(|(w, k)| &mut self.session.workspaces[w].tabs[k].card),
        }
    }

    /// The place of a card's column (None: it stands in none).
    pub fn column_of(&self, c: &Card) -> Option<usize> {
        self.session.columns.iter().position(|x| x.id == c.column)
    }

    /// To a card's tab.
    pub fn open_card(&mut self, key: &Key) {
        match key {
            Key::Ws(id) => {
                let Some(w) = self.ws_at(id) else { return };
                self.session.active = w;
                // (The kanban's own tab isn't what the card is.)
                let ws = &mut self.session.workspaces[w];
                if ws.tabs[ws.active].kanban {
                    match ws.tabs.iter().position(|x| !x.kanban) {
                        Some(k) => ws.active = k,
                        None => {
                            self.new_tab(None, String::new(), None);
                        }
                    }
                }
            }
            Key::Tab(id) => {
                let Some((w, k)) = self.tab_at(id) else { return };
                self.session.active = w;
                self.session.workspaces[w].active = k;
            }
        }
        let id = self.tab().id.clone();
        self.rt.entry(id).or_default().ed.focus = true;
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

    /// A card made: its workspace or tab (not gone to).
    pub fn make_card(&mut self, n: New) -> Option<Key> {
        let title = n.title.trim().to_string();
        let key = match &n.parent {
            None => {
                // (One no workspace has yet, while there is.)
                let used = |c: &&Rgb| self.session.workspaces.iter().any(|w| w.color == **c);
                let color = *COLORS.iter().find(|c| !used(c)).unwrap_or(&COLORS[self.session.workspaces.len() % COLORS.len()]);
                let ws = Workspace { name: title, color, conn: n.conn, tabs: vec![about_tab(&n.text)], card: n.card, ..Default::default() };
                let id = ws.id.clone();
                self.session.workspaces.push(ws);
                Key::Ws(id)
            }
            Some(p) => {
                let w = self.ws_at(p)?;
                let tab = Tab { title, conn: n.conn, card: n.card, notebook: Some(notebook(&n.text)), ..Default::default() };
                let id = tab.id.clone();
                self.session.workspaces[w].tabs.push(tab);
                Key::Tab(id)
            }
        };
        self.touch();
        Some(key)
    }

    /// To the tab with a card's text (a workspace without one: just to it).
    pub fn go_card(&mut self, key: &Key) {
        match self.text_tab(key).map(|x| x.id.clone()) {
            Some(id) => self.open_card(&Key::Tab(id)),
            None => self.open_card(key),
        }
    }

    /// The tab a card's text is in: its own, or its workspace's description.
    pub fn text_tab(&self, key: &Key) -> Option<&Tab> {
        match key {
            Key::Ws(id) => self.session.workspaces[self.ws_at(id)?].tabs.iter().find(|x| x.about),
            Key::Tab(id) => self.find_tab(id),
        }
    }

    /// A card's text, as typed in it, to its tab (a workspace's description
    /// made when it has none). False: it can't be so; the tab stays.
    pub fn put_card_text(&mut self, key: &Key, text: &str, gone: &mut Vec<Cell>) -> bool {
        if self.text_tab(key).is_none() {
            let Key::Ws(id) = key else { return false };
            let Some(w) = self.ws_at(id) else { return false };
            let ws = &mut self.session.workspaces[w];
            ws.tabs.insert(0, about_tab(""));
            ws.active += 1;
        }
        let Some(id) = self.text_tab(key).map(|x| x.id.clone()) else { return false };
        if self.sync.held_elsewhere(&id) {
            return false;
        }
        let Some((w, k)) = self.tab_at(&id) else { return false };
        let tab = &mut self.session.workspaces[w].tabs[k];
        let dashes = &self.dashes;
        if crate::card_text::put(tab, text, gone, |c| !dashes.used_by(&id, Some(c)).is_empty()).is_err() {
            self.toast(t("Этот блок нужен дашборду: убрать его можно во вкладке", "A dashboard needs this cell: it can be taken out in the tab"));
            return false;
        }
        if tab.path.is_some() {
            tab.modified = true;
        }
        self.hold_tab(&id);
        true
    }

    fn order_of(&self, key: &Key) -> Vec<String> {
        match key {
            Key::Ws(_) => self.session.workspaces.iter().map(|w| w.id.clone()).collect(),
            Key::Tab(id) => self.tab_at(id).map(|(w, _)| self.session.workspaces[w].tabs.iter().map(|x| x.id.clone()).collect()).unwrap_or_default(),
        }
    }

    /// A card to a column ("": none), before another of its kind (None:
    /// after the last there). The tabs change places along.
    pub fn move_card(&mut self, key: &Key, column: &str, before: Option<&str>) {
        let Some(was) = self.card_of(key).map(|c| c.column.clone()) else { return };
        let order = self.order_of(key);
        if let Some(c) = self.card_mut(key) {
            c.column = column.to_string();
        }
        let known: Vec<String> = self.session.columns.iter().map(|c| c.id.clone()).collect();
        let there = |c: &Card| if known.contains(&c.column) { c.column == column } else { column.is_empty() };
        match key {
            Key::Ws(id) => {
                let shown = self.ws().id.clone();
                let v = &mut self.session.workspaces;
                let Some(from) = v.iter().position(|w| w.id == *id) else { return };
                let b = before.and_then(|b| v.iter().position(|w| w.id == b));
                let last = v.iter().enumerate().rposition(|(k, w)| k != from && there(&w.card));
                reorder(v, from, b, last);
                self.session.active = self.ws_at(&shown).unwrap_or(0);
            }
            Key::Tab(id) => {
                let Some((w, from)) = self.tab_at(id) else { return };
                let ws = &mut self.session.workspaces[w];
                let shown = ws.tabs[ws.active].id.clone();
                let b = before.and_then(|b| ws.tabs.iter().position(|x| x.id == b));
                let last = ws.tabs.iter().enumerate().rposition(|(k, x)| k != from && !x.about && !x.kanban && there(&x.card));
                reorder(&mut ws.tabs, from, b, last);
                ws.active = ws.tabs.iter().position(|x| x.id == shown).unwrap_or(0);
            }
        }
        if was == column && order == self.order_of(key) {
            return;
        }
        self.kanban.undo.push(Undo { key: key.clone(), column: was, order });
        self.touch();
    }

    /// The last move taken back.
    pub fn undo_card(&mut self) {
        while let Some(u) = self.kanban.undo.pop() {
            // (Archived since: nothing to take back.)
            let Some(c) = self.card_mut(&u.key) else { continue };
            c.column = u.column;
            let at = |id: &str| u.order.iter().position(|x| x == id).unwrap_or(usize::MAX);
            match &u.key {
                Key::Ws(_) => {
                    let shown = self.ws().id.clone();
                    self.session.workspaces.sort_by_key(|w| at(&w.id));
                    self.session.active = self.ws_at(&shown).unwrap_or(0);
                }
                Key::Tab(id) => {
                    let Some((w, _)) = self.tab_at(id) else { continue };
                    let ws = &mut self.session.workspaces[w];
                    let shown = ws.tabs[ws.active].id.clone();
                    ws.tabs.sort_by_key(|x| at(&x.id));
                    ws.active = ws.tabs.iter().position(|x| x.id == shown).unwrap_or(0);
                }
            }
            self.touch();
            return;
        }
    }

    pub fn delete_column(&mut self, id: &str) {
        self.session.columns.retain(|c| c.id != id);
        for ws in &mut self.session.workspaces {
            for c in std::iter::once(&mut ws.card).chain(ws.tabs.iter_mut().map(|x| &mut x.card)) {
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
        let kept = ws.card.marked() || ws.tabs.iter().any(|x| x.about || worth(x));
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
        // (Back in another way already: ids of their own.)
        for x in &mut ws.tabs {
            if self.find_tab(&x.id).is_some() {
                x.id = crate::db::new_id();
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
            self.open_card(&if item.whole { Key::Ws(wid) } else { Key::Tab(first.unwrap_or_default()) });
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
        let tab = about_tab("раз\nдва\n```sql\nselect 1\n```");
        let bit = |kind, text: &str| Bit { kind, text: text.into() };
        assert_eq!(pieces(&tab, 9), [bit(CellKind::Markdown, "раз\nдва"), bit(CellKind::Sql, "select 1")]);
        assert_eq!(pieces(&tab, 1), [bit(CellKind::Markdown, "раз")]);
        assert!(pieces(&Tab { board: Some("b".into()), text: "x".into(), ..Default::default() }, 9).is_empty());
        assert!(!Card { folded: true, ..Default::default() }.marked());
    }

    #[test]
    fn put_in_order() {
        let go = |from, before, last| {
            let mut v = vec!['a', 'b', 'c', 'd'];
            reorder(&mut v, from, before, last);
            v.into_iter().collect::<String>()
        };
        assert_eq!(go(0, Some(2), None), "bacd");
        assert_eq!(go(3, Some(0), None), "dabc");
        assert_eq!(go(0, None, Some(3)), "bcda");
        assert_eq!(go(1, None, None), "abcd");
        assert_eq!(go(1, Some(1), None), "abcd");
        assert_eq!(go(3, None, Some(2)), "abcd");
    }
}
