//! The keyboard all round: which part of the window takes the keys (the
//! editor, the object tree, the results, the structure panel) and how one
//! goes between them; the tree's cursor; menus opened by a key; the
//! command palette; go to line.

use egui::{Key, Modifiers, RichText};

use crate::app::App;
use crate::editor::Action;
use crate::i18n::t;
use crate::keys::{Cmd, chords, take};

/// Where the keys go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Area {
    #[default]
    Editor,
    Tree,
    Results,
    Outline,
}

const ORDER: [Area; 4] = [Area::Editor, Area::Tree, Area::Results, Area::Outline];

/// A row of the tree: its connection's id and its path (the connection's
/// own row: no path).
pub type RowKey = (String, Vec<String>);

/// The project's files' "connection" in a row's key (their path its one part).
pub const FILES: &str = "\u{1}files";

/// What a key asks of a tree row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeAct {
    /// What a double click does (open, connect, the object's code).
    Enter,
    /// What a Ctrl+click does (beside, the designer).
    Beside,
    Menu,
    Open,
    Close,
}

#[derive(Clone, Debug)]
pub struct NavRow {
    pub key: RowKey,
    pub depth: usize,
    pub leaf: bool,
    pub open: bool,
}

/// The tree's cursor and its rows as drawn.
#[derive(Default)]
pub struct TreeNav {
    pub cursor: Option<RowKey>,
    /// The rows in order as drawn last frame (this frame's being drawn).
    pub rows: Vec<NavRow>,
    drawing: Vec<NavRow>,
    act: Option<(RowKey, TreeAct)>,
    scroll: bool,
    /// Rows drawn now are the side panel's (not a board's library).
    on: bool,
}

impl TreeNav {
    pub fn begin(&mut self) {
        self.drawing.clear();
        self.on = true;
    }

    pub fn end(&mut self) {
        self.rows = std::mem::take(&mut self.drawing);
        self.on = false;
    }

    /// A row drawn (`bg`: a shape kept under it, filled when the cursor's
    /// on it; `lit`: the tree has the keys): what a key asked of it.
    #[allow(clippy::too_many_arguments)]
    pub fn row(&mut self, ui: &egui::Ui, bg: egui::layers::ShapeIdx, key: RowKey, depth: usize, leaf: bool, open: bool, rect: egui::Rect, lit: bool) -> Option<TreeAct> {
        if !self.on {
            return None;
        }
        if self.cursor.as_ref() == Some(&key) {
            let v = ui.visuals();
            let fill = if lit { v.selection.bg_fill } else { v.widgets.hovered.weak_bg_fill };
            ui.painter().set(bg, egui::Shape::rect_filled(rect.expand2(egui::vec2(3.0, 0.5)), 3.0, fill));
            if std::mem::take(&mut self.scroll) {
                ui.scroll_to_rect(rect.expand(6.0), None);
            }
        }
        let act = if self.act.as_ref().is_some_and(|(k, _)| *k == key) { self.act.take().map(|a| a.1) } else { None };
        self.drawing.push(NavRow { key, depth, leaf, open });
        act
    }

    fn at(&self) -> Option<usize> {
        self.cursor.as_ref().and_then(|c| self.rows.iter().position(|r| r.key == *c))
    }

    fn go(&mut self, i: usize) {
        if let Some(r) = self.rows.get(i) {
            self.cursor = Some(r.key.clone());
            self.scroll = true;
        }
    }
}

/// A widget's menu: on a right click, or on a key (`now`) — then under the
/// widget, its first item ready for the keys (↑ ↓, Enter; Esc closes it).
pub fn menu(r: &egui::Response, now: bool, add: impl FnOnce(&mut egui::Ui)) {
    let id = egui::Popup::default_response_id(r);
    let kbd = id.with("by-key");
    if now {
        egui::Popup::open_id(&r.ctx, id);
        r.ctx.data_mut(|d| d.insert_temp(kbd, true));
    }
    if r.secondary_clicked() {
        r.ctx.data_mut(|d| d.remove::<bool>(kbd));
    }
    let by_key = r.ctx.data(|d| d.get_temp::<bool>(kbd)).unwrap_or(false);
    let mut p = egui::Popup::context_menu(r);
    if by_key {
        p = p.at_position(r.rect.left_bottom());
    }
    let shown = p.show(|ui| {
        let first = ui.next_auto_id();
        add(ui);
        if now {
            ui.memory_mut(|m| m.request_focus(first));
        }
    });
    if shown.is_none() {
        r.ctx.data_mut(|d| d.remove::<bool>(kbd));
    } else if !now && r.ctx.input(|i| i.key_pressed(Key::Escape)) {
        egui::Popup::close_id(&r.ctx, id);
    }
}

/// A window or a question open over the rest.
pub fn window_open(app: &App) -> bool {
    app.settings_open || app.snip_edit.is_some() || app.conn_edit.is_some() || app.export.is_some() || app.star.is_some() || app.ws_edit.is_some() || app.kanban.window() || app.about || app.import.is_some() || app.find.open || app.ask.is_some() || app.pw_change.is_some() || app.confirm.is_some() || app.tab_rename.is_some() || app.save_as.is_some() || app.project_input.is_some() || app.tx_ask.is_some() || !app.edit_ask.is_empty()
}

/// Esc for a window: pressed, with no menu open over it (that goes first).
pub fn esc(ctx: &egui::Context) -> bool {
    !egui::Popup::is_any_open(ctx) && ctx.input(|i| i.key_pressed(Key::Escape))
}

/// Where a tab's results are: its own, a notebook's cell's (the one being
/// edited).
pub fn results_key(app: &App) -> String {
    let tab = app.tab();
    if tab.is_notebook() {
        if let Some(c) = app.rt.get(&tab.id).and_then(|r| r.cell_focus.clone()) {
            return App::cell_key(&tab.id, &c);
        }
    }
    tab.id.clone()
}

/// The keys to the editor (a notebook: the cell being edited, else its first).
pub fn focus_editor(app: &mut App) {
    let tab = app.tab().clone();
    let key = match tab.notebook.as_ref().filter(|_| tab.is_notebook()) {
        Some(nb) => {
            let focus = app.rt.get(&tab.id).and_then(|r| r.cell_focus.clone()).filter(|c| nb.cells.iter().any(|x| x.id == *c));
            let Some(c) = focus.or_else(|| nb.cells.first().map(|c| c.id.clone())) else { return };
            app.rt.entry(tab.id.clone()).or_default().cell_focus = Some(c.clone());
            App::cell_key(&tab.id, &c)
        }
        None => tab.id.clone(),
    };
    app.rt.entry(key).or_default().ed.focus = true;
    app.area = Area::Editor;
}

fn surrender(ctx: &egui::Context) {
    ctx.memory_mut(|m| {
        if let Some(f) = m.focused() {
            m.surrender_focus(f);
        }
    });
}

/// The keys to a part of the window (shown if it was put away).
pub fn set_area(app: &mut App, ctx: &egui::Context, a: Area) {
    match a {
        Area::Editor => return focus_editor(app),
        Area::Tree => {
            surrender(ctx);
            if app.session.side_hidden || app.session.side_boards || app.session.side_sessions {
                app.session.side_hidden = false;
                app.session.side_boards = false;
                app.session.side_sessions = false;
                app.touch();
            }
            let tn = &mut app.tree_nav;
            if tn.at().is_none() {
                tn.go(0);
            }
            tn.scroll = true;
        }
        Area::Results => {
            surrender(ctx);
            let key = results_key(app);
            if let Some(rt) = app.rt.get_mut(&key) {
                if let crate::app::Pane::Result(i) = rt.shown {
                    if let Some(v) = rt.results.get_mut(i) {
                        if v.sel.is_none() && !v.order.is_empty() && !v.cols.is_empty() {
                            v.sel = Some((v.order[0], v.cols[0]));
                        }
                    }
                }
            }
        }
        Area::Outline => {
            if app.tab().is_notebook() {
                app.session.nb_outline = true;
            } else {
                app.session.outline = true;
            }
            app.outline_focus = true;
            app.touch();
        }
    }
    app.area = a;
}

/// The parts F6 goes round: those on screen (the editor always).
fn round(app: &App) -> Vec<Area> {
    let outline = if app.tab().is_notebook() { app.session.nb_outline } else { app.session.outline };
    let plain = app.tab().board.is_none() && app.tab().dash.is_none() && !app.tab().kanban && (app.tab().object.is_none() || app.tab().object.as_ref().is_some_and(|o| o.code));
    ORDER
        .into_iter()
        .filter(|a| match a {
            Area::Editor => true,
            Area::Tree => !app.session.side_hidden,
            Area::Results => plain,
            Area::Outline => outline && plain,
        })
        .collect()
}

/// Commands the window does itself (whatever has the keys).
const GLOBAL: &[Cmd] = &[
    Cmd::Commands,
    Cmd::NextArea,
    Cmd::PrevArea,
    Cmd::FocusTree,
    Cmd::FocusResults,
    Cmd::GotoLine,
    Cmd::Settings,
    Cmd::NextWorkspace,
    Cmd::PrevWorkspace,
    Cmd::NextCell,
    Cmd::PrevCell,
    Cmd::NewCell,
    Cmd::ResultsMax,
    Cmd::Compare,
    Cmd::Ai,
    Cmd::Outline,
    Cmd::ShowSpec,
    Cmd::ShowBody,
    Cmd::SidePanel,
    Cmd::Find,
    Cmd::NewTab,
    Cmd::CloseTab,
    Cmd::Reopen,
    Cmd::Kanban,
    Cmd::NextTab,
    Cmd::PrevTab,
];

/// The keys that work anywhere, before the window's drawn.
pub fn keys(app: &mut App, ctx: &egui::Context) {
    // A key sent on by the palette, once the editor's got the focus.
    if let Some((ch, n)) = app.pending_key.take() {
        if n > 0 {
            app.pending_key = Some((ch, n - 1));
            ctx.request_repaint();
        } else if let Some(e) = ch.press() {
            ctx.input_mut(|i| i.events.push(e));
        }
    }
    // The editor took the focus (a click): the keys are its.
    if ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("editor-focused"))).is_some() && app.area != Area::Editor {
        app.area = Area::Editor;
    }
    if app.key_capture || app.palette.is_some() || app.goto_line.is_some() {
        return;
    }
    let k = app.settings.keys.clone();
    // (Compare with code in focus: the editor takes it, its pick along.)
    let typing = ctx.memory(|m| m.focused().is_some());
    for &c in GLOBAL {
        if matches!(c, Cmd::Compare | Cmd::Ai) && typing && ctx.memory(|m| m.focused()) != Some(egui::Id::new("ai-input")) {
            continue;
        }
        if ctx.input_mut(|i| take(i, &k, c)) {
            do_cmd(app, ctx, c);
        }
    }
    let menu = ctx.input_mut(|i| take(i, &k, Cmd::Menu));
    // A window over it all has the keys.
    if window_open(app) {
        return;
    }
    match app.area {
        Area::Tree => tree_keys(app, ctx, menu),
        Area::Results => {
            if menu {
                ctx.data_mut(|d| d.insert_temp(egui::Id::new("results-menu"), true));
            }
            // (Tab goes over the cells: egui would give the keys to the
            // window's first button.)
            ctx.memory_mut(|m| {
                if m.focused().is_none() {
                    m.move_focus(egui::FocusDirection::None);
                }
            });
            // (A cell being typed in: Esc drops what's typed.)
            let typing = app.rt.get(&results_key(app)).is_some_and(|r| r.results.iter().any(|v| v.edit.as_ref().is_some_and(|e| e.typing.is_some())));
            if !typing && !egui::Popup::is_any_open(ctx) && ctx.memory(|m| m.focused().is_none()) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
                focus_editor(app);
            }
        }
        Area::Outline => {
            if ctx.input(|i| i.key_pressed(Key::Escape)) {
                focus_editor(app);
            }
        }
        Area::Editor => {}
    }
}

/// What a command does (from its keys or the palette).
pub fn do_cmd(app: &mut App, ctx: &egui::Context, c: Cmd) {
    match c {
        Cmd::RunStatement => app.queued.push(Action::RunStatement),
        Cmd::RunScript => app.queued.push(Action::RunScript),
        Cmd::Explain => app.queued.push(Action::Explain),
        Cmd::Cancel => app.queued.push(Action::Cancel),
        Cmd::Commit => app.queued.push(Action::Commit),
        Cmd::Rollback => app.queued.push(Action::Rollback),
        Cmd::Format => app.queued.push(Action::Format),
        Cmd::Save => app.queued.push(Action::Save),
        // The editor's own: its key, once it has the focus.
        Cmd::Hints | Cmd::Comment | Cmd::BlockComment | Cmd::Duplicate | Cmd::MoveUp | Cmd::MoveDown | Cmd::Rename | Cmd::Quick | Cmd::Snippets | Cmd::Grow | Cmd::Shrink | Cmd::NextSame | Cmd::AllSame | Cmd::DropSame | Cmd::CaretUp | Cmd::CaretDown => {
            focus_editor(app);
            if let Some(ch) = chords(&app.settings.keys, c).into_iter().next() {
                app.pending_key = Some((ch, 2));
                ctx.request_repaint();
            }
        }
        Cmd::Menu => {}
        Cmd::Commands => app.palette = Some(Palette::default()),
        Cmd::NextArea | Cmd::PrevArea => {
            let r = round(app);
            let at = r.iter().position(|a| *a == app.area).unwrap_or(0);
            let n = r.len();
            let to = if c == Cmd::NextArea { (at + 1) % n } else { (at + n - 1) % n };
            set_area(app, ctx, r[to]);
        }
        Cmd::FocusTree => set_area(app, ctx, Area::Tree),
        Cmd::FocusResults => set_area(app, ctx, Area::Results),
        Cmd::GotoLine => {
            if !app.tab().is_notebook() || app.rt.get(&app.tab().id).is_some_and(|r| r.cell_focus.is_some()) {
                app.goto_line = Some(String::new());
            }
        }
        Cmd::Settings => app.settings_open = true,
        Cmd::NextWorkspace | Cmd::PrevWorkspace => {
            let n = app.session.workspaces.len();
            let a = app.session.active;
            app.session.active = if c == Cmd::NextWorkspace { (a + 1) % n } else { (a + n - 1) % n };
            app.touch();
        }
        Cmd::NextCell => step_cell(app, 1),
        Cmd::PrevCell => step_cell(app, -1),
        Cmd::NewCell => new_cell(app, ctx),
        Cmd::ResultsMax => app.results_max = !app.results_max,
        Cmd::Compare => crate::diff_ui::open_current(app),
        Cmd::Ai => {
            app.ai.open = !app.ai.open;
            app.ai.focus = app.ai.open;
        }
        Cmd::Outline => {
            // Shown: to its search; shown and searched: hidden (a notebook's
            // cells' panel, or the structure's).
            let nb = app.tab().is_notebook();
            let searched = ctx.memory(|m| m.has_focus(egui::Id::new("outline-filter")));
            let on = if nb { &mut app.session.nb_outline } else { &mut app.session.outline };
            if *on && searched {
                *on = false;
                focus_editor(app);
            } else {
                *on = true;
                app.outline_focus = true;
                app.area = Area::Outline;
            }
            app.touch();
        }
        Cmd::ShowSpec => app.show_part(false),
        Cmd::ShowBody => app.show_part(true),
        Cmd::SidePanel => {
            app.session.side_hidden = !app.session.side_hidden;
            if app.session.side_hidden && app.area == Area::Tree {
                focus_editor(app);
            }
            app.touch();
        }
        Cmd::Find => crate::search::open(app),
        Cmd::Reopen => app.reopen_last(),
        Cmd::Kanban => app.open_kanban(false),
        Cmd::NewTab => app.new_tab(None, String::new(), None),
        Cmd::CloseTab => {
            let (wi, ti) = (app.session.active, app.ws().active);
            let id = app.ws().tabs[ti].id.clone();
            app.ask_close_tabs(wi, vec![id]);
        }
        Cmd::NextTab | Cmd::PrevTab => {
            let n = app.ws().tabs.len();
            let ws = app.ws_mut();
            ws.active = if c == Cmd::NextTab { (ws.active + 1) % n } else { (ws.active + n - 1) % n };
        }
    }
}

/// A notebook's next / previous cell (of those shown): scrolled to, its
/// code given the keys.
fn step_cell(app: &mut App, d: i32) {
    let tab = app.tab().clone();
    let Some(nb) = tab.notebook.as_ref().filter(|_| tab.is_notebook()) else { return };
    let rt = app.rt.entry(tab.id.clone()).or_default();
    let shown: Vec<&crate::config::Cell> = nb.cells.iter().filter(|c| crate::notebook_ui::shown(rt, c)).collect();
    if shown.is_empty() {
        return;
    }
    let at = rt.cell_focus.as_ref().and_then(|f| shown.iter().position(|c| c.id == *f));
    let to = match at {
        Some(i) => (i as i32 + d).clamp(0, shown.len() as i32 - 1) as usize,
        None => 0,
    };
    let id = shown[to].id.clone();
    rt.cell_focus = Some(id.clone());
    rt.nb_goto = Some(id.clone());
    app.rt.entry(App::cell_key(&tab.id, &id)).or_default().ed.focus = true;
    app.area = Area::Editor;
}

/// A new SQL cell after the one being edited (or at the end), with the keys.
fn new_cell(app: &mut App, ctx: &egui::Context) {
    let tab = app.tab().clone();
    let Some(nb) = tab.notebook.as_ref().filter(|_| tab.is_notebook()) else { return };
    let focus = app.rt.get(&tab.id).and_then(|r| r.cell_focus.clone());
    let at = focus.and_then(|f| nb.cells.iter().position(|c| c.id == f)).map_or(nb.cells.len(), |i| i + 1);
    crate::notebook_ui::add_cell(app, ctx, at, crate::config::CellKind::Sql);
    if let Some(id) = app.rt.get(&tab.id).and_then(|r| r.cell_focus.clone()) {
        app.rt.entry(tab.id.clone()).or_default().nb_goto = Some(id.clone());
        app.rt.entry(App::cell_key(&tab.id, &id)).or_default().ed.focus = true;
    }
    app.area = Area::Editor;
}

/// The tree's keys: ↑ ↓ Home End PgUp PgDn move, → opens (or goes in),
/// ← closes (or goes up), Enter does what a double click does, Ctrl+Enter
/// what a Ctrl+click does, the menu key its menu; letters search; Esc
/// back to the editor.
fn tree_keys(app: &mut App, ctx: &egui::Context, menu: bool) {
    let filter = egui::Id::new("tree-filter");
    let in_filter = ctx.memory(|m| m.has_focus(filter));
    let popup = egui::Popup::is_any_open(ctx);
    if popup {
        return;
    }
    if in_filter {
        // From the search down into what it found.
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowDown) || i.consume_key(Modifiers::NONE, Key::Enter)) {
            surrender(ctx);
            app.tree_nav.go(0);
        } else if ctx.input(|i| i.key_pressed(Key::Escape)) {
            app.tree_nav.scroll = true;
        }
        return;
    }
    // Something else has the keys (a field, a button reached by Tab).
    if ctx.memory(|m| m.focused().is_some()) {
        return;
    }
    let n = app.tree_nav.rows.len();
    let at = app.tree_nav.at();
    let mut to: Option<usize> = None;
    let mut act: Option<TreeAct> = None;
    let page = 15;
    let pressed = ctx.input_mut(|i| {
        let keys = [Key::ArrowDown, Key::ArrowUp, Key::Home, Key::End, Key::PageDown, Key::PageUp, Key::ArrowRight, Key::ArrowLeft, Key::Enter, Key::Space, Key::Escape];
        if i.consume_key(Modifiers::COMMAND, Key::Enter) {
            return Some((Key::Enter, true));
        }
        keys.into_iter().find(|&k| i.consume_key(Modifiers::NONE, k)).map(|k| (k, false))
    });
    let last = n.saturating_sub(1);
    match pressed {
        Some((Key::Enter, true)) => act = Some(TreeAct::Beside),
        Some((Key::ArrowDown, _)) => to = Some(at.map_or(0, |a| (a + 1).min(last))),
        Some((Key::ArrowUp, _)) => to = Some(at.map_or(0, |a| a.saturating_sub(1))),
        Some((Key::Home, _)) => to = Some(0),
        Some((Key::End, _)) => to = Some(last),
        Some((Key::PageDown, _)) => to = Some(at.map_or(0, |a| (a + page).min(last))),
        Some((Key::PageUp, _)) => to = Some(at.map_or(0, |a| a.saturating_sub(page))),
        Some((Key::ArrowRight, _)) => {
            if let Some(a) = at {
                let r = &app.tree_nav.rows[a];
                if !r.leaf && !r.open {
                    act = Some(TreeAct::Open);
                } else if !r.leaf && app.tree_nav.rows.get(a + 1).is_some_and(|x| x.depth > r.depth) {
                    to = Some(a + 1);
                }
            }
        }
        Some((Key::ArrowLeft, _)) => {
            if let Some(a) = at {
                let r = &app.tree_nav.rows[a];
                if !r.leaf && r.open {
                    act = Some(TreeAct::Close);
                } else if let Some(p) = app.tree_nav.rows[..a].iter().rposition(|x| x.depth < r.depth) {
                    to = Some(p);
                }
            }
        }
        Some((Key::Enter | Key::Space, _)) => act = Some(TreeAct::Enter),
        Some((Key::Escape, _)) => {
            focus_editor(app);
            return;
        }
        _ => {}
    }
    if menu {
        act = Some(TreeAct::Menu);
    }
    if let Some(i) = to {
        app.tree_nav.go(i);
    }
    if let (Some(a), Some(c)) = (act, app.tree_nav.cursor.clone()) {
        app.tree_nav.act = Some((c, a));
        app.tree_nav.scroll = true;
    }
    // Letters typed: the tree's search (the databases' tree has one).
    let typed: String = ctx.input_mut(|i| {
        let mut s = String::new();
        i.events.retain(|e| match e {
            egui::Event::Text(t) => {
                s += t;
                false
            }
            _ => true,
        });
        s
    });
    let dbs = !app.session.side_files && !app.session.side_boards && !app.session.side_sessions;
    if !typed.trim().is_empty() && dbs {
        app.tree_filter.push_str(&typed);
        ctx.memory_mut(|m| m.request_focus(filter));
    }
}

/// The command palette's state.
#[derive(Default)]
pub struct Palette {
    pub q: String,
    pub sel: usize,
}

#[derive(Clone)]
enum Item {
    Cmd(Cmd),
    NewConn,
    Conn(String),
    Workspace(usize),
    Tab(usize),
    Notebook,
    Side(u8),
    Cell(crate::notebook_ui::CellAct),
    /// The result shown: more rows (all of them), saved, as a chart.
    More(bool),
    Export,
    Chart,
}

/// What the palette offers: (what, where / its keys, what it does).
fn items(app: &App) -> Vec<(String, String, Item)> {
    let mut v: Vec<(String, String, Item)> = Cmd::ALL.iter().filter(|c| !matches!(c, Cmd::Commands | Cmd::Menu)).map(|&c| (c.name().to_string(), crate::keys::label(&app.settings.keys, c), Item::Cmd(c))).collect();
    v.push((t("Новое подключение…", "New connection…").into(), String::new(), Item::NewConn));
    let nb = if app.tab().is_notebook() { t("Вкладка как обычный скрипт", "The tab as a plain script") } else { t("Вкладка как блокнот", "The tab as a notebook") };
    if app.can_notebook() {
        v.push((nb.into(), String::new(), Item::Notebook));
    }
    for (i, (n, _)) in [(t("Боковая панель: базы данных", "Side panel: databases"), 0), (t("Боковая панель: файлы проекта", "Side panel: project files"), 1), (t("Боковая панель: доски", "Side panel: boards"), 2), (t("Боковая панель: сеансы", "Side panel: sessions"), 3)].into_iter().enumerate() {
        v.push((n.into(), String::new(), Item::Side(i as u8)));
    }
    if app.tab().is_notebook() && app.rt.get(&app.tab().id).is_some_and(|r| r.cell_focus.is_some()) {
        use crate::notebook_ui::CellAct as C;
        for (n, a) in [
            (t("Блок: свернуть / развернуть", "Cell: fold / unfold"), C::Fold),
            (t("Блок: выше", "Cell: move up"), C::Up),
            (t("Блок: ниже", "Cell: move down"), C::Down),
            (t("Блок: SQL ↔ Markdown", "Cell: SQL ↔ Markdown"), C::Kind),
            (t("Блок: новый Markdown-блок ниже", "Cell: new Markdown cell below"), C::MarkdownBelow),
            (t("Блок: форматировать", "Cell: format"), C::Format),
            (t("Блок: удалить", "Cell: delete"), C::Delete),
        ] {
            v.push((n.into(), String::new(), Item::Cell(a)));
        }
    }
    if shown_result(app).is_some() {
        v.push((t("Результат: догрузить ещё строк", "Result: load more rows").into(), String::new(), Item::More(false)));
        v.push((t("Результат: догрузить все строки", "Result: load every row").into(), String::new(), Item::More(true)));
        v.push((t("Результат: экспорт в файл…", "Result: export to a file…").into(), String::new(), Item::Export));
        v.push((t("Результат: таблица ↔ график", "Result: table ↔ chart").into(), String::new(), Item::Chart));
    }
    let conn_word = t("Подключение вкладки", "The tab's connection");
    for s in &app.conns.list {
        v.push((format!("{conn_word}: {}", s.title()), s.kind.name().to_string(), Item::Conn(s.id.clone())));
    }
    let ws_word = t("Пространство", "Workspace");
    for (i, w) in app.session.workspaces.iter().enumerate() {
        v.push((format!("{ws_word}: {}", w.name), String::new(), Item::Workspace(i)));
    }
    let tab_word = t("Вкладка", "Tab");
    for (i, tb) in app.ws().tabs.iter().enumerate() {
        v.push((format!("{tab_word}: {}", tb.title), String::new(), Item::Tab(i)));
    }
    v
}

/// How well `q` fits `s`: its words' starts first, then anywhere, then
/// its letters in order (None: not at all).
fn fit(q: &str, s: &str) -> Option<u8> {
    if q.is_empty() {
        return Some(3);
    }
    let s = s.to_lowercase();
    let words = q.split_whitespace().all(|w| s.contains(w));
    if s.starts_with(q) || s.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(q)) {
        Some(0)
    } else if s.contains(q) {
        Some(1)
    } else if words {
        Some(2)
    } else {
        let mut it = s.chars();
        q.chars().filter(|c| !c.is_whitespace()).all(|c| it.any(|x| x == c)).then_some(4)
    }
}

/// The command palette (Ctrl+Shift+P): every command, connection,
/// workspace and tab by its name; ↑ ↓, Enter, Esc.
pub fn palette(app: &mut App, ctx: &egui::Context) {
    let Some(mut p) = app.palette.take() else { return };
    let all = items(app);
    let q = p.q.trim().to_lowercase();
    let mut found: Vec<(u8, usize)> = all.iter().enumerate().filter_map(|(i, (n, d, _))| fit(&q, n).or_else(|| fit(&q, d).map(|x| x + 5)).map(|s| (s, i))).collect();
    found.sort_by_key(|&(s, i)| (s, i));
    let (mut go, mut close) = (None, false);
    ctx.input_mut(|i| {
        if i.consume_key(Modifiers::NONE, Key::ArrowDown) {
            p.sel = (p.sel + 1).min(found.len().saturating_sub(1));
        }
        if i.consume_key(Modifiers::NONE, Key::ArrowUp) {
            p.sel = p.sel.saturating_sub(1);
        }
        if i.consume_key(Modifiers::NONE, Key::PageDown) {
            p.sel = (p.sel + 10).min(found.len().saturating_sub(1));
        }
        if i.consume_key(Modifiers::NONE, Key::PageUp) {
            p.sel = p.sel.saturating_sub(10);
        }
        if i.consume_key(Modifiers::NONE, Key::Enter) {
            go = found.get(p.sel).map(|&(_, k)| k);
        }
        if i.consume_key(Modifiers::NONE, Key::Escape) {
            close = true;
        }
    });
    let width = 560.0f32.min(ctx.content_rect().width() - 40.0);
    egui::Area::new(egui::Id::new("palette")).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 70.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).inner_margin(8.0).show(ui, |ui| {
            ui.set_width(width);
            let id = egui::Id::new("palette-q");
            let r = ui.add(egui::TextEdit::singleline(&mut p.q).id(id).hint_text(t("команда, подключение, вкладка…", "a command, connection, tab…")).desired_width(f32::INFINITY));
            r.request_focus();
            if r.changed() {
                p.sel = 0;
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                for (row, &(_, k)) in found.iter().enumerate() {
                    let (name, detail, _) = &all[k];
                    let on = row == p.sel;
                    let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::click());
                    let v = ui.visuals();
                    if on {
                        ui.painter().rect_filled(rect, 4.0, v.selection.bg_fill);
                        ui.scroll_to_rect(rect, None);
                    } else if resp.hovered() {
                        ui.painter().rect_filled(rect, 4.0, v.widgets.hovered.weak_bg_fill);
                    }
                    ui.painter().text(rect.left_center() + egui::vec2(8.0, 0.0), egui::Align2::LEFT_CENTER, name, egui::FontId::proportional(13.5), v.text_color());
                    ui.painter().text(rect.right_center() - egui::vec2(8.0, 0.0), egui::Align2::RIGHT_CENTER, detail, egui::FontId::proportional(12.0), v.weak_text_color());
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
                    if resp.clicked() {
                        go = Some(k);
                    }
                }
                if found.is_empty() {
                    ui.label(RichText::new(t("ничего не нашлось", "nothing found")).weak());
                }
            });
        });
    });
    if let Some(k) = go {
        let item = all[k].2.clone();
        run_item(app, ctx, item);
        return;
    }
    if !close {
        app.palette = Some(p);
    } else {
        focus_editor(app);
    }
}

/// The result on screen: (where, which).
fn shown_result(app: &App) -> Option<(String, usize)> {
    let key = results_key(app);
    match app.rt.get(&key)?.shown {
        crate::app::Pane::Result(i) if app.rt[&key].results.len() > i => Some((key, i)),
        _ => None,
    }
}

fn run_item(app: &mut App, ctx: &egui::Context, item: Item) {
    // (The editor gets the keys back, unless the command says otherwise.)
    focus_editor(app);
    match item {
        Item::Cmd(c) => do_cmd(app, ctx, c),
        Item::NewConn => app.conn_edit = Some(crate::dialogs::ConnEdit::new(None)),
        Item::Conn(id) => {
            app.tab_mut().conn = Some(id);
            app.touch();
        }
        Item::Workspace(i) => {
            app.session.active = i;
            app.touch();
        }
        Item::Tab(i) => {
            app.ws_mut().active = i;
            app.touch();
        }
        Item::Notebook => app.toggle_notebook(),
        Item::Cell(a) => crate::notebook_ui::cell_act(app, ctx, a),
        Item::More(all) => {
            if let Some((key, i)) = shown_result(app) {
                app.fetch_more(&key, i, all);
            }
        }
        Item::Export => {
            if let Some((key, i)) = shown_result(app) {
                crate::results::export_of(app, &key, i);
            }
        }
        Item::Chart => {
            if let Some((key, i)) = shown_result(app) {
                let v = &mut app.rt.get_mut(&key).unwrap().results[i];
                v.chart.on = !v.chart.on;
            }
        }
        Item::Side(k) => {
            let s = &mut app.session;
            s.side_hidden = false;
            s.side_files = k == 1;
            s.side_boards = k == 2;
            s.side_sessions = k == 3;
            app.touch();
            if k <= 1 {
                set_area(app, ctx, Area::Tree);
            }
        }
    }
}

/// Go to line (Ctrl+G): in the script, or the notebook's cell being edited.
pub fn goto_line(app: &mut App, ctx: &egui::Context) {
    let Some(mut s) = app.goto_line.take() else { return };
    let tab = app.tab().clone();
    let (key, text) = match tab.notebook.as_ref().filter(|_| tab.is_notebook()) {
        Some(nb) => {
            let Some(c) = app.rt.get(&tab.id).and_then(|r| r.cell_focus.clone()).and_then(|f| nb.cells.iter().find(|c| c.id == f)) else { return };
            (App::cell_key(&tab.id, &c.id), c.text.clone())
        }
        None => (tab.id.clone(), tab.text.clone()),
    };
    let lines = text.split('\n').count();
    let (mut go, mut close) = (false, false);
    ctx.input_mut(|i| {
        go = i.consume_key(Modifiers::NONE, Key::Enter);
        close = i.consume_key(Modifiers::NONE, Key::Escape);
    });
    egui::Area::new(egui::Id::new("goto-line")).order(egui::Order::Foreground).anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 70.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).inner_margin(8.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(format!("{} (1–{lines})", t("Строка", "Line")));
                let r = ui.add(egui::TextEdit::singleline(&mut s).id(egui::Id::new("goto-line-q")).desired_width(120.0));
                r.request_focus();
                s.retain(|c| c.is_ascii_digit() || c == ':');
            });
        });
    });
    if go {
        // "12" or "12:5" (a column too).
        let mut parts = s.split(':');
        let line = parts.next().and_then(|x| x.parse::<usize>().ok()).unwrap_or(1).clamp(1, lines);
        let col = parts.next().and_then(|x| x.parse::<usize>().ok()).unwrap_or(1).max(1);
        let start: usize = text.split('\n').take(line - 1).map(|l| l.len() + 1).sum();
        let this = text[start..].split('\n').next().unwrap_or("");
        let off = this.char_indices().nth(col - 1).map_or(this.len(), |(b, _)| b);
        app.rt.entry(key).or_default().ed.goto = Some(start + off);
        app.area = Area::Editor;
        return;
    }
    if close {
        focus_editor(app);
    } else {
        app.goto_line = Some(s);
    }
}
