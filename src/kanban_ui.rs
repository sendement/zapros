//! The kanban's tab: the columns with their cards, a card's window, the
//! archive's list.

use egui::{Color32, Rect, RichText, Stroke, Vec2};

use crate::app::App;
use crate::card_text;
use crate::config::{COLORS, Cell, CellKind, Rgb, label_name};
use crate::editor::rgb;
use crate::i18n::t;
use crate::kanban::{self, Card, Column, New, Piece, Undo, Urgency};

const COL_MIN: f32 = 172.0;
const COL_MAX: f32 = 340.0;
const GAP: f32 = 8.0;

/// How many lines of a card's text the board shows, after its first words.
const LINES: usize = 60;
/// A longer text is only looked at in its card, not typed in.
const LONG: usize = 200_000;

/// A card open in its window: a new one, or one there is (what's typed goes
/// to its tab at once).
pub struct Edit {
    /// Its tab.
    pub id: Option<String>,
    pub new: New,
    pub due: String,
    /// Its text's field: one of its own each time it's opened (the caret and
    /// what Ctrl+Z takes back are this card's only).
    pub field: egui::Id,
    /// Its text typed in, not looked at.
    pub write: bool,
    /// The tab's text as last seen (another there: changed elsewhere).
    seen: String,
    /// Cells taken out of the tab while typing.
    gone: Vec<Cell>,
    /// What was typed before a tab was picked.
    own: Option<(String, String)>,
    focus: bool,
    typing: bool,
}

/// What's asked before it's done.
#[derive(Clone)]
pub enum Ask {
    Column(String),
    Item(String),
    Everything,
}

#[derive(Default)]
pub struct State {
    /// The archive shown instead of the columns.
    pub archive: bool,
    pub query: String,
    pub labels: Vec<u8>,
    /// Grades of urgency (their ids).
    pub grades: Vec<String>,
    pub conn: Option<String>,
    /// The grades of urgency being set.
    pub setting: bool,
    pub undo: Vec<Undo>,
    pub edit: Option<Edit>,
    pub ask: Option<Ask>,
    pub archive_query: String,
    /// The archive's item whose texts are shown.
    peek: Option<String>,
    drag: Option<String>,
}

impl State {
    /// A window of it is open.
    pub fn window(&self) -> bool {
        self.edit.is_some() || self.ask.is_some() || self.setting
    }

    fn filtering(&self) -> bool {
        !self.query.trim().is_empty() || self.marks()
    }

    fn marks(&self) -> bool {
        !self.labels.is_empty() || !self.grades.is_empty() || self.conn.is_some()
    }
}

struct Kid {
    id: String,
    title: String,
    col: Option<usize>,
    urgency: Option<Color32>,
    running: bool,
}

/// A card as drawn.
struct View {
    id: String,
    title: String,
    color: Color32,
    col: Option<usize>,
    card: Card,
    bits: Vec<Piece>,
    dialect: crate::sql::Dialect,
    /// The text's checklist.
    checks: (usize, usize),
    kids: Vec<Kid>,
    /// A child's main card: its name.
    parent: Option<String>,
    no: String,
    running: bool,
}

/// What's done to a card (its tab's id).
enum Act {
    Open(String),
    Go(String),
    Hide(String),
    /// A block of code folded or not.
    Shut(String, String),
    Kids(String),
    Child(String),
    Drop(String),
    Archive(String),
    Set(String, String),
    Urgency(String, String),
    Lift(String),
}

fn ws_name(app: &App, w: usize) -> String {
    let n = app.session.workspaces[w].name.trim();
    if n.is_empty() { format!("{} {}", t("Пространство", "Workspace"), w + 1) } else { n.to_string() }
}

/// Main cards' children (in their order), by the main one.
fn kids_of(app: &App, id: &str) -> Vec<Kid> {
    let tabs = app.cards().into_iter().map(|(w, k)| &app.session.workspaces[w].tabs[k]);
    tabs.filter(|x| x.card.parent == id && x.id != id)
        .map(|x| Kid { id: x.id.clone(), title: app.card_title(&x.id), col: app.column_of(&x.card), urgency: app.urgency_of(&x.card).map(|u| rgb(u.color)), running: app.rt.get(&x.id).is_some_and(|r| r.run.is_some()) })
        .collect()
}

fn outline(app: &App, id: &str) -> Color32 {
    let own = app.card_of(id).and_then(|c| c.color);
    rgb(own.or_else(|| app.tab_at(id).map(|(w, _)| app.session.workspaces[w].color)).unwrap_or(COLORS[0]))
}

fn views(app: &App) -> Vec<View> {
    let st = &app.kanban;
    let q = st.query.trim().to_lowercase();
    let mut kids: std::collections::HashMap<&str, Vec<Kid>> = Default::default();
    let cards = app.cards();
    for (w, k) in &cards {
        let x = &app.session.workspaces[*w].tabs[*k];
        if !x.card.parent.is_empty() && !kids.contains_key(x.card.parent.as_str()) {
            kids.insert(&x.card.parent, kids_of(app, &x.card.parent));
        }
    }
    let mut out = Vec::new();
    for (w, k) in cards {
        let ws = &app.session.workspaces[w];
        let x = &ws.tabs[k];
        let (title, conn) = (app.card_title(&x.id), app.tab_conn(ws, x));
        let kids = kids.remove(x.id.as_str()).unwrap_or_default();
        let marks = (st.labels.is_empty() || x.card.labels.iter().any(|l| st.labels.contains(l))) && (st.grades.is_empty() || st.grades.contains(&x.card.urgency)) && (st.conn.is_none() || conn == st.conn);
        let has = |s: &str| s.to_lowercase().contains(&q);
        if !marks || !(q.is_empty() || has(&title) || has(&x.card.note) || (card_text::has_text(x) && has(&x.full_text())) || kids.iter().any(|k| has(&k.title))) {
            continue;
        }
        out.push(View {
            id: x.id.clone(),
            title,
            color: outline(app, &x.id),
            col: app.column_of(&x.card),
            card: x.card.clone(),
            bits: kanban::pieces(x, LINES),
            dialect: app.dialect_of(conn.as_deref()),
            checks: kanban::tab_checks(x),
            kids,
            parent: app.parent_card(&x.card).map(|p| app.card_title(&p.id)),
            no: app.card_no(&x.card),
            running: app.rt.get(&x.id).is_some_and(|r| r.run.is_some()),
        });
    }
    out
}

/// What a tab's menu has of the kanban: a card made of it, or that card's
/// status and window.
pub fn tab_menu(app: &mut App, ui: &mut egui::Ui, id: &str) {
    if !app.card_of(id).is_some_and(|c| c.on) {
        if ui.button(t("Создать карточку…", "Make a card…")).on_hover_text(t("Карточка канбана по этой вкладке", "A kanban card of this tab")).clicked() {
            card_of_tab(app, id);
            ui.close();
        }
        return;
    }
    if ui.button(t("Открыть карточку", "Open the card")).clicked() {
        open(app, id.to_string());
        ui.close();
    }
    if let Some(col) = status_items(app, ui, id) {
        app.move_card(id, &col, None);
    }
    if ui.button(t("Убрать с канбана", "Off the kanban")).on_hover_text(t("Вкладка останется как есть", "The tab stays as it is")).clicked() {
        app.drop_card(id);
        ui.close();
    }
}

/// The window of a new card, of this tab.
pub fn card_of_tab(app: &mut App, id: &str) {
    let first = app.session.columns.first().map(|c| c.id.clone()).unwrap_or_default();
    new_card(app, String::new(), first);
    pick_tab(app, Some(id.to_string()));
}

/// The columns to pick from for a card.
fn status_items(app: &App, ui: &mut egui::Ui, id: &str) -> Option<String> {
    let now = app.card_of(id).and_then(|c| app.column_of(c));
    let mut pick = None;
    ui.menu_button(t("Статус", "Status"), |ui| {
        for (k, c) in app.session.columns.iter().enumerate() {
            let text = RichText::new(format!("● {}", c.title())).color(if now == Some(k) { ui.visuals().strong_text_color() } else { rgb(c.color) });
            if ui.selectable_label(now == Some(k), text).clicked() {
                pick = Some(c.id.clone());
                ui.close();
            }
        }
        if ui.selectable_label(now.is_none(), t("Без статуса", "No status")).clicked() {
            pick = Some(String::new());
            ui.close();
        }
    });
    pick
}

/// The grades of urgency to pick from.
fn urgency_items(app: &App, ui: &mut egui::Ui, now: &str) -> Option<String> {
    let mut pick = None;
    let none = [(String::new(), t("Не задана", "Not set").to_string(), None)];
    let all = app.session.urgency.iter().map(|u| (u.id.clone(), u.title(), Some(rgb(u.color))));
    for (id, name, color) in all.chain(none) {
        ui.horizontal(|ui| {
            dot(ui, color, 13.0);
            if ui.selectable_label(now == id, name).clicked() {
                pick = Some(id);
                ui.close();
            }
        });
    }
    pick
}

fn dot(ui: &mut egui::Ui, c: Option<Color32>, size: f32) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    match c {
        Some(c) => ui.painter().circle_filled(r.center(), size / 2.0 - 1.0, c),
        None => ui.painter().circle_stroke(r.center(), size / 2.0 - 1.5, Stroke::new(1.0, ui.visuals().weak_text_color())),
    };
    resp
}

/// Labels to turn on and off, as dots in their colours.
fn label_dots(ui: &mut egui::Ui, defs: &[crate::config::LabelDef], on: &mut Vec<u8>) {
    for (k, l) in defs.iter().enumerate() {
        let k8 = k as u8;
        let has = on.contains(&k8);
        let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
        if has {
            ui.painter().circle_filled(r.center(), 7.0, rgb(l.color));
        } else {
            ui.painter().circle_stroke(r.center(), 6.0, Stroke::new(1.4, rgb(l.color)));
        }
        resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, true, has, label_name(defs, k)));
        if resp.on_hover_text(label_name(defs, k)).clicked() {
            if has { on.retain(|x| *x != k8) } else { on.push(k8) }
        }
    }
}

pub fn show(app: &mut App, ui: &mut egui::Ui) {
    app.number_cards();
    toolbar(app, ui);
    ui.add_space(4.0);
    if app.kanban.archive {
        archive(app, ui);
    } else {
        columns(app, ui);
    }
}

fn toolbar(app: &mut App, ui: &mut egui::Ui) {
    app.archive.refresh();
    ui.horizontal_wrapped(|ui| {
        if ui.add(crate::ui::tinted(format!("➕ {}", t("Карточка", "Card")), crate::ui::GREEN)).on_hover_text(t("Новая задача или карточка по вкладке, которая уже есть", "A new task, or a card of a tab there is")).clicked() {
            let first = app.session.columns.first().map(|c| c.id.clone()).unwrap_or_default();
            new_card(app, String::new(), first);
        }
        let n = app.archive.list.len();
        if ui.selectable_label(app.kanban.archive, format!("{} ({n})", t("Архив", "Archive"))).on_hover_text(t("Закрытые вкладки и пространства", "Closed tabs and workspaces")).clicked() {
            app.kanban.archive = !app.kanban.archive;
        }
        ui.separator();
        if app.kanban.archive {
            ui.add(egui::TextEdit::singleline(&mut app.kanban.archive_query).hint_text(t("Поиск по названию и тексту", "Search names and texts")).desired_width(240.0));
            if n > 0 && ui.button(t("Очистить архив…", "Empty the archive…")).clicked() {
                app.kanban.ask = Some(Ask::Everything);
            }
            return;
        }
        ui.add(egui::TextEdit::singleline(&mut app.kanban.query).hint_text(t("Найти карточку", "Find a card")).desired_width(170.0));
        let name = if app.kanban.marks() { RichText::new(format!("{} ●", t("Фильтр", "Filter"))).strong() } else { RichText::new(t("Фильтр", "Filter")) };
        let r = ui.button(name);
        egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
            ui.label(RichText::new(t("Срочность", "Urgency")).weak());
            for u in &app.session.urgency {
                ui.horizontal(|ui| {
                    dot(ui, Some(rgb(u.color)), 13.0);
                    let mut on = app.kanban.grades.contains(&u.id);
                    if ui.checkbox(&mut on, u.title()).changed() {
                        if on { app.kanban.grades.push(u.id.clone()) } else { app.kanban.grades.retain(|x| *x != u.id) }
                    }
                });
            }
            ui.separator();
            ui.label(RichText::new(t("Метки", "Colour labels")).weak());
            ui.horizontal(|ui| label_dots(ui, &app.settings.labels, &mut app.kanban.labels));
            ui.separator();
            ui.label(RichText::new(t("Подключение", "Connection")).weak());
            egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                ui.selectable_value(&mut app.kanban.conn, None, t("Все подключения", "All connections"));
                for s in &app.conns.list {
                    ui.selectable_value(&mut app.kanban.conn, Some(s.id.clone()), s.title());
                }
            });
        });
        if app.kanban.filtering() && ui.button("✕").on_hover_text(t("Сбросить фильтр", "Clear the filter")).clicked() {
            app.kanban.query.clear();
            app.kanban.labels.clear();
            app.kanban.grades.clear();
            app.kanban.conn = None;
        }
        ui.separator();
        if ui.button(t("Срочность…", "Urgency…")).on_hover_text(t("Степени срочности и их цвета", "The grades of urgency and their colours")).clicked() {
            app.kanban.setting = true;
        }
        if ui.add_enabled(!app.kanban.undo.is_empty(), egui::Button::new("↶")).on_hover_text(t("Отменить перенос карточки (Ctrl+Z)", "Take back the card's move (Ctrl+Z)")).clicked() {
            app.undo_card();
        }
    });
}

fn new_card(app: &mut App, parent: String, column: String) {
    let conn = if parent.is_empty() { app.ws().conn.clone() } else { None };
    // (A child looks as its main card till another colour's picked.)
    let color = Some(app.card_of(&parent).and_then(|c| c.color).unwrap_or_else(|| app.free_color()));
    app.kanban.edit = Some(Edit { id: None, new: New { conn, card: Card { column, color, parent, ..Default::default() }, ..Default::default() }, due: String::new(), field: field(), write: true, seen: String::new(), gone: Vec::new(), own: None, focus: true, typing: false });
}

/// The new card made of a tab there is (None: of a new one).
fn pick_tab(app: &mut App, id: Option<String>) {
    let Some(mut e) = app.kanban.edit.take() else { return };
    match id.as_ref().and_then(|id| app.tab_at(id)) {
        Some((w, k)) => {
            let ws = &app.session.workspaces[w];
            let x = &ws.tabs[k];
            e.own.get_or_insert((e.new.title.clone(), e.new.text.clone()));
            e.new.title = app.card_title(&x.id);
            e.new.text = card_text::of(x);
            e.new.conn = if x.about { ws.conn.clone() } else { x.conn.clone() };
        }
        None => {
            if let Some((title, text)) = e.own.take() {
                (e.new.title, e.new.text) = (title, text);
                e.new.conn = if e.new.card.parent.is_empty() { app.ws().conn.clone() } else { None };
            }
        }
    }
    e.new.tab = id;
    (e.field, e.focus) = (field(), true);
    app.kanban.edit = Some(e);
}

fn columns(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let free = ctx.memory(|m| m.focused().is_none()) && !crate::nav::window_open(app);
    if free && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)) {
        app.undo_card();
    }
    let cards = views(app);
    // (Those without a status: only while there are such.)
    let off = cards.iter().any(|c| c.col.is_none()) as usize;
    let cols: Vec<Option<Column>> = std::iter::repeat_n(None, off).chain(app.session.columns.iter().cloned().map(Some)).collect();
    let n = cols.len() as f32;
    let area = ui.available_rect_before_wrap();
    let w = ((area.width() - 34.0 - GAP * n) / n).floor().clamp(COL_MIN, COL_MAX);
    let mut acts: Vec<Act> = Vec::new();
    // Where the columns and cards came out, for the one carried.
    let mut col_rects: Vec<Rect> = Vec::new();
    let mut rects: Vec<(usize, Rect)> = Vec::new();
    let mut released = false;
    let pointer = ctx.pointer_interact_pos();
    let edge = |p: f32, lo: f32, hi: f32| if p < lo + 40.0 { 9.0 } else if p > hi - 40.0 { -9.0 } else { 0.0 };
    egui::ScrollArea::horizontal().id_salt("kanban").auto_shrink([false, false]).show(ui, |ui| {
        // (A card carried to the edge: the columns beyond come by.)
        if let Some(p) = pointer.filter(|_| app.kanban.drag.is_some()) {
            let d = edge(p.x, area.left(), area.right());
            if d != 0.0 {
                ui.scroll_with_delta(Vec2::new(d, 0.0));
                ctx.request_repaint();
            }
        }
        let h = ui.available_height();
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            for (k, col) in cols.iter().enumerate() {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(w, h), egui::Sense::hover());
                col_rects.push(rect);
                let v = ui.visuals();
                let ground = crate::themes::mix(v.panel_fill, v.text_color(), if v.dark_mode { 0.045 } else { 0.035 });
                ui.painter().rect_filled(rect, 8.0, ground);
                crate::spot::put_place(&ctx, egui::Id::new(("kanban-col", k)), rect);
                let mut ui = ui.new_child(egui::UiBuilder::new().id_salt(("kanban-col", col.as_ref().map(|c| &c.id))).max_rect(rect.shrink(8.0)).layout(egui::Layout::top_down(egui::Align::Min)));
                ui.set_clip_rect(rect.intersect(ui.clip_rect()));
                let of = k.checked_sub(off);
                let here: Vec<usize> = (0..cards.len()).filter(|i| cards[*i].col == of).collect();
                head(app, &mut ui, col.as_ref(), k.wrapping_sub(off), here.len());
                ui.add_space(4.0);
                let done = col.as_ref().is_some_and(|c| c.done);
                egui::ScrollArea::vertical().id_salt("cards").auto_shrink([false, false]).show(&mut ui, |ui| {
                    if let Some(p) = pointer.filter(|p| app.kanban.drag.is_some() && rect.contains(*p)) {
                        let d = edge(p.y, rect.top() + 24.0, rect.bottom());
                        if d != 0.0 {
                            ui.scroll_with_delta(Vec2::new(0.0, d));
                            ctx.request_repaint();
                        }
                    }
                    for i in here {
                        // (Those out of sight only take their place.)
                        let hid = egui::Id::new(("kanban-h", &cards[i].id));
                        let was = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), ctx.data(|d| d.get_temp(hid)).unwrap_or(0.0)));
                        if was.height() > 0.0 && !ui.is_rect_visible(was.expand(60.0)) && app.kanban.drag.as_ref() != Some(&cards[i].id) {
                            ui.allocate_exact_size(was.size(), egui::Sense::hover());
                            rects.push((i, was));
                            ui.add_space(6.0);
                            continue;
                        }
                        let r = card(app, ui, &cards[i], done, &mut acts);
                        ctx.data_mut(|d| d.insert_temp(hid, r.rect.height()));
                        released |= r.drag_stopped();
                        rects.push((i, r.rect));
                        crate::spot::put_place(&ctx, egui::Id::new(("kanban-card", &cards[i].id)), r.rect);
                        ui.add_space(6.0);
                    }
                });
            }
            if ui.button("➕").on_hover_text(t("Новая колонка", "New column")).clicked() {
                let color = COLORS[app.session.columns.len() % COLORS.len()];
                app.session.columns.push(Column { name: t("Колонка", "Column").into(), color, ..Default::default() });
                app.touch();
            }
        });
    });
    // The card carried: where it would land.
    if let Some(key) = app.kanban.drag.clone() {
        let me = cards.iter().find(|c| c.id == key);
        let to = pointer.and_then(|p| col_rects.iter().position(|r| r.x_range().contains(p.x) && area.contains(p)));
        if let (Some(me), Some(p), Some(to)) = (me, pointer, to) {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            let kin: Vec<&(usize, Rect)> = rects.iter().filter(|(i, _)| cards[*i].col == to.checked_sub(off) && cards[*i].id != key).collect();
            let before = kin.iter().find(|(_, r)| p.y < r.center().y);
            let acc = ui.visuals().selection.stroke.color;
            let front = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("kanban-drag")));
            front.rect_stroke(col_rects[to], 8.0, Stroke::new(1.5, acc), egui::StrokeKind::Inside);
            if let Some((r, y)) = before.map(|(_, r)| (r, r.top() - 3.0)).or(kin.last().map(|(_, r)| (r, r.bottom() + 3.0))) {
                front.with_clip_rect(col_rects[to]).hline(r.x_range(), y, Stroke::new(3.0, acc));
            }
            let g = Rect::from_min_size(p + Vec2::new(10.0, 6.0), Vec2::new(w - 40.0, 28.0));
            front.rect(g, 6.0, ui.visuals().window_fill, Stroke::new(1.5, me.color), egui::StrokeKind::Inside);
            front.with_clip_rect(g.shrink(4.0)).text(g.left_center() + Vec2::new(10.0, 0.0), egui::Align2::LEFT_CENTER, &me.title, egui::FontId::proportional(13.0), ui.visuals().strong_text_color());
            if released {
                let column = cols[to].as_ref().map(|c| c.id.clone()).unwrap_or_default();
                let before = before.map(|(i, _)| cards[*i].id.clone());
                app.move_card(&key, &column, before.as_deref());
            }
        }
        // (Its card gone meanwhile, another window's doing: let go too.)
        if released || me.is_none() || !ctx.input(|i| i.pointer.any_down()) {
            app.kanban.drag = None;
        }
    }
    for a in acts {
        match a {
            Act::Lift(k) => app.kanban.drag = Some(k),
            Act::Open(k) => open(app, k),
            Act::Go(k) => app.go_tab(&k),
            Act::Hide(k) => with(app, &k, |c| c.folded = !c.folded),
            Act::Shut(k, block) => with(app, &k, |c| shut(c, &block)),
            Act::Kids(k) => with(app, &k, |c| c.kids_shut = !c.kids_shut),
            Act::Urgency(k, u) => with(app, &k, |c| c.urgency = u),
            Act::Child(k) => {
                let first = app.session.columns.first().map(|c| c.id.clone()).unwrap_or_default();
                new_card(app, k, first);
            }
            Act::Drop(k) => app.drop_card(&k),
            Act::Set(k, col) => app.move_card(&k, &col, None),
            Act::Archive(k) => app.archive_card(&k),
        }
    }
}

fn with(app: &mut App, id: &str, f: impl FnOnce(&mut Card)) {
    if let Some(c) = app.card_mut(id) {
        f(c);
    }
    app.touch();
}

/// A block of code of a card folded, or not again.
fn shut(c: &mut Card, block: &str) {
    if c.shut.iter().any(|x| x == block) { c.shut.retain(|x| x != block) } else { c.shut.push(block.into()) }
}

/// A column's head: its name and how many stand there, its menu, "+".
fn head(app: &mut App, ui: &mut egui::Ui, col: Option<&Column>, k: usize, n: usize) {
    ui.horizontal(|ui| {
        ui.set_height(22.0);
        dot(ui, col.map(|c| rgb(c.color)), 12.0);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(c) = col {
                let r = ui.add(egui::Button::new("⋯").frame(false)).on_hover_text(t("Настроить колонку", "Set the column up"));
                egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| column_menu(app, ui, c, k));
                if ui.add(egui::Button::new("➕").frame(false)).on_hover_text(t("Карточка в эту колонку", "A card in this column")).clicked() {
                    new_card(app, String::new(), c.id.clone());
                }
            }
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                let name = col.map_or(t("Без статуса", "No status").to_string(), Column::title);
                ui.add(egui::Label::new(RichText::new(name).strong()).truncate().selectable(false));
                ui.add(egui::Label::new(RichText::new(n.to_string()).weak()).selectable(false));
            });
        });
    });
}

fn column_menu(app: &mut App, ui: &mut egui::Ui, c: &Column, k: usize) {
    ui.set_min_width(200.0);
    let n = app.session.columns.len();
    let mut changed = false;
    {
        let hint = Column { name: String::new(), ..c.clone() }.title();
        let c = &mut app.session.columns[k];
        changed |= ui.add(egui::TextEdit::singleline(&mut c.name).hint_text(hint).desired_width(190.0)).changed();
        ui.horizontal_wrapped(|ui| {
            for x in COLORS {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                ui.painter().circle_filled(r.center(), 7.0, rgb(*x));
                if resp.clicked() {
                    c.color = *x;
                    changed = true;
                }
            }
        });
        changed |= ui.checkbox(&mut c.done, t("Здесь готовые", "Done ones here")).on_hover_text(t("Карточки этой колонки считаются выполненными", "Cards in this column count as done")).changed();
    }
    ui.separator();
    let mut to = None;
    if ui.add_enabled(k > 0, egui::Button::new(t("Левее", "To the left"))).clicked() {
        to = Some(k.wrapping_sub(1));
    }
    if ui.add_enabled(k + 1 < n, egui::Button::new(t("Правее", "To the right"))).clicked() {
        to = Some(k + 1);
    }
    if let Some(j) = to {
        app.session.columns.swap(k, j);
        changed = true;
        ui.close();
    }
    if ui.button(t("Всё отсюда в архив", "Everything here to the archive")).clicked() {
        archive_column(app, &c.id);
        ui.close();
    }
    if ui.add(crate::ui::tinted(t("Удалить колонку…", "Delete the column…").into(), crate::ui::RED)).clicked() {
        app.kanban.ask = Some(Ask::Column(c.id.clone()));
        ui.close();
    }
    if changed {
        app.touch();
    }
}

/// A column's cards to the archive (not those the filter hides).
fn archive_column(app: &mut App, col: &str) {
    let at = app.session.columns.iter().position(|c| c.id == col);
    for v in views(app).into_iter().filter(|v| v.col == at) {
        app.archive_card(&v.id);
    }
}

/// How round a card and its text are.
const ROUND: u8 = 9;

/// A card's ground: the panel's, lifted towards the text's colour.
fn ground(v: &egui::Visuals, k: f32) -> Color32 {
    crate::themes::mix(v.panel_fill, v.text_color(), k)
}

/// Black or white, whichever is read better on a colour.
fn ink_on(c: Color32) -> Color32 {
    let l = |x: u8| (x as f32 / 255.0).powf(2.2);
    let bright = 0.2126 * l(c.r()) + 0.7152 * l(c.g()) + 0.0722 * l(c.b());
    // (White is kept a little longer than the bare contrast says.)
    if bright > 0.3 { Color32::from_rgb(20, 20, 20) } else { Color32::WHITE }
}

/// Where a font's capitals stand in its line.
fn caps(ui: &egui::Ui, font: &egui::FontId) -> Rect {
    ui.painter().layout_no_wrap("Н".into(), font.clone(), Color32::WHITE).mesh_bounds
}

/// The room at a tag's sides, and over and under its capitals.
const TAG_SIDE: f32 = 6.0;
const TAG_PAD: f32 = 5.0;

fn tag_text(ui: &egui::Ui, text: &str, wide: f32, ink: Color32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_string(), egui::FontId::proportional(11.0), ink);
    job.wrap = egui::text::TextWrapping::truncate_at_width(wide);
    ui.fonts_mut(|f| f.layout_job(job))
}

/// A small outlined button on a card's head, no wider than this.
fn tag(ui: &mut egui::Ui, text: &str, wide: f32, top: Color32, ink: Color32) -> egui::Response {
    let g = tag_text(ui, text, wide, ink);
    let caps = caps(ui, &egui::FontId::proportional(11.0));
    let (at, r) = ui.allocate_exact_size(Vec2::new(g.size().x + 2.0 * TAG_SIDE, caps.height() + 2.0 * TAG_PAD), egui::Sense::click());
    let far = if ink == Color32::WHITE { Color32::BLACK } else { Color32::WHITE };
    let (back, line) = if r.hovered() { (0.4, 0.8) } else { (0.25, 0.5) };
    ui.painter().rect(at, 5.0, crate::themes::mix(top, far, back), Stroke::new(1.0, crate::themes::mix(top, ink, line)), egui::StrokeKind::Inside);
    ui.painter().galley(at.min + Vec2::new(TAG_SIDE, TAG_PAD - caps.min.y), g, ink);
    r
}

/// A card: a band of its urgency's colour with its name, its text (words, framed blocks of code),
/// its marks, its children; outlined in its colour.
fn card(app: &App, ui: &mut egui::Ui, c: &View, done: bool, acts: &mut Vec<Act>) -> egui::Response {
    let v = ui.visuals().clone();
    let carried = app.kanban.drag.as_ref() == Some(&c.id);
    // (Its first words always; the rest folds.)
    let first = c.bits.first().filter(|b| b.kind == CellKind::Markdown).map_or(0, |_| 1);
    let rest = c.bits.len() > first || !c.kids.is_empty();
    let r = ui
        .scope_builder(egui::UiBuilder::new().id_salt(&c.id).sense(egui::Sense::click_and_drag()), |ui| {
            let hot = ui.response().hovered();
            if carried {
                ui.multiply_opacity(0.4);
            }
            let fill = ground(&v, if hot { 0.13 } else { 0.09 });
            let grade = app.urgency_of(&c.card);
            // (A finished one's isn't as bright.)
            let top = match grade {
                Some(u) => crate::themes::mix(fill, rgb(u.color), if done { 0.4 } else { 0.85 }),
                None => ground(&v, if hot { 0.24 } else { 0.2 }),
            };
            let ink = ink_on(top);
            // (The outline goes over the edge of what's filled: no gap between.)
            let all = egui::Frame::NONE.fill(fill).corner_radius(ROUND).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 0.0);
                let band = ui.painter().add(egui::Shape::Noop);
                let head = egui::Frame::NONE.inner_margin(egui::Margin { left: 9, right: 8, top: 6, bottom: 6 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(p) = &c.parent {
                        ui.add(egui::Label::new(RichText::new(format!("↳ {p}")).small().color(crate::themes::mix(top, ink, 0.8))).truncate().selectable(false)).on_hover_text(t("Дочерняя карточка", "A child card"));
                        ui.add_space(2.0);
                    }
                    ui.horizontal_top(|ui| {
                        let name = format!("{}: {}", t("Срочность", "Urgency"), grade.map_or(t("Не задана", "Not set").to_string(), Urgency::title));
                        let mut menu = |r: egui::Response| {
                            let r = r.on_hover_text(&name);
                            egui::Popup::menu(&r).show(|ui| {
                                if let Some(u) = urgency_items(app, ui, &c.card.urgency) {
                                    acts.push(Act::Urgency(c.id.clone(), u));
                                }
                            });
                        };
                        // Its number on the left and the grade's name on the
                        // right, like buttons; the name's first line level
                        // with them.
                        let wide = ui.available_width();
                        let no = tag(ui, &c.no, wide * 0.4, top, ink);
                        let h = no.rect.height();
                        no.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("№ {}", c.no)));
                        menu(no);
                        if c.running {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(12.0, h), egui::Sense::hover());
                            egui::Spinner::new().color(ink).paint_at(ui, Rect::from_center_size(r.center(), Vec2::splat(12.0)));
                        }
                        let right = grade.map(|u| (u.title(), tag_text(ui, &u.title(), wide * 0.4, ink).size().x + 2.0 * TAG_SIDE + 5.0));
                        let w = ui.available_width() - if rest { 19.0 } else { 0.0 } - right.as_ref().map_or(0.0, |x| x.1);
                        let font = egui::FontId::proportional(14.5);
                        let caps = caps(ui, &font);
                        let title = ui.painter().layout(c.title.clone(), font, if done { crate::themes::mix(top, ink, 0.75) } else { ink }, w.max(20.0));
                        let up = (caps.center().y - h / 2.0).round();
                        let (at, _) = ui.allocate_exact_size(Vec2::new(w.max(20.0), h.max(title.size().y - up)), egui::Sense::hover());
                        ui.painter().galley(at.min - Vec2::new(0.0, up), title, ink);
                        if let Some((name, _)) = &right {
                            let r = tag(ui, name, wide * 0.4, top, ink);
                            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{}: {name}", t("Срочность", "Urgency"))));
                            menu(r);
                        }
                        if rest {
                            let (r, hit) = ui.allocate_exact_size(Vec2::new(14.0, h), egui::Sense::click());
                            let turn = ui.ctx().animate_bool_responsive(hit.id.with("turn"), !c.card.folded);
                            crate::ui::paint_chevron(ui.painter(), r.center(), 8.5, turn, if hit.hovered() { ink } else { crate::themes::mix(top, ink, 0.8) });
                            if hit.on_hover_text(if c.card.folded { t("Развернуть", "Unfold") } else { t("Свернуть", "Fold") }).clicked() {
                                acts.push(Act::Hide(c.id.clone()));
                            }
                        }
                    });
                });
                let shown = if c.card.folded { &c.bits[..first] } else { &c.bits[..] };
                let below = !shown.is_empty() || marked(c) || (!c.card.folded && !c.kids.is_empty());
                // The band goes on behind the text's round corners.
                let mut b = head.response.rect;
                let mut round = egui::CornerRadius::same(ROUND);
                if below {
                    b.max.y += ROUND as f32;
                    (round.sw, round.se) = (0, 0);
                }
                ui.painter().set(band, egui::Shape::rect_filled(b, round, top));
                if !below {
                    return;
                }
                egui::Frame::NONE.fill(fill).corner_radius(ROUND).inner_margin(egui::Margin { left: 9, right: 8, top: 7, bottom: 7 }).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 3.0;
                    if !shown.is_empty() {
                        ui.scope(|ui| {
                            ui.style_mut().interaction.selectable_labels = false;
                            if let Some(b) = bits_view(app, ui, shown, &c.card.shut, c.dialect, 0.9, fill) {
                                acts.push(Act::Shut(c.id.clone(), b));
                            }
                        });
                    }
                    marks(app, ui, c, done);
                    if !c.card.folded {
                        kids(app, ui, c, acts);
                    }
                });
            });
            ui.painter().rect_stroke(all.response.rect, ROUND, Stroke::new(1.5, c.color), egui::StrokeKind::Inside);
        })
        .response;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &c.title));
    if r.drag_started() {
        acts.push(Act::Lift(c.id.clone()));
    }
    if r.clicked() {
        acts.push(Act::Open(c.id.clone()));
    }
    r.context_menu(|ui| {
        let mut item = |ui: &mut egui::Ui, text: &str, a: Act| {
            if ui.button(text).clicked() {
                acts.push(a);
                ui.close();
            }
        };
        item(ui, t("Открыть", "Open"), Act::Open(c.id.clone()));
        item(ui, t("Перейти к вкладке", "Go to the tab"), Act::Go(c.id.clone()));
        if rest {
            item(ui, if c.card.folded { t("Развернуть", "Unfold") } else { t("Свернуть", "Fold") }, Act::Hide(c.id.clone()));
        }
        if c.parent.is_none() {
            item(ui, t("Дочерняя карточка…", "Child card…"), Act::Child(c.id.clone()));
        }
        if let Some(col) = status_items(app, ui, &c.id) {
            acts.push(Act::Set(c.id.clone(), col));
        }
        ui.menu_button(t("Срочность", "Urgency"), |ui| {
            if let Some(u) = urgency_items(app, ui, &c.card.urgency) {
                acts.push(Act::Urgency(c.id.clone(), u));
            }
        });
        ui.separator();
        if ui.button(t("В архив", "To the archive")).clicked() {
            acts.push(Act::Archive(c.id.clone()));
            ui.close();
        }
        if ui.button(t("Убрать с канбана", "Off the kanban")).on_hover_text(t("Вкладка останется как есть", "The tab stays as it is")).clicked() {
            acts.push(Act::Drop(c.id.clone()));
            ui.close();
        }
    });
    r
}

/// SQL coloured as in the editor.
fn sql_job(text: &str, d: crate::sql::Dialect, settings: &crate::config::Settings, ui: &egui::Ui, size: f32) -> egui::text::LayoutJob {
    let cx = crate::editor::Ctx { dialect: d, settings, dark: ui.visuals().dark_mode, issues: &[], server_err: None, rels: &[], lent: &[], routines: &[], db: crate::sql::complete::NO_DB, rows: 1, other: None, read_only: true, outer_wheel: false, under: None };
    let bold = ui.ctx().fonts(|f| f.families().iter().any(|x| *x == egui::FontFamily::Name("mono-bold".into())));
    crate::editor::layout(text, &cx, None, size, bold)
}

/// A card's text laid out: Markdown, the SQL coloured in its frames, each
/// folded by its arrow (which one was, now).
fn bits_view(app: &App, ui: &mut egui::Ui, bits: &[Piece], shut: &[String], d: crate::sql::Dialect, k: f32, ground: Color32) -> Option<String> {
    let mut hit = None;
    // Code: a little darker than what it lies on.
    let code = crate::themes::mix(ground, Color32::BLACK, if ui.visuals().dark_mode { 0.25 } else { 0.06 });
    ui.visuals_mut().code_bg_color = code;
    for b in bits {
        match b.kind {
            CellKind::Markdown => {
                // (A wide table's cut at the edge, the card isn't stretched.)
                let at = Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), 1e5));
                let mut inner = ui.new_child(egui::UiBuilder::new().id_salt(&b.id).max_rect(at).layout(egui::Layout::top_down(egui::Align::Min)));
                inner.set_clip_rect(at.intersect(ui.clip_rect()));
                crate::notebook_ui::markdown_at(&mut inner, &b.text, k);
                let h = inner.min_rect().height();
                ui.allocate_exact_size(Vec2::new(at.width(), h), egui::Sense::hover());
            }
            CellKind::Sql => {
                let closed = shut.contains(&b.id);
                let v = ui.visuals();
                let line = Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color);
                egui::Frame::NONE.fill(code).stroke(line).corner_radius(6).inner_margin(egui::Margin::symmetric(6, 4)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let size = app.settings.font_size * k * 0.92;
                    let text = b.text.trim_matches('\n');
                    ui.horizontal(|ui| {
                        let r = crate::ui::chevron(ui, !closed).on_hover_text(if closed { t("Развернуть код", "Unfold the code") } else { t("Свернуть код", "Fold the code") });
                        if r.clicked() {
                            hit = Some(b.id.clone());
                        }
                        if closed {
                            let first = text.lines().find(|l| !l.trim().is_empty()).unwrap_or_default().trim();
                            ui.add(egui::Label::new(sql_job(first, d, &app.settings, ui, size)).truncate());
                        } else {
                            ui.label(RichText::new("SQL").small().weak());
                        }
                    });
                    if !closed {
                        ui.add(egui::Label::new(sql_job(text, d, &app.settings, ui, size)).wrap());
                    }
                });
            }
        }
        ui.add_space(3.0);
    }
    hit
}

/// Whether a card has any marks to show.
fn marked(c: &View) -> bool {
    !c.card.labels.is_empty() || c.card.due().is_some() || c.checks.1 > 0
}

/// A card's labels, its date, what's done of it.
fn marks(app: &App, ui: &mut egui::Ui, c: &View, done: bool) {
    let due = c.card.due();
    if !marked(c) {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        for l in &c.card.labels {
            if let Some(d) = app.settings.labels.get(*l as usize) {
                dot(ui, Some(rgb(d.color)), 11.0).on_hover_text(label_name(&app.settings.labels, *l as usize));
            }
        }
        if let Some(d) = due {
            let today = chrono::Local::now().date_naive();
            let (color, tip) = match d.cmp(&today) {
                _ if done => (ui.visuals().weak_text_color(), t("Срок", "Due")),
                std::cmp::Ordering::Less => (crate::ui::RED, t("Срок прошёл", "Overdue")),
                std::cmp::Ordering::Equal => (Color32::from_rgb(239, 108, 0), t("Срок сегодня", "Due today")),
                std::cmp::Ordering::Greater => (ui.visuals().text_color(), t("Срок", "Due")),
            };
            ui.add(egui::Label::new(RichText::new(kanban::show_date(d)).small().color(color)).selectable(false)).on_hover_text(tip);
        }
        if c.checks.1 > 0 {
            ui.add(egui::Label::new(RichText::new(format!("☑ {}/{}", c.checks.0, c.checks.1)).small().weak()).selectable(false)).on_hover_text(t("Чек-лист карточки", "The card's checklist"));
        }
    });
}

/// A main card's children: how many are done, and (unfolded) each.
fn kids(app: &App, ui: &mut egui::Ui, c: &View, acts: &mut Vec<Act>) {
    if c.kids.is_empty() {
        return;
    }
    let ready = c.kids.iter().filter(|k| k.col.is_some_and(|x| app.session.columns[x].done)).count();
    ui.separator();
    let hit = ui.horizontal(|ui| {
        let r = crate::ui::chevron(ui, !c.card.kids_shut);
        let text = format!("{} {ready} / {}", t("Дочерние:", "Children:"), c.kids.len());
        let l = ui.add(egui::Label::new(RichText::new(text).small()).selectable(false).sense(egui::Sense::click()));
        let (b, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().max(10.0), 4.0), egui::Sense::hover());
        ui.painter().rect_filled(b, 2.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
        ui.painter().rect_filled(Rect::from_min_size(b.min, Vec2::new(b.width() * ready as f32 / c.kids.len() as f32, b.height())), 2.0, crate::ui::GREEN);
        r.clicked() || l.clicked()
    });
    if hit.inner {
        acts.push(Act::Kids(c.id.clone()));
    }
    if !c.card.kids_shut {
        if let Some(id) = kid_rows(app, ui, &c.kids) {
            acts.push(Act::Open(id));
        }
    }
}

/// The children, a line each: how urgent, the name, the status. The one
/// clicked.
fn kid_rows(app: &App, ui: &mut egui::Ui, kids: &[Kid]) -> Option<String> {
    let mut hit = None;
    for k in kids {
        ui.push_id(&k.id, |ui| {
            ui.horizontal(|ui| {
                dot(ui, k.urgency, 11.0);
                if k.running {
                    ui.add(egui::Spinner::new().size(10.0));
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let col = k.col.map(|x| &app.session.columns[x]);
                    if let Some(col) = col {
                        dot(ui, Some(rgb(col.color)), 8.0).on_hover_text(col.title());
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let mut name = RichText::new(&k.title).small();
                        if col.is_some_and(|c| c.done) {
                            name = name.strikethrough().weak();
                        }
                        if ui.add(egui::Button::new(name).frame(false).truncate()).clicked() {
                            hit = Some(k.id.clone());
                        }
                    });
                });
            });
        });
    }
    hit
}

/// A card in its window: its text looked at, or typed when there's none.
pub fn open(app: &mut App, id: String) {
    let Some(card) = app.card_of(&id).cloned() else { return };
    let due = card.due().map(kanban::show_date).unwrap_or_default();
    let mut e = Edit { id: Some(id), new: New { card, ..Default::default() }, due, field: field(), write: false, seen: String::new(), gone: Vec::new(), own: None, focus: false, typing: false };
    if look(app, &mut e) {
        e.write = e.new.text.trim().is_empty();
        e.focus = e.write;
        app.kanban.edit = Some(e);
    }
}

/// What an open card is now, its tab changed elsewhere too. False: gone.
fn look(app: &App, e: &mut Edit) -> bool {
    let Some(id) = &e.id else { return true };
    let Some((w, k)) = app.tab_at(id) else { return false };
    let ws = &app.session.workspaces[w];
    let x = &ws.tabs[k];
    if x.card.due != e.new.card.due {
        e.due = x.card.due().map(kanban::show_date).unwrap_or_default();
    }
    let (title, conn) = if x.about { (&ws.name, &ws.conn) } else { (&x.title, &x.conn) };
    (e.new.title, e.new.conn, e.new.card) = (title.clone(), conn.clone(), x.card.clone());
    let now = card_text::of(x);
    if now != e.seen {
        (e.new.text, e.seen) = (now.clone(), now);
    }
    x.card.on
}

pub fn windows(app: &mut App, ctx: &egui::Context) {
    card_window(app, ctx);
    grades_window(app, ctx);
    ask_window(app, ctx);
}

fn card_window(app: &mut App, ctx: &egui::Context) {
    let Some(mut e) = app.kanban.edit.take() else { return };
    if !look(app, &mut e) {
        return;
    }
    let today = chrono::Local::now().date_naive();
    let is_new = e.id.is_none();
    let (mut open, mut ok, mut go, mut fold) = (true, false, false, false);
    let date = |s: &str| if s.trim().is_empty() { Some(String::new()) } else { kanban::parse_date(s, today).map(|d| d.to_string()) };
    // Where its text is; whether it can be typed here.
    let at = e.id.clone().or_else(|| e.new.tab.clone());
    let tab = at.as_ref().and_then(|id| app.find_tab(id));
    let held = tab.is_some_and(|x| app.sync.held_elsewhere(&x.id));
    let noted = tab.is_some_and(card_text::noted);
    let types = !held && e.new.text.len() < LONG;
    let mains: Vec<(String, String)> = app.cards().into_iter().map(|(w, k)| &app.session.workspaces[w].tabs[k]).filter(|x| app.parent_card(&x.card).is_none() && Some(&x.id) != at.as_ref()).map(|x| (x.id.clone(), app.card_title(&x.id))).collect();
    let children = at.as_ref().map(|id| kids_of(app, id)).unwrap_or_default();
    let child = mains.iter().any(|m| m.0 == e.new.card.parent);
    let conn = match at.as_ref().and_then(|id| app.tab_at(id)) {
        Some((w, k)) => app.tab_conn(&app.session.workspaces[w], &app.session.workspaces[w].tabs[k]),
        None => e.new.conn.clone().or_else(|| app.tab_at(&e.new.card.parent).and_then(|(w, _)| app.session.workspaces[w].conn.clone())),
    };
    let mut picked: Option<Option<String>> = None;
    let mut to_kid: Option<Option<String>> = None;
    let mut shut_now = None;
    let dialect = app.dialect_of(conn.as_deref());
    let was_typing = e.typing;
    let (mut set, mut typed) = (false, false);
    let size = (ctx.content_rect().size() - Vec2::new(80.0, 120.0)).min(Vec2::new(680.0, 600.0));
    egui::Window::new(if is_new { t("Новая карточка", "New card") } else { t("Карточка", "Card") }).id(egui::Id::new("kanban-card-window")).default_pos(ctx.content_rect().center() - size / 2.0).default_size(size).min_width(420.0).collapsible(false).open(&mut open).show(ctx, |ui| {
        ui.horizontal_wrapped(|ui| {
            if is_new {
                ui.label(t("Вкладка", "Tab"));
                let new = t("новая", "a new one");
                let cur = tab.map_or(new.to_string(), |x| app.card_title(&x.id));
                egui::ComboBox::from_id_salt("kanban-tab").selected_text(cur).height(320.0).show_ui(ui, |ui| {
                    if ui.selectable_label(tab.is_none(), new).clicked() {
                        picked = Some(None);
                    }
                    for (w, ws) in app.session.workspaces.iter().enumerate() {
                        let free: Vec<&crate::config::Tab> = ws.tabs.iter().filter(|x| !x.kanban && !x.card.on).collect();
                        if !free.is_empty() {
                            ui.label(RichText::new(ws_name(app, w)).small().color(rgb(ws.color)));
                        }
                        for x in free {
                            if ui.selectable_label(at.as_ref() == Some(&x.id), format!("  {}", crate::ui::tab_title(x))).clicked() {
                                picked = Some(Some(x.id.clone()));
                            }
                        }
                    }
                });
            }
            // (One with children stays a main one.)
            ui.add_enabled_ui(children.is_empty(), |ui| {
                let main = t("Основная", "Main");
                let cur = mains.iter().find(|m| m.0 == e.new.card.parent).map_or(main.to_string(), |m| format!("↳ {}", m.1));
                egui::ComboBox::from_id_salt("kanban-parent").selected_text(cur).height(320.0).show_ui(ui, |ui| {
                    set |= ui.selectable_value(&mut e.new.card.parent, String::new(), main).changed();
                    if !mains.is_empty() {
                        ui.label(RichText::new(t("Дочерняя у карточки:", "A child of the card:")).small().weak());
                    }
                    for (id, name) in &mains {
                        set |= ui.selectable_value(&mut e.new.card.parent, id.clone(), format!("↳ {name}")).changed();
                    }
                });
            });
            for c in COLORS {
                let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
                ui.painter().circle_filled(r.center(), 6.0, rgb(*c));
                if e.new.card.color == Some(*c) {
                    ui.painter().circle_stroke(r.center(), 8.0, Stroke::new(1.5, ui.visuals().strong_text_color()));
                }
                if resp.on_hover_text(t("Цвет обводки", "The outline's colour")).clicked() {
                    e.new.card.color = Some(*c);
                    set = true;
                }
            }
        });
        let r = ui.add(egui::TextEdit::singleline(&mut e.new.title).id(egui::Id::new("kanban-title")).font(egui::FontId::proportional(18.0)).hint_text(t("Название", "Name")).desired_width(f32::INFINITY));
        set |= r.changed();
        if is_new && std::mem::take(&mut e.focus) {
            r.request_focus();
        }
        ok |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        ui.horizontal_wrapped(|ui| {
            let cur = app.column_of(&e.new.card).map_or(t("Без статуса", "No status").to_string(), |k| app.session.columns[k].title());
            let r = egui::ComboBox::from_id_salt("kanban-status").selected_text(cur).show_ui(ui, |ui| {
                set |= ui.selectable_value(&mut e.new.card.column, String::new(), t("Без статуса", "No status")).changed();
                for c in &app.session.columns {
                    set |= ui.selectable_value(&mut e.new.card.column, c.id.clone(), c.title()).changed();
                }
            });
            r.response.on_hover_text(t("Статус", "Status"));
            let grade = app.urgency_of(&e.new.card);
            dot(ui, grade.map(|u| rgb(u.color)), 14.0);
            let cur = grade.map_or(t("Не задана", "Not set").to_string(), Urgency::title);
            let r = egui::ComboBox::from_id_salt("kanban-urgency").selected_text(cur).show_ui(ui, |ui| {
                if let Some(u) = urgency_items(app, ui, &e.new.card.urgency) {
                    e.new.card.urgency = u;
                    set = true;
                }
            });
            r.response.on_hover_text(t("Срочность", "Urgency"));
            let none = if child { t("как у основной", "as the main card's") } else { t("нет", "none") };
            let cur = e.new.conn.as_ref().and_then(|c| app.spec(c)).map_or(none.to_string(), |s| s.title());
            let r = egui::ComboBox::from_id_salt("kanban-card-conn").selected_text(cur).show_ui(ui, |ui| {
                set |= ui.selectable_value(&mut e.new.conn, None, none).changed();
                for s in &app.conns.list {
                    set |= ui.selectable_value(&mut e.new.conn, Some(s.id.clone()), s.title()).changed();
                }
            });
            r.response.on_hover_text(t("Подключение", "Connection"));
            ui.label(t("Метки", "Colour labels"));
            let labels = e.new.card.labels.clone();
            label_dots(ui, &app.settings.labels, &mut e.new.card.labels);
            set |= labels != e.new.card.labels;
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(t("Срок", "Due"));
            let bad = date(&e.due).is_none();
            let mut f = egui::TextEdit::singleline(&mut e.due).hint_text(t("ДД.ММ.ГГГГ", "YYYY-MM-DD")).desired_width(100.0);
            if bad {
                f = f.text_color(crate::ui::RED);
            }
            let mut changed = ui.add(f).changed();
            for (name, days) in [(t("Сегодня", "Today"), 0), (t("Завтра", "Tomorrow"), 1), (t("Неделя", "A week"), 7)] {
                if ui.small_button(name).clicked() {
                    e.due = kanban::show_date(today + chrono::Days::new(days));
                    changed = true;
                }
            }
            if let Some(d) = date(&e.due).filter(|_| changed) {
                e.new.card.due = d;
                set = true;
            }
        });
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            if !is_new {
                if ui.selectable_label(!e.write || !types, t("Просмотр", "View")).clicked() {
                    e.write = false;
                }
                if ui.add_enabled(types, egui::Button::selectable(e.write && types, t("Правка", "Edit"))).clicked() && !e.write {
                    (e.write, e.focus) = (true, true);
                }
            }
            if held {
                ui.label(RichText::new(t("Сейчас правится в другом окне", "Being typed in another window")).weak());
            }
            if e.write && types {
                use crate::md::Op;
                for op in [Op::CodeBlock, Op::Check, Op::Bullet, Op::Heading(2), Op::Bold] {
                    if ui.small_button(op.label()).on_hover_text(op.hint()).clicked() {
                        crate::notebook_ui::md_op(ui.ctx(), e.field, &mut e.new.text, op);
                        typed = true;
                    }
                }
            }
        });
        // (What stands below the text, as it came out last; at first about
        // so: the window mustn't grow by it.)
        let below = ui.id().with(("kanban-below", at.is_some(), child, children.len(), noted, card_text::themed(&e.new.text)));
        let guess = 48.0 + if !is_new && !child { 34.0 + 30.0 * children.len().min(3) as f32 } else { 0.0 } + if noted || (is_new && !card_text::themed(&e.new.text)) { 26.0 } else { 0.0 };
        let h = (ui.available_height() - ui.data(|d| d.get_temp::<f32>(below)).unwrap_or(guess)).max(120.0);
        egui::ScrollArea::vertical().id_salt(("kanban-text", e.write)).max_height(h).min_scrolled_height(h).auto_shrink([false, false]).show(ui, |ui| {
            if e.write && types {
                let w = &mut ui.visuals_mut().widgets;
                for x in [&mut w.inactive, &mut w.hovered, &mut w.active, &mut w.noninteractive] {
                    x.corner_radius = ROUND.into();
                }
                typed |= text_edit(app, ui, &mut e, dialect, h);
                return;
            }
            {
                let bits = tab.map(|x| kanban::pieces(x, 1000)).unwrap_or_default();
                let fill = ground(ui.visuals(), 0.09);
                let r = egui::Frame::NONE.fill(fill).corner_radius(ROUND).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
                    ui.set_min_size(Vec2::new(ui.available_width(), h - 16.0));
                    if bits.is_empty() {
                        ui.label(RichText::new(t("Пока пусто", "Nothing here yet")).weak());
                    }
                    shut_now = bits_view(app, ui, &bits, &e.new.card.shut, dialect, 1.0, fill);
                }).response;
                if types && ui.input(|i| i.pointer.button_double_clicked(egui::PointerButton::Primary)) && r.contains_pointer() {
                    (e.write, e.focus) = (true, true);
                }
            }
        });
        let top = ui.cursor().top();
        if noted {
            ui.label(RichText::new(t("Эта вкладка заметок не хранит: слова останутся в карточке, код виден под ними", "This tab keeps no notes: the words stay in the card, its code is shown below them")).small().weak());
        } else if is_new && !card_text::themed(&e.new.text) {
            ui.label(RichText::new(t("Начните текст с темы: пара слов о задаче перед кодом", "Start the text with its subject: a few words before any code")).small().weak());
        }
        if !is_new && !child {
            ui.horizontal(|ui| {
                ui.label(format!("{} {}", t("Дочерние:", "Children:"), children.len()));
                if ui.small_button("➕").on_hover_text(t("Дочерняя карточка…", "Child card…")).clicked() {
                    to_kid = Some(None);
                }
            });
            egui::ScrollArea::vertical().id_salt("kanban-kids").max_height(90.0).show(ui, |ui| {
                if let Some(id) = kid_rows(app, ui, &children) {
                    to_kid = Some(Some(id));
                }
            });
        }
        ui.separator();
        ui.horizontal(|ui| {
            if is_new {
                let fits = !e.new.title.trim().is_empty() && date(&e.due).is_some() && card_text::themed(&e.new.text);
                ok &= fits;
                ok |= ui.add_enabled(fits, egui::Button::new(RichText::new(t("Создать", "Create")).strong())).clicked();
            } else {
                fold = ui.button(t("Свернуть", "Fold")).clicked();
                go = ui.button(t("Перейти к вкладке", "Go to the tab")).on_hover_text(t("Запускать код можно во вкладке", "Code is run in the tab")).clicked();
            }
        });
        let used = ui.cursor().top() - top + ui.spacing().item_spacing.y;
        ui.data_mut(|d| d.insert_temp(below, used));
    });
    // (The first Esc only ends the typing.)
    if crate::nav::esc(ctx) {
        if was_typing {
            (e.write, e.typing) = (is_new, false);
        } else {
            open = false;
        }
    }
    let Some(id) = e.id.clone() else {
        if ok {
            e.new.card.due = date(&e.due).unwrap_or_default();
            app.make_card(e.new);
        } else if open {
            app.kanban.edit = Some(e);
            if let Some(id) = picked {
                pick_tab(app, id);
            }
        }
        return;
    };
    if let Some(b) = shut_now {
        shut(&mut e.new.card, &b);
        set = true;
    }
    if set {
        set_card(app, &id, &e.new);
    }
    if typed {
        let text = e.new.text.clone();
        let done = app.put_card_text(&id, &text, &mut e.gone);
        // (What the tab has of it: no change from elsewhere.)
        if done {
            e.seen = app.find_tab(&id).map(card_text::of).unwrap_or_default();
        } else {
            e.new.text = e.seen.clone();
        }
    }
    if go {
        app.go_tab(&id);
    } else if let Some(kid) = to_kid {
        match kid {
            Some(kid) => self::open(app, kid),
            None => {
                let first = app.session.columns.first().map(|c| c.id.clone()).unwrap_or_default();
                new_card(app, id, first);
            }
        }
    } else if open && !fold {
        app.kanban.edit = Some(e);
    }
}

fn field() -> egui::Id {
    egui::Id::new(("kanban-card-text", crate::db::new_id()))
}

/// The card's text typed: Markdown, the SQL in its blocks coloured.
fn text_edit(app: &App, ui: &mut egui::Ui, e: &mut Edit, d: crate::sql::Dialect, h: f32) -> bool {
    let ctx = ui.ctx().clone();
    let id = e.field;
    let mut changed = false;
    if ctx.memory(|m| m.has_focus(id)) && ctx.input(|i| i.modifiers.is_none() && i.key_pressed(egui::Key::Enter)) {
        let caret = egui::TextEdit::load_state(&ctx, id).and_then(|s| s.cursor.char_range()).filter(|c| c.is_empty());
        let caret = caret.map(|c| e.new.text.char_indices().nth(c.primary.index.0).map_or(e.new.text.len(), |(b, _)| b));
        if let Some((text, at)) = caret.and_then(|c| card_text::open_block(&e.new.text, c)) {
            ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
            crate::notebook_ui::pick_in(&ctx, id, &text, at, at);
            e.new.text = text;
            changed = true;
        }
    }
    let size = app.settings.font_size;
    let mut layouter = |ui: &egui::Ui, s: &dyn egui::TextBuffer, w: f32| {
        let text = s.as_str();
        let v = ui.visuals();
        let plain = |color| egui::TextFormat { font_id: egui::FontId::monospace(size), color, ..Default::default() };
        let mut job = egui::text::LayoutJob::default();
        let words = |job: &mut egui::text::LayoutJob, s: &str| {
            for l in s.split_inclusive('\n') {
                let color = if l.starts_with('#') { v.strong_text_color() } else if l.trim_start().starts_with("```") { v.weak_text_color() } else { v.text_color() };
                job.append(l, 0.0, plain(color));
            }
        };
        let mut at = 0;
        for r in card_text::sql_ranges(text) {
            words(&mut job, &text[at..r.start]);
            let sql = sql_job(&text[r.clone()], d, &app.settings, ui, size);
            for x in &sql.sections {
                job.append(&sql.text[x.byte_range.start.0..x.byte_range.end.0], x.leading_space, x.format.clone());
            }
            at = r.end;
        }
        words(&mut job, &text[at..]);
        job.wrap.max_width = w;
        ui.fonts_mut(|f| f.layout_job(job))
    };
    let rows = (h / (size * 1.35)).floor().max(4.0) as usize;
    let hint = t("Markdown; код — между ```sql и ```", "Markdown; code goes between ```sql and ```");
    let r = ui.add(egui::TextEdit::multiline(&mut e.new.text).id(id).background_color(ground(ui.visuals(), 0.09)).hint_text(hint).desired_rows(rows).desired_width(f32::INFINITY).lock_focus(true).layouter(&mut layouter));
    changed |= r.changed();
    changed |= crate::notebook_ui::md_menu(&ctx, &r, id, &mut e.new.text);
    if !changed && e.focus {
        r.request_focus();
        e.focus = false;
    }
    e.typing = r.has_focus();
    changed
}

/// A card's name, marks and connection as set in its window.
fn set_card(app: &mut App, id: &str, n: &New) {
    let Some(c) = app.card_mut(id) else { return };
    // (The column by a move: it can be taken back.)
    let was = c.column.clone();
    *c = Card { column: was.clone(), no: c.no, no_in: c.no_in.clone(), ..n.card.clone() };
    app.name_card(id, n.title.clone(), n.conn.clone());
    if was != n.card.column {
        app.move_card(id, &n.card.column, None);
    }
}

/// The grades of urgency: their names, colours and order, set for the whole
/// kanban.
fn grades_window(app: &mut App, ctx: &egui::Context) {
    if !app.kanban.setting {
        return;
    }
    let mut open = true;
    let mut v = app.session.urgency.clone();
    egui::Window::new(t("Срочность", "Urgency")).id(egui::Id::new("kanban-grades")).default_pos(ctx.content_rect().center() - Vec2::new(170.0, 140.0)).collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
        ui.label(RichText::new(t("От спокойной к самой срочной", "From the calmest to the most urgent")).weak());
        let (mut swap, mut drop) = (None, None);
        let n = v.len();
        for (k, u) in v.iter_mut().enumerate() {
            ui.push_id(u.id.clone(), |ui| {
                ui.horizontal(|ui| {
                    ui.color_edit_button_srgb(&mut u.color).on_hover_text(t("Цвет", "Colour"));
                    let hint = Urgency { name: String::new(), ..u.clone() }.title();
                    ui.add(egui::TextEdit::singleline(&mut u.name).hint_text(hint).desired_width(180.0));
                    if ui.add_enabled(k > 0, egui::Button::new("⏶")).clicked() {
                        swap = Some((k - 1, k));
                    }
                    if ui.add_enabled(k + 1 < n, egui::Button::new("⏷")).clicked() {
                        swap = Some((k, k + 1));
                    }
                    if ui.button("🗑").on_hover_text(t("Удалить степень; её карточки останутся без срочности", "Delete the grade; its cards are left with none")).clicked() {
                        drop = Some(k);
                    }
                });
            });
        }
        if let Some((a, b)) = swap {
            v.swap(a, b);
        }
        if let Some(k) = drop {
            v.remove(k);
        }
        if ui.button(format!("➕ {}", t("Степень", "Grade"))).clicked() {
            let free: Vec<Rgb> = COLORS.iter().filter(|c| !v.iter().any(|u| u.color == **c)).copied().collect();
            v.push(Urgency { name: t("Степень", "Grade").into(), color: free.first().copied().unwrap_or(COLORS[0]), ..Default::default() });
        }
    });
    if v != app.session.urgency {
        app.kanban.grades.retain(|g| v.iter().any(|u| u.id == *g));
        app.session.urgency = v;
        app.touch();
    }
    if !open || crate::nav::esc(ctx) {
        app.kanban.setting = false;
    }
}

fn ask_window(app: &mut App, ctx: &egui::Context) {
    let Some(ask) = app.kanban.ask.clone() else { return };
    let (head, text, go) = match &ask {
        Ask::Column(id) => {
            let name = app.session.columns.iter().find(|c| c.id == *id).map(Column::title).unwrap_or_default();
            (format!("{} «{name}»?", t("Удалить колонку", "Delete the column")), t("Её карточки останутся без статуса, вкладки не изменятся.", "Its cards stay with no status; the tabs don't change."), t("Удалить", "Delete"))
        }
        Ask::Item(id) => {
            let name = app.archive.list.iter().find(|i| i.id == *id).map(|i| i.title().to_string()).unwrap_or_default();
            (format!("{} «{name}»?", t("Удалить навсегда", "Delete for good")), t("Вернуть это будет нельзя.", "There's no way back."), t("Удалить", "Delete"))
        }
        Ask::Everything => (format!("{} ({})", t("Очистить архив?", "Empty the archive?"), app.archive.list.len()), t("Всё в архиве удалится навсегда, вернуть это будет нельзя.", "Everything in the archive is deleted for good, with no way back."), t("Удалить всё", "Delete everything")),
    };
    let mut answer = None;
    egui::Modal::new(egui::Id::new("kanban-ask")).show(ctx, |ui| {
        ui.set_max_width(400.0);
        ui.heading(head);
        ui.label(text);
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            if ui.add(crate::ui::tinted(go.into(), crate::ui::RED)).clicked() {
                answer = Some(true);
            }
            if ui.button(t("Отмена", "Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                answer = Some(false);
            }
        });
    });
    let Some(yes) = answer else { return };
    app.kanban.ask = None;
    if !yes {
        return;
    }
    match ask {
        Ask::Column(id) => app.delete_column(&id),
        Ask::Item(id) => app.archive.delete(&id),
        Ask::Everything => {
            for id in app.archive.list.iter().map(|i| i.id.clone()).collect::<Vec<_>>() {
                app.archive.delete(&id);
            }
        }
    }
}

fn archive(app: &mut App, ui: &mut egui::Ui) {
    let q = app.kanban.archive_query.trim().to_lowercase();
    let found: Vec<usize> = (0..app.archive.list.len()).filter(|i| q.is_empty() || app.archive.list[*i].hay.contains(&q)).collect();
    if found.is_empty() {
        ui.add_space(12.0);
        ui.label(RichText::new(if q.is_empty() { t("В архиве пусто. Закрытые вкладки и пространства попадают сюда, а не удаляются.", "The archive is empty. Closed tabs and workspaces come here instead of being deleted.") } else { t("Ничего не нашлось", "Nothing found") }).weak());
        return;
    }
    let (mut back, mut drop) = (None, None);
    let mut peek = app.kanban.peek.clone();
    egui::ScrollArea::vertical().id_salt("archive").auto_shrink([false, false]).show(ui, |ui| {
        for i in found {
            let it = &app.archive.list[i];
            let on = peek.as_ref() == Some(&it.id);
            ui.push_id(&it.id, |ui| {
                ui.horizontal(|ui| {
                    let r = crate::ui::chevron(ui, on);
                    dot(ui, Some(rgb(it.ws.color)), 12.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("🗑").on_hover_text(t("Удалить навсегда…", "Delete for good…")).clicked() {
                            drop = Some(it.id.clone());
                        }
                        if ui.button(t("Вернуть", "Bring back")).clicked() {
                            back = Some(it.id.clone());
                        }
                        ui.label(RichText::new(it.when.get(..16).unwrap_or(&it.when)).weak());
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            let name = if it.title().trim().is_empty() { t("без имени", "untitled") } else { it.title() };
                            let l = ui.add(egui::Label::new(RichText::new(name).strong()).truncate().selectable(false).sense(egui::Sense::click()));
                            if r.clicked() || l.clicked() {
                                peek = if on { None } else { Some(it.id.clone()) };
                            }
                            let of = if it.whole { format!("{} {}", t("Вкладок:", "Tabs:"), it.ws.tabs.len()) } else { it.ws.name.clone() };
                            ui.add(egui::Label::new(RichText::new(of).weak()).truncate().selectable(false));
                        });
                    });
                });
                if on {
                    for x in &it.ws.tabs {
                        ui.indent("tab", |ui| {
                            if it.whole {
                                ui.label(RichText::new(&x.title).strong());
                            }
                            let text: String = x.full_text().chars().take(3000).collect();
                            ui.add(egui::Label::new(RichText::new(text.trim()).monospace().small()).wrap());
                        });
                    }
                }
                ui.separator();
            });
        }
    });
    app.kanban.peek = peek;
    if let Some(id) = back {
        app.restore(&id, false);
        if !app.archive.list.iter().any(|i| i.id == id) {
            app.toast(t("Вернулось на своё место", "It's back in its place"));
        }
    }
    if let Some(id) = drop {
        app.kanban.ask = Some(Ask::Item(id));
    }
}
