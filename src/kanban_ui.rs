//! The kanban's tab: the columns with their cards, a card's window, the
//! archive's list.

use std::collections::HashSet;

use egui::{Color32, Pos2, Rect, RichText, Stroke, Vec2};

use crate::app::App;
use crate::config::{COLORS, label_name};
use crate::editor::rgb;
use crate::i18n::t;
use crate::kanban::{self, Card, Column, Key, New, Undo};

const COL_MIN: f32 = 172.0;
const COL_MAX: f32 = 340.0;
const GAP: f32 = 8.0;

/// A card's window: a new one, or the marks of one there is.
pub struct Edit {
    pub key: Option<Key>,
    pub new: New,
    pub due: String,
    focus: bool,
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
    /// The children as cards of their own.
    pub split: bool,
    pub query: String,
    pub labels: Vec<u8>,
    pub conn: Option<String>,
    /// Main cards with their children listed.
    pub open: HashSet<String>,
    pub undo: Vec<Undo>,
    pub edit: Option<Edit>,
    pub ask: Option<Ask>,
    pub archive_query: String,
    /// The archive's item whose texts are shown.
    peek: Option<String>,
    drag: Option<Key>,
}

impl State {
    /// A window of it is open.
    pub fn window(&self) -> bool {
        self.edit.is_some() || self.ask.is_some()
    }

    fn filtering(&self) -> bool {
        !self.query.trim().is_empty() || !self.labels.is_empty() || self.conn.is_some()
    }
}

struct Kid {
    id: String,
    title: String,
    col: Option<usize>,
    running: bool,
}

/// A card as drawn.
struct View {
    key: Key,
    title: String,
    color: Color32,
    col: Option<usize>,
    card: Card,
    text: String,
    /// The description's checklist.
    checks: (usize, usize),
    kids: Vec<Kid>,
    /// A child's: its main card's name; and its workspace.
    parent: Option<String>,
    ws: String,
    conn: Option<String>,
    running: bool,
}

enum Act {
    Open(Key),
    Edit(Key),
    About(String),
    Child(String),
    Archive(Key),
    Set(Key, String),
    Fold(String),
    Lift(Key),
}

fn ws_name(app: &App, w: usize) -> String {
    let n = app.session.workspaces[w].name.trim();
    if n.is_empty() { format!("{} {}", t("Пространство", "Workspace"), w + 1) } else { n.to_string() }
}

fn views(app: &App) -> Vec<View> {
    let st = &app.kanban;
    let q = st.query.trim().to_lowercase();
    let fits = |v: &View| {
        let words = || q.is_empty() || v.title.to_lowercase().contains(&q) || v.text.to_lowercase().contains(&q) || v.kids.iter().any(|k| k.title.to_lowercase().contains(&q));
        (st.labels.is_empty() || v.card.labels.iter().any(|l| st.labels.contains(l))) && (st.conn.is_none() || v.conn == st.conn) && words()
    };
    let runs = |id: &str| app.rt.get(id).is_some_and(|r| r.run.is_some());
    let mut out = Vec::new();
    for (w, ws) in app.session.workspaces.iter().enumerate() {
        let name = ws_name(app, w);
        let kids: Vec<Kid> = ws.tabs.iter().filter(|x| !x.about && !x.kanban).map(|x| Kid { id: x.id.clone(), title: crate::ui::tab_title(x), col: app.column_of(&x.card), running: runs(&x.id) }).collect();
        let text = ws.tabs.iter().find(|x| x.about).map(kanban::about_text).unwrap_or_default();
        let main = View {
            key: Key::Ws(ws.id.clone()),
            title: name.clone(),
            color: rgb(ws.color),
            col: app.column_of(&ws.card),
            card: ws.card.clone(),
            checks: kanban::checks(&text),
            text,
            running: kids.iter().any(|k| k.running),
            kids,
            parent: None,
            ws: ws.id.clone(),
            conn: ws.conn.clone(),
        };
        if fits(&main) {
            out.push(main);
        }
        if !st.split {
            continue;
        }
        for x in ws.tabs.iter().filter(|x| !x.about && !x.kanban) {
            let text = kanban::about_text(x);
            let v = View {
                key: Key::Tab(x.id.clone()),
                title: crate::ui::tab_title(x),
                color: rgb(ws.color),
                col: app.column_of(&x.card),
                card: x.card.clone(),
                checks: kanban::checks(&text),
                text,
                kids: Vec::new(),
                parent: Some(name.clone()),
                ws: ws.id.clone(),
                conn: app.tab_conn(ws, x),
                running: runs(&x.id),
            };
            if fits(&v) {
                out.push(v);
            }
        }
    }
    out
}

/// The columns to pick from for a card (the menu of it, or of its tab).
pub fn status_menu(app: &mut App, ui: &mut egui::Ui, key: &Key) {
    if let Some(id) = status_items(app, ui, key) {
        app.move_card(key, &id, None);
    }
}

fn status_items(app: &App, ui: &mut egui::Ui, key: &Key) -> Option<String> {
    let now = app.card_of(key).and_then(|c| app.column_of(c));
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
        if ui.add(crate::ui::tinted(format!("➕ {}", t("Карточка", "Card")), crate::ui::GREEN)).on_hover_text(t("Новая задача: рабочее пространство с описанием или вкладка в нём", "A new task: a workspace with its description, or a tab in one")).clicked() {
            let first = app.session.columns.first().map(|c| c.id.clone()).unwrap_or_default();
            new_card(app, None, first);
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
        let defs = app.settings.labels.clone();
        label_dots(ui, &defs, &mut app.kanban.labels);
        let cur = app.kanban.conn.as_ref().and_then(|c| app.spec(c)).map_or(t("Все подключения", "All connections").to_string(), |s| s.title());
        egui::ComboBox::from_id_salt("kanban-conn").selected_text(cur).show_ui(ui, |ui| {
            ui.selectable_value(&mut app.kanban.conn, None, t("Все подключения", "All connections"));
            for s in &app.conns.list {
                ui.selectable_value(&mut app.kanban.conn, Some(s.id.clone()), s.title());
            }
        });
        if app.kanban.filtering() && ui.button("✕").on_hover_text(t("Сбросить фильтр", "Clear the filter")).clicked() {
            app.kanban.query.clear();
            app.kanban.labels.clear();
            app.kanban.conn = None;
        }
        ui.separator();
        ui.checkbox(&mut app.kanban.split, t("Дочерние отдельно", "Children apart")).on_hover_text(t("Каждая вкладка своей карточкой в колонке её статуса", "Each tab a card of its own in its status' column"));
        if ui.add_enabled(!app.kanban.undo.is_empty(), egui::Button::new("↶")).on_hover_text(t("Отменить перенос карточки (Ctrl+Z)", "Take back the card's move (Ctrl+Z)")).clicked() {
            app.undo_card();
        }
    });
}

fn new_card(app: &mut App, parent: Option<String>, column: String) {
    let conn = if parent.is_none() { app.ws().conn.clone() } else { None };
    app.kanban.edit = Some(Edit { key: None, new: New { parent, conn, card: Card { column, ..Default::default() }, ..Default::default() }, due: String::new(), focus: true });
}

fn columns(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    let free = ctx.memory(|m| m.focused().is_none()) && !crate::nav::window_open(app);
    if free && ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z)) {
        app.undo_card();
    }
    let cards = views(app);
    let cols: Vec<Option<Column>> = std::iter::once(None).chain(app.session.columns.iter().cloned().map(Some)).collect();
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
                let of = k.checked_sub(1);
                let here: Vec<usize> = (0..cards.len()).filter(|i| cards[*i].col == of).collect();
                head(app, &mut ui, col.as_ref(), k, here.len());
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
                        let r = card(app, ui, &cards[i], done, &mut acts);
                        released |= r.drag_stopped();
                        rects.push((i, r.rect));
                        crate::spot::put_place(&ctx, egui::Id::new(("kanban-card", &cards[i].key)), r.rect);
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
        let me = cards.iter().find(|c| c.key == key);
        let to = pointer.and_then(|p| col_rects.iter().position(|r| r.x_range().contains(p.x) && area.contains(p)));
        if let (Some(me), Some(p), Some(to)) = (me, pointer, to) {
            ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
            // (Among those of its kind only: a child within its own
            // workspace, as its tab does.)
            let kin: Vec<&(usize, Rect)> = rects.iter().filter(|(i, _)| {
                let c = &cards[*i];
                c.col == to.checked_sub(1) && c.key != key && match &c.key {
                    Key::Ws(_) => matches!(key, Key::Ws(_)),
                    Key::Tab(_) => matches!(key, Key::Tab(_)) && c.ws == me.ws,
                }
            }).collect();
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
                let before = before.map(|(i, _)| match &cards[*i].key {
                    Key::Ws(id) | Key::Tab(id) => id.clone(),
                });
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
            Act::Open(k) => app.open_card(&k),
            Act::About(ws) => app.open_about(&ws),
            Act::Child(ws) => {
                let first = app.session.columns.first().map(|c| c.id.clone()).unwrap_or_default();
                new_card(app, Some(ws), first);
            }
            Act::Edit(k) => edit(app, k),
            Act::Set(k, col) => app.move_card(&k, &col, None),
            Act::Fold(ws) => {
                if !app.kanban.open.remove(&ws) {
                    app.kanban.open.insert(ws);
                }
            }
            Act::Archive(Key::Ws(id)) => app.ask_close_ws(&id),
            Act::Archive(Key::Tab(id)) => {
                if let Some((w, _)) = app.tab_at(&id) {
                    app.ask_close_tabs(w, vec![id]);
                }
            }
        }
    }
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
                egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| column_menu(app, ui, c, k - 1));
                if ui.add(egui::Button::new("➕").frame(false)).on_hover_text(t("Карточка в эту колонку", "A card in this column")).clicked() {
                    new_card(app, None, c.id.clone());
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

/// A column's cards to the archive: its workspaces; its tabs, when shown
/// as cards. (Not those the filter hides.)
fn archive_column(app: &mut App, col: &str) {
    let at = app.session.columns.iter().position(|c| c.id == col);
    let keys: Vec<Key> = views(app).into_iter().filter(|v| v.col == at).map(|v| v.key).collect();
    for k in keys {
        match k {
            Key::Ws(id) => app.ask_close_ws(&id),
            Key::Tab(id) => {
                if let Some((w, _)) = app.tab_at(&id) {
                    app.ask_close_tabs(w, vec![id]);
                }
            }
        }
    }
}

fn card(app: &App, ui: &mut egui::Ui, c: &View, done: bool, acts: &mut Vec<Act>) -> egui::Response {
    let v = ui.visuals().clone();
    let carried = app.kanban.drag.as_ref() == Some(&c.key);
    let r = ui
        .scope_builder(egui::UiBuilder::new().id_salt(&c.key).sense(egui::Sense::click_and_drag()), |ui| {
            let hot = ui.response().hovered();
            if carried {
                ui.multiply_opacity(0.4);
            }
            let fill = crate::themes::mix(v.panel_fill, v.text_color(), if hot { 0.13 } else { 0.09 });
            let fr = egui::Frame::NONE.fill(fill).corner_radius(6).inner_margin(egui::Margin { left: 12, right: 8, top: 7, bottom: 7 }).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 3.0);
                if let Some(p) = &c.parent {
                    ui.add(egui::Label::new(RichText::new(p).small().color(c.color)).truncate().selectable(false));
                }
                ui.horizontal(|ui| {
                    if c.running {
                        ui.add(egui::Spinner::new().size(12.0));
                    }
                    let mut title = RichText::new(&c.title).strong();
                    if done {
                        title = title.color(v.weak_text_color());
                    }
                    ui.add(egui::Label::new(title).wrap().selectable(false));
                });
                let text = kanban::excerpt(&c.text);
                if !text.is_empty() {
                    ui.add(egui::Label::new(RichText::new(cut(&text, 140)).small().weak()).wrap().selectable(false));
                }
                marks(app, ui, c, done);
                kids(app, ui, c, acts);
            });
            let r = fr.response.rect;
            ui.painter().rect_filled(Rect::from_min_max(r.min, Pos2::new(r.left() + 4.0, r.bottom())), egui::CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, c.color);
        })
        .response;
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, &c.title));
    if r.drag_started() {
        acts.push(Act::Lift(c.key.clone()));
    }
    if r.clicked() {
        acts.push(Act::Open(c.key.clone()));
    }
    r.context_menu(|ui| {
        let mut item = |ui: &mut egui::Ui, text: &str, a: Act| {
            if ui.button(text).clicked() {
                acts.push(a);
                ui.close();
            }
        };
        item(ui, t("Открыть", "Open"), Act::Open(c.key.clone()));
        item(ui, t("Изменить…", "Edit…"), Act::Edit(c.key.clone()));
        if let Key::Ws(id) = &c.key {
            item(ui, t("Описание", "Description"), Act::About(id.clone()));
            item(ui, t("Дочерняя карточка…", "Child card…"), Act::Child(id.clone()));
        }
        if let Some(col) = status_items(app, ui, &c.key) {
            acts.push(Act::Set(c.key.clone(), col));
        }
        ui.separator();
        if ui.button(t("В архив", "To the archive")).clicked() {
            acts.push(Act::Archive(c.key.clone()));
            ui.close();
        }
    });
    r
}

/// At most `n` letters, its lines as they are.
fn cut(s: &str, n: usize) -> String {
    if s.chars().count() > n { s.chars().take(n).collect::<String>() + "…" } else { s.to_string() }
}

/// A card's labels, its date, what's done of it.
fn marks(app: &App, ui: &mut egui::Ui, c: &View, done: bool) {
    let due = c.card.due();
    if c.card.labels.is_empty() && due.is_none() && c.checks.1 == 0 {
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
            ui.add(egui::Label::new(RichText::new(format!("☑ {}/{}", c.checks.0, c.checks.1)).small().weak()).selectable(false)).on_hover_text(t("Чек-лист в описании", "The description's checklist"));
        }
    });
}

/// A main card's children: how many are done, and (unfolded) each.
fn kids(app: &App, ui: &mut egui::Ui, c: &View, acts: &mut Vec<Act>) {
    if c.kids.is_empty() || app.kanban.split {
        return;
    }
    let col = |k: &Kid| k.col.map(|x| &app.session.columns[x]);
    let set = c.kids.iter().filter(|k| k.col.is_some()).count();
    let ready = c.kids.iter().filter(|k| col(k).is_some_and(|x| x.done)).count();
    let open = app.kanban.open.contains(&c.ws);
    let r = ui.horizontal(|ui| {
        let r = crate::ui::chevron(ui, open);
        // (Those without a status aren't tasks: not counted.)
        let text = if set > 0 { format!("{} {ready} / {set}", t("Готово:", "Done:")) } else { format!("{} {}", t("Вкладок:", "Tabs:"), c.kids.len()) };
        let l = ui.add(egui::Label::new(RichText::new(text).small()).selectable(false).sense(egui::Sense::click()));
        if set > 0 {
            let (b, _) = ui.allocate_exact_size(Vec2::new(ui.available_width().max(10.0), 4.0), egui::Sense::hover());
            ui.painter().rect_filled(b, 2.0, ui.visuals().widgets.noninteractive.bg_stroke.color);
            ui.painter().rect_filled(Rect::from_min_size(b.min, Vec2::new(b.width() * ready as f32 / set as f32, b.height())), 2.0, crate::ui::GREEN);
        }
        r.clicked() || l.clicked()
    });
    if r.inner {
        acts.push(Act::Fold(c.ws.clone()));
    }
    if !open {
        return;
    }
    for k in &c.kids {
        ui.horizontal(|ui| {
            let d = dot(ui, col(k).map(|x| rgb(x.color)), 10.0);
            d.on_hover_text(col(k).map_or(t("Без статуса", "No status").to_string(), Column::title));
            if k.running {
                ui.add(egui::Spinner::new().size(10.0));
            }
            let key = Key::Tab(k.id.clone());
            let r = ui.add(egui::Button::new(RichText::new(&k.title).small()).frame(false).truncate());
            if r.clicked() {
                acts.push(Act::Open(key.clone()));
            }
            r.context_menu(|ui| {
                if ui.button(t("Изменить…", "Edit…")).clicked() {
                    acts.push(Act::Edit(key.clone()));
                    ui.close();
                }
                if let Some(col) = status_items(app, ui, &key) {
                    acts.push(Act::Set(key.clone(), col));
                }
                if ui.button(t("В архив", "To the archive")).clicked() {
                    acts.push(Act::Archive(key.clone()));
                    ui.close();
                }
            });
        });
    }
}

/// A card's window on what it is now.
pub fn edit(app: &mut App, key: Key) {
    let (title, conn, card) = match &key {
        Key::Ws(id) => {
            let Some(w) = app.ws_at(id) else { return };
            let ws = &app.session.workspaces[w];
            (ws.name.clone(), ws.conn.clone(), ws.card.clone())
        }
        Key::Tab(id) => {
            let Some(x) = app.find_tab(id) else { return };
            (x.title.clone(), x.conn.clone(), x.card.clone())
        }
    };
    let due = card.due().map(kanban::show_date).unwrap_or_default();
    app.kanban.edit = Some(Edit { key: Some(key), new: New { title, conn, card, ..Default::default() }, due, focus: true });
}

pub fn windows(app: &mut App, ctx: &egui::Context) {
    card_window(app, ctx);
    ask_window(app, ctx);
}

fn card_window(app: &mut App, ctx: &egui::Context) {
    let Some(mut e) = app.kanban.edit.take() else { return };
    let today = chrono::Local::now().date_naive();
    let is_new = e.key.is_none();
    let child = matches!(e.key, Some(Key::Tab(_))) || e.new.parent.is_some();
    let (mut open, mut ok) = (true, false);
    let due = if e.due.trim().is_empty() { Some(String::new()) } else { kanban::parse_date(&e.due, today).map(|d| d.to_string()) };
    let fits = !e.new.title.trim().is_empty() && due.is_some();
    egui::Window::new(if is_new { t("Новая карточка", "New card") } else { t("Карточка", "Card") }).id(egui::Id::new("kanban-card-window")).default_pos(ctx.content_rect().center() - Vec2::new(220.0, 200.0)).collapsible(false).resizable(false).open(&mut open).show(ctx, |ui| {
        const W: f32 = 320.0;
        egui::Grid::new("kanban-card").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            if is_new {
                ui.label(t("Тип", "Type"));
                ui.horizontal(|ui| {
                    if ui.selectable_label(!child, t("Основная", "Main")).on_hover_text(t("Рабочее пространство; описание — его первая вкладка", "A workspace; the description is its first tab")).clicked() {
                        e.new.parent = None;
                    }
                    if ui.selectable_label(child, t("Дочерняя", "Child")).on_hover_text(t("Вкладка в пространстве основной карточки", "A tab in the main card's workspace")).clicked() && !child {
                        e.new.parent = Some(app.ws().id.clone());
                        e.new.conn = None;
                    }
                });
                ui.end_row();
                if let Some(p) = &mut e.new.parent {
                    ui.label(t("Основная карточка", "Main card"));
                    let cur = app.ws_at(p).map(|w| ws_name(app, w)).unwrap_or_default();
                    egui::ComboBox::from_id_salt("kanban-parent").selected_text(cur).width(W).show_ui(ui, |ui| {
                        for w in 0..app.session.workspaces.len() {
                            ui.selectable_value(p, app.session.workspaces[w].id.clone(), ws_name(app, w));
                        }
                    });
                    ui.end_row();
                }
            }
            ui.label(t("Название", "Name"));
            let r = ui.add(egui::TextEdit::singleline(&mut e.new.title).id(egui::Id::new("kanban-title")).desired_width(W));
            if std::mem::take(&mut e.focus) {
                r.request_focus();
            }
            ok |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.end_row();
            if is_new {
                ui.label(t("Описание", "Description"));
                ui.add(egui::TextEdit::multiline(&mut e.new.text).hint_text(t("Markdown, чек-лист: - [ ] пункт", "Markdown, a checklist: - [ ] item")).desired_rows(4).desired_width(W));
                ui.end_row();
                if e.new.parent.is_some() {
                    ui.label(t("Вкладка", "Tab"));
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut e.new.sql, false, t("Блокнот", "Notebook")).on_hover_text(t("Описание в Markdown и блоки SQL", "The description in Markdown, and SQL cells"));
                        ui.selectable_value(&mut e.new.sql, true, "SQL").on_hover_text(t("Обычный скрипт, описание комментарием", "A plain script, the description as a comment"));
                    });
                    ui.end_row();
                }
            }
            ui.label(t("Статус", "Status"));
            let cur = app.column_of(&e.new.card).map_or(t("Без статуса", "No status").to_string(), |k| app.session.columns[k].title());
            egui::ComboBox::from_id_salt("kanban-status").selected_text(cur).width(W).show_ui(ui, |ui| {
                ui.selectable_value(&mut e.new.card.column, String::new(), t("Без статуса", "No status"));
                for c in &app.session.columns {
                    ui.selectable_value(&mut e.new.card.column, c.id.clone(), c.title());
                }
            });
            ui.end_row();
            ui.label(t("Метки", "Colour labels"));
            ui.horizontal(|ui| label_dots(ui, &app.settings.labels, &mut e.new.card.labels));
            ui.end_row();
            ui.label(t("Срок", "Due"));
            ui.horizontal(|ui| {
                let mut f = egui::TextEdit::singleline(&mut e.due).hint_text(t("ДД.ММ.ГГГГ", "YYYY-MM-DD")).desired_width(100.0);
                if due.is_none() {
                    f = f.text_color(crate::ui::RED);
                }
                ui.add(f);
                for (name, days) in [(t("Сегодня", "Today"), 0), (t("Завтра", "Tomorrow"), 1), (t("Неделя", "A week"), 7)] {
                    if ui.small_button(name).clicked() {
                        e.due = kanban::show_date(today + chrono::Days::new(days));
                    }
                }
            });
            ui.end_row();
            ui.label(t("Подключение", "Connection"));
            let none = if child { t("как у основной", "as the main card's") } else { t("нет", "none") };
            let cur = e.new.conn.as_ref().and_then(|c| app.spec(c)).map_or(none.to_string(), |s| s.title());
            egui::ComboBox::from_id_salt("kanban-card-conn").selected_text(cur).width(W).show_ui(ui, |ui| {
                ui.selectable_value(&mut e.new.conn, None, none);
                for s in &app.conns.list {
                    ui.selectable_value(&mut e.new.conn, Some(s.id.clone()), s.title());
                }
            });
            ui.end_row();
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ok |= ui.add_enabled(fits, egui::Button::new(RichText::new(if is_new { t("Создать", "Create") } else { t("Сохранить", "Save") }).strong())).clicked();
        });
    });
    if crate::nav::esc(ctx) {
        open = false;
    }
    if ok && fits {
        e.new.card.due = due.unwrap_or_default();
        apply(app, e);
    } else if open {
        app.kanban.edit = Some(e);
    }
}

fn apply(app: &mut App, e: Edit) {
    let Some(key) = e.key else {
        app.make_card(e.new);
        return;
    };
    // (The column by a move: it can be taken back.)
    let column = e.new.card.column.clone();
    let Some(c) = app.card_mut(&key) else { return };
    let was = c.column.clone();
    *c = Card { column: was.clone(), ..e.new.card };
    match &key {
        Key::Ws(id) => {
            if let Some(w) = app.ws_at(id) {
                let ws = &mut app.session.workspaces[w];
                (ws.name, ws.conn) = (e.new.title, e.new.conn);
            }
        }
        Key::Tab(id) => {
            if let Some((w, k)) = app.tab_at(id) {
                let x = &mut app.session.workspaces[w].tabs[k];
                (x.title, x.conn) = (e.new.title, e.new.conn);
            }
        }
    }
    app.touch();
    if was != column {
        app.move_card(&key, &column, None);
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
