//! A board's tab: the tools above, the library on the left (shapes,
//! lines, backgrounds, workspaces and their tabs, the databases' objects —
//! dragged onto the canvas or clicked), the canvas (panned by dragging
//! empty space or with the middle button, the wheel; zoomed with
//! Ctrl+wheel), what's picked set up on the right.

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use crate::app::App;
use crate::board::{self, At, AutoLink, Backdrop, Board, Dash, Field, Fold, Item, Kind, LineStyle, Link, Part, Pattern, Row, Shape, Snap, What, CODE_LINE_H, HEAD_H, MAX_ROWS, NOTE_LINE_H, PAD, ROW_H, SUB_HEAD};
use crate::config::Rgb;
use crate::db::ObjKind;
use crate::editor::rgb;
use crate::i18n::t;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Select,
    Rect,
    Ellipse,
    Diamond,
    Text,
    Brush,
    Entity,
    Arrow,
}

impl Tool {
    const ALL: [Tool; 8] = [Tool::Select, Tool::Rect, Tool::Ellipse, Tool::Diamond, Tool::Text, Tool::Brush, Tool::Entity, Tool::Arrow];

    fn tip(self) -> &'static str {
        match self {
            Tool::Select => t("Выбор и перемещение (V); пустое место тянется — холст едет, с Shift — рамка выделения", "Select and move (V); drag empty space to pan, with Shift to select by a box"),
            Tool::Rect => t("Рамка (R): протяните или щёлкните", "Frame (R): drag or click"),
            Tool::Ellipse => t("Овал (O)", "Ellipse (O)"),
            Tool::Diamond => t("Ромб — условие в блок-схеме (D)", "Diamond: a flowchart's condition (D)"),
            Tool::Text => t("Текст (T): щёлкните, где писать", "Text (T): click where to write"),
            Tool::Brush => t("Кисть (B)", "Brush (B)"),
            Tool::Entity => t("Таблица-сущность (E): имя, поля, описание", "Table entity (E): a name, fields, a note"),
            Tool::Arrow => t("Связь (A): от элемента к элементу; от поля таблицы к полю. Вид линии — в библиотеке слева", "Link (A): from item to item; from a table's field to a field. The line's look: in the library on the left"),
        }
    }

    fn key(self) -> egui::Key {
        match self {
            Tool::Select => egui::Key::V,
            Tool::Rect => egui::Key::R,
            Tool::Ellipse => egui::Key::O,
            Tool::Diamond => egui::Key::D,
            Tool::Text => egui::Key::T,
            Tool::Brush => egui::Key::B,
            Tool::Entity => egui::Key::E,
            Tool::Arrow => egui::Key::A,
        }
    }
}

fn shape_name(s: Shape) -> &'static str {
    match s {
        Shape::Rect => t("Прямоугольник", "Rectangle"),
        Shape::Ellipse => t("Овал", "Ellipse"),
        Shape::Diamond => t("Ромб — условие", "Diamond: a condition"),
        Shape::Pill => t("Начало / конец", "Start / end"),
        Shape::Parallelogram => t("Ввод / вывод", "Input / output"),
        Shape::Cylinder => t("База данных", "Database"),
        Shape::Hexagon => t("Подготовка", "Preparation"),
        Shape::Note => t("Стикер", "Sticky note"),
    }
}

fn pattern_name(p: Pattern) -> &'static str {
    match p {
        Pattern::Plain => t("Зона — заливка", "Zone: plain"),
        Pattern::Dots => t("Зона в точку", "Zone: dots"),
        Pattern::Grid => t("Зона в клетку", "Zone: grid"),
        Pattern::Stripes => t("Зона в полоску", "Zone: stripes"),
    }
}

/// The lines in the library: their look and name.
fn line_presets() -> Vec<(LineStyle, &'static str)> {
    let s = LineStyle::default();
    vec![
        (s, t("Стрелка", "Arrow")),
        (LineStyle { end: false, ..s }, t("Линия", "Line")),
        (LineStyle { dash: Dash::Dashed, ..s }, t("Пунктирная стрелка", "Dashed arrow")),
        (LineStyle { dash: Dash::Dotted, end: false, ..s }, t("Точечная линия", "Dotted line")),
        (LineStyle { start: true, ..s }, t("Двусторонняя", "Both ways")),
        (LineStyle { width: 3.5, ..s }, t("Жирная стрелка", "Thick arrow")),
    ]
}

#[derive(Clone, Debug, Default)]
enum Gesture {
    #[default]
    None,
    Pan,
    /// Moving the picked items: how far the pointer went, the item held
    /// and where it started (on the grid: it lands on its points, the
    /// rest along).
    Move(Vec2, u64, Pos2),
    /// Resizing an item by its corner.
    Resize(u64),
    /// A line's end dragged (true: its second).
    End(u64, bool),
    Draw(Vec<[f32; 2]>),
    /// A frame or an entity being drawn: from, to.
    Make(Pos2, Pos2),
    /// A link being drawn: from the item (a place in it, its row), to the pointer.
    Link(u64, board::At, Option<usize>, Pos2),
    /// Picking by a box.
    Band(Pos2, Pos2),
}

/// The boards' tools: one set for every board.
pub struct State {
    pub tool: Tool,
    pub color: Rgb,
    pub width: f32,
    /// The look of links drawn next.
    pub line: LineStyle,
    pub sel: Vec<u64>,
    /// A link picked (instead of items).
    pub sel_link: Option<u64>,
    /// In the picked notebook or workspace: the statement picked (tab, part).
    pub sub: Option<(usize, usize)>,
    /// An item whose text is being typed on the canvas.
    pub edit: Option<u64>,
    /// Frames the text field still asks for the keys (the click that
    /// made it lets go meanwhile).
    edit_fresh: u8,
    gesture: Gesture,
    /// The main field of the properties gets the keys (next frame).
    focus_prop: u8,
    /// The search in "Add → database object".
    pub find: String,
    /// The library on the left shown.
    pub lib: bool,
    /// The properties' window: of what.
    pub win: Option<Win>,
    /// What the right-click menu is about.
    menu: Option<Win>,
    /// …a link drawn by itself (its key), a table's field.
    menu_auto: Option<String>,
    menu_field: Option<usize>,
    /// The tables' links drawn by themselves, kept till what they come
    /// from changes (`Board::auto_sig`).
    pub auto: (u64, Vec<AutoLink>),
    /// The links' ways, found bit by bit (a big schema's take seconds).
    ways: Ways,
    /// When columns and keys were last looked for: on which board, how
    /// many items it had.
    filled: Option<(std::time::Instant, (String, usize))>,
    /// A board whose view changed: saved at that time.
    view_save: Option<(String, std::time::Instant)>,
    /// Fields' dots (with the key colours they were made with).
    dots: (std::collections::BTreeMap<String, Rgb>, Dots),
    /// A table's field clicked: its links lit (item, field).
    pub hl: Option<(u64, usize)>,
}

/// Links' ways kept: each with where things stood when it was found.
/// Routing is slow, so each frame finds only what time leaves room for;
/// meanwhile the old way (its ends still in place) or a quick one.
#[derive(Default)]
struct Ways {
    board: String,
    map: std::collections::HashMap<String, Way>,
    /// Some way not fresh yet: more frames wanted.
    behind: bool,
    /// Where things stood last frame; they still move (a drag): ways
    /// whose ends stand wait till they settle.
    last_geo: u64,
    moving: bool,
}

struct Way {
    geo: u64,
    ends: [u32; 10],
    path: Vec<Pos2>,
    /// Found going round everything (not the quick one).
    full: bool,
}

/// The farthest out a board goes (a schema of thousands seen whole).
const MIN_ZOOM: f32 = 0.02;

/// Time each frame may spend finding links' ways.
const ROUTE_BUDGET: std::time::Duration = std::time::Duration::from_millis(8);

fn ends_key(e: ((Rect, Option<f32>), (Rect, Option<f32>))) -> [u32; 10] {
    let ((ra, ya), (rb, yb)) = e;
    [ra.min.x, ra.min.y, ra.max.x, ra.max.y, ya.unwrap_or(f32::NAN), rb.min.x, rb.min.y, rb.max.x, rb.max.y, yb.unwrap_or(f32::NAN)].map(f32::to_bits)
}

impl Ways {
    /// Started on the board (another board: nothing kept).
    fn on(&mut self, b: &Board, geo: u64) {
        if self.board != b.id {
            self.board = b.id.clone();
            self.map.clear();
        }
        self.behind = false;
        self.moving = geo != self.last_geo;
        self.last_geo = geo;
    }

    /// The link's way: kept while still true; else found now if `until`
    /// leaves time; else the kept one if its ends stand; else a quick one.
    fn get(&mut self, b: &Board, key: &str, l: &Link, geo: u64, until: Option<std::time::Instant>) -> Option<Vec<Pos2>> {
        // (Nothing moved since it was found: its ends neither.)
        if let Some(w) = self.map.get(key).filter(|w| w.geo == geo && w.full) {
            return Some(w.path.clone());
        }
        let ends = ends_key(b.link_ends(l)?);
        if let Some(w) = self.map.get(key).filter(|w| w.ends == ends && w.geo == geo && w.full) {
            return Some(w.path.clone());
        }
        let standing = self.map.get(key).is_some_and(|w| w.ends == ends);
        if until.is_some_and(|t| std::time::Instant::now() < t) && !(standing && self.moving) {
            let path = b.link_path(l)?;
            self.map.insert(key.to_string(), Way { geo, ends, path: path.clone(), full: true });
            return Some(path);
        }
        self.behind = true;
        if let Some(w) = self.map.get(key).filter(|w| w.ends == ends) {
            return Some(w.path.clone());
        }
        let path = b.link_path_quick(l)?;
        self.map.insert(key.to_string(), Way { geo, ends, path: path.clone(), full: false });
        Some(path)
    }

    /// The board rect the link may take: its found way's while nothing
    /// moved, else round its ends.
    fn span(&self, b: &Board, key: &str, l: &Link, geo: u64) -> Option<Rect> {
        if let Some(w) = self.map.get(key).filter(|w| w.geo == geo && w.full) {
            return Some(Rect::from_points(&w.path));
        }
        let ((ra, _), (rb, _)) = b.link_ends(l)?;
        Some(ra.union(rb).expand(360.0))
    }

    /// A point's distance from the link's way (as drawn; nothing routed).
    fn dist(&mut self, b: &Board, key: &str, l: &Link, geo: u64, p: Pos2) -> f32 {
        self.get(b, key, l, geo, None).map_or(f32::INFINITY, |v| v.windows(2).map(|w| board::dist_to_segment(p, w[0], w[1])).fold(f32::INFINITY, f32::min))
    }

    /// Only these links' ways kept.
    fn keep(&mut self, keys: &std::collections::HashSet<String>) {
        self.map.retain(|k, _| keys.contains(k));
    }
}

fn link_key(l: &Link) -> String {
    format!("l:{}", l.id)
}

/// What the properties' window (or the right-click menu) is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Win {
    Item(u64),
    Link(u64),
}

impl Default for State {
    fn default() -> Self {
        Self { tool: Tool::Select, color: crate::config::COLORS[0], width: 3.0, line: LineStyle::default(), sel: Vec::new(), sel_link: None, sub: None, edit: None, edit_fresh: 0, gesture: Gesture::None, focus_prop: 0, find: String::new(), lib: true, win: None, menu: None, menu_auto: None, menu_field: None, auto: (0, Vec::new()), ways: Ways::default(), filled: None, view_save: None, dots: Default::default(), hl: None }
    }
}

/// Board units ⇄ the screen.
#[derive(Clone, Copy)]
struct View {
    origin: Pos2,
    pan: Vec2,
    zoom: f32,
}

impl View {
    fn s(&self, p: Pos2) -> Pos2 {
        self.origin + (p.to_vec2() - self.pan) * self.zoom
    }

    fn w(&self, p: Pos2) -> Pos2 {
        (self.pan + (p - self.origin) / self.zoom).to_pos2()
    }

    fn rect(&self, r: Rect) -> Rect {
        Rect::from_min_max(self.s(r.min), self.s(r.max))
    }
}

/// The tab of board `id`.
pub fn show(app: &mut App, ui: &mut egui::Ui, id: &str) {
    if app.boards.get(id).is_none() {
        ui.add_space(30.0);
        ui.vertical_centered(|ui| ui.label(RichText::new(t("Доска удалена", "The board was deleted")).weak()));
        return;
    }
    app.boards.last = Some(id.to_string());
    let mut open = app.boards.open.remove(id).unwrap();
    toolbar(app, ui, &mut open);
    ui.add_space(4.0);
    if app.board_ui.lib {
        // A rounded ground a shade darker, as the side panel's; no line at
        // its edge, none under the pointer either (egui takes that from the
        // parent's hovered / active strokes, hidden meanwhile).
        let own = ui.style().clone();
        {
            let w = &mut ui.style_mut().visuals.widgets;
            w.hovered.fg_stroke = Stroke::NONE;
            w.active.fg_stroke = Stroke::NONE;
        }
        let inner = own.clone();
        let fill = crate::ui::chrome(ui.visuals());
        egui::Panel::left("board-lib")
            .frame(egui::Frame::NONE.fill(fill).corner_radius(8).inner_margin(egui::Margin { left: 6, right: 4, top: 6, bottom: 6 }).outer_margin(egui::Margin { left: 0, right: 6, top: 0, bottom: 0 }))
            .show_separator_line(false)
            .resizable(true)
            .default_size(240.0)
            .size_range(180.0..=420.0)
            .show(ui, |ui| {
                ui.set_style(inner);
                egui::ScrollArea::vertical().id_salt("board-lib").auto_shrink([false, false]).show(ui, |ui| library(app, ui, &mut open));
            });
        ui.set_style(own);
    }
    canvas(app, ui, &mut open);
    props_window(app, ui, &mut open.board);
    // On the grid: whatever came meanwhile (dropped, typed, set) put on it.
    if open.board.snap && matches!(app.board_ui.gesture, Gesture::None) {
        open.board.snap_all();
    }
    open.board.fit_heights();
    // A step when nothing's held or typed.
    let busy = !matches!(app.board_ui.gesture, Gesture::None) || ui.ctx().memory(|m| m.focused()).is_some_and(|f| ui.ctx().read_response(f).is_some_and(|r| r.changed()) || ui.input(|i| i.pointer.any_down()));
    // Saved: a change at once; the view (panned, zoomed: each frame of
    // it) once it rests a second — a big board takes a while to write.
    if !busy && open.commit() {
        if open.view_only {
            app.board_ui.view_save = Some((open.board.id.clone(), std::time::Instant::now() + std::time::Duration::from_secs(1)));
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(1100));
        } else {
            app.board_ui.view_save = None;
            let _ = board::save(&open.board);
        }
    }
    if let Some((bid, at)) = &app.board_ui.view_save {
        if *bid != open.board.id || std::time::Instant::now() >= *at {
            if *bid == open.board.id {
                let _ = board::save(&open.board);
            } else if let Some(o) = app.boards.open.get(bid) {
                let _ = board::save(&o.board);
            }
            app.board_ui.view_save = None;
        }
    }
    app.boards.open.insert(id.to_string(), open);
}

fn toolbar(app: &mut App, ui: &mut egui::Ui, open: &mut board::Open) {
    ui.horizontal(|ui| {
        let st = &mut app.board_ui;
        ui.spacing_mut().item_spacing.x = 3.0;
        {
            let tip = t("Библиотека: объекты баз, пространства, фигуры, линии и фоны — перетащите на холст", "The library: the databases' objects, workspaces, shapes, lines and backgrounds — drag them onto the canvas");
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
            let v = ui.visuals();
            let fill = if st.lib { v.selection.bg_fill.gamma_multiply(0.6) } else if resp.hovered() { v.widgets.hovered.weak_bg_fill } else { Color32::TRANSPARENT };
            ui.painter().rect_filled(r, crate::ui::RADIUS, fill);
            let c = if st.lib || resp.hovered() { v.strong_text_color() } else { v.text_color() };
            let q = r.shrink(7.0);
            let s = Stroke::new(1.4, c);
            let half = q.width() / 2.0 - 1.5;
            ui.painter().rect_stroke(Rect::from_min_size(q.min, Vec2::splat(half)), 1.5, s, egui::StrokeKind::Middle);
            ui.painter().circle_stroke(Pos2::new(q.right() - half / 2.0, q.top() + half / 2.0), half / 2.0, s);
            ui.painter().add(egui::Shape::closed_line(vec![Pos2::new(q.left() + half / 2.0, q.bottom() - half), Pos2::new(q.left() + half, q.bottom()), Pos2::new(q.left(), q.bottom())], s));
            ui.painter().line_segment([Pos2::new(q.right() - half, q.bottom()), Pos2::new(q.right(), q.bottom() - half)], s);
            if resp.on_hover_text(tip).clicked() {
                st.lib = !st.lib;
            }
        }
        ui.separator();
        for tool in Tool::ALL {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
            let on = st.tool == tool;
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tool.tip()));
            let v = ui.visuals();
            let fill = if on { v.selection.bg_fill.gamma_multiply(0.6) } else if resp.hovered() { v.widgets.hovered.weak_bg_fill } else { Color32::TRANSPARENT };
            ui.painter().rect_filled(r, crate::ui::RADIUS, fill);
            tool_icon(ui.painter(), r.shrink(7.0), tool, if on || resp.hovered() { v.strong_text_color() } else { v.text_color() });
            if resp.on_hover_text(tool.tip()).clicked() {
                st.tool = tool;
                st.edit = None;
            }
        }
        ui.separator();
        // The colour: of what's drawn next, and of what's picked.
        for c in crate::config::COLORS.iter().take(8) {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::click());
            ui.painter().circle_filled(r.center(), if st.color == *c { 8.5 } else { 6.5 }, rgb(*c));
            if st.color == *c {
                ui.painter().circle_stroke(r.center(), 9.5, Stroke::new(1.5, ui.visuals().strong_text_color()));
            }
            if resp.on_hover_text(t("Цвет", "Colour")).clicked() {
                st.color = *c;
                let picked: std::collections::HashSet<u64> = st.sel.iter().copied().collect();
                for it in open.board.items.iter_mut().filter(|i| picked.contains(&i.id)) {
                    it.color = *c;
                }
                if let Some(l) = open.board.links.iter_mut().find(|l| Some(l.id) == st.sel_link) {
                    l.color = *c;
                }
            }
        }
        if st.tool == Tool::Brush {
            ui.separator();
            for w in [2.0, 4.0, 8.0] {
                if ui.selectable_label(st.width == w, format!("{w:.0} px")).clicked() {
                    st.width = w;
                }
            }
        }
        ui.separator();
        let _ = st;
        let add = ui.menu_button(format!("➕ {}", t("Добавить", "Add")), |ui| add_menu(app, ui, open));
        add.response.on_hover_text(t("Скрипт, ноутбук или пространство из вкладок, объект из базы (всё это есть и в библиотеке слева)", "A script, notebook or workspace from the tabs, an object from a database (all of these are in the library on the left too)"));
        ui.separator();
        let undo = ui.add_enabled(!open.undo.is_empty(), egui::Button::new("↶")).on_hover_text(t("Отменить (Ctrl+Z)", "Undo (Ctrl+Z)"));
        let redo = ui.add_enabled(!open.redo.is_empty(), egui::Button::new("↷")).on_hover_text(t("Вернуть (Ctrl+Shift+Z)", "Redo (Ctrl+Shift+Z)"));
        if undo.clicked() {
            open.undo();
            let _ = board::save(&open.board);
        }
        if redo.clicked() {
            open.redo();
            let _ = board::save(&open.board);
        }
        ui.separator();
        let b = &mut open.board;
        if ui.checkbox(&mut b.snap, t("Сетка", "Grid")).on_hover_text(t("Привязка к невидимой сетке в клетку: элементы встают по клеткам, их размеры кратны клетке. С Alt — двигать свободно", "Snap to an invisible grid: items stand on its cells, their sizes are its multiples. With Alt: move freely")).changed() && b.snap {
            b.snap_all();
        }
        let n_on = b.fk_links as u8 + b.name_links as u8;
        ui.menu_button(format!("{} {n_on}/2", t("Связи", "Links")), |ui| {
            ui.set_min_width(320.0);
            ui.checkbox(&mut b.fk_links, t("Внешние ключи", "Foreign keys")).on_hover_text(t("Стрелки внешних ключей между таблицами из баз — как они объявлены в базе", "Foreign keys' arrows between the databases' tables, as declared there"));
            ui.checkbox(&mut b.name_links, t("По именам полей (пунктир)", "By fields' names (dashed)")).on_hover_text(t("Ключ subs_id у одной таблицы — поле subs_id, main_subs_id или subs_subs_id у другой. Ключи с именем id не считаются", "A key subs_id in one table: a field subs_id, main_subs_id or subs_subs_id in another. Keys named id don't count"));
            ui.label(RichText::new(t("Отдельную связь скрывает правый щелчок по ней; угадывание у таблицы выключается в её свойствах", "A right click on a link hides it; guessing is turned off for a table in its properties")).small().weak());
            if !b.hidden_auto.is_empty() && ui.button(format!("{} ({})", t("Вернуть скрытые связи", "Bring back the hidden links"), b.hidden_auto.len())).clicked() {
                b.hidden_auto.clear();
            }
        })
        .response
        .on_hover_text(t("Связи, которые таблицы получают сами: внешние ключи и угаданные по именам полей", "Links tables get by themselves: foreign keys and guessed by fields' names"));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("⤢").on_hover_text(t("Показать всё", "Show everything")).clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("board-fit"), true));
            }
            if ui.button("+").on_hover_text(t("Крупнее (Ctrl+колесо)", "Zoom in (Ctrl+wheel)")).clicked() {
                open.board.zoom = (open.board.zoom * 1.25).min(4.0);
            }
            ui.label(format!("{:.0}%", open.board.zoom * 100.0));
            if ui.button("−").on_hover_text(t("Мельче", "Zoom out")).clicked() {
                open.board.zoom = (open.board.zoom / 1.25).max(MIN_ZOOM);
            }
        });
    });
}

fn tool_icon(p: &egui::Painter, r: Rect, tool: Tool, c: Color32) {
    let s = Stroke::new(1.5, c);
    match tool {
        Tool::Select => {
            let pts = vec![r.left_top(), Pos2::new(r.left(), r.bottom() - 2.0), Pos2::new(r.left() + 4.0, r.bottom() - 5.0), Pos2::new(r.left() + 8.0, r.bottom()), Pos2::new(r.left() + 10.0, r.bottom() - 1.5), Pos2::new(r.left() + 6.0, r.bottom() - 6.5), Pos2::new(r.right() - 2.0, r.bottom() - 7.0)];
            p.add(egui::Shape::closed_line(pts, s));
        }
        Tool::Rect => shape_icon(p, r.shrink2(Vec2::new(0.0, 2.0)), Shape::Rect, c),
        Tool::Ellipse => shape_icon(p, r.shrink2(Vec2::new(0.0, 1.5)), Shape::Ellipse, c),
        Tool::Diamond => shape_icon(p, r, Shape::Diamond, c),
        Tool::Text => {
            p.text(r.center(), Align2::CENTER_CENTER, "T", FontId::proportional(16.0), c);
        }
        Tool::Brush => {
            let pts: Vec<Pos2> = (0..=12)
                .map(|k| {
                    let f = k as f32 / 12.0;
                    Pos2::new(r.left() + r.width() * f, r.center().y + (f * 6.5).sin() * r.height() * 0.3)
                })
                .collect();
            p.add(egui::Shape::line(pts, Stroke::new(2.0, c)));
        }
        Tool::Entity => entity_icon(p, r, c),
        Tool::Arrow => {
            styled_line(p, &[r.left_bottom(), r.right_top()], Stroke::new(1.5, c), &LineStyle::default(), 1.0);
        }
    }
}

fn entity_icon(p: &egui::Painter, r: Rect, c: Color32) {
    p.rect_stroke(r, 2.0, Stroke::new(1.5, c), egui::StrokeKind::Middle);
    p.rect_filled(Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + 4.0)), 2.0, c);
    p.hline(r.x_range(), r.top() + 8.5, Stroke::new(1.0, c));
}

/// A shape's outline in a small rect (for icons and tiles).
fn shape_icon(p: &egui::Painter, r: Rect, s: Shape, c: Color32) {
    draw_shape(p, r, s, Color32::TRANSPARENT, Stroke::new(1.5, c), 1.0);
}

/// A shape: filled and outlined.
fn draw_shape(p: &egui::Painter, r: Rect, shape: Shape, bg: Color32, line: Stroke, z: f32) {
    match shape {
        Shape::Rect => {
            p.rect_filled(r, 6.0 * z, bg);
            p.rect_stroke(r, 6.0 * z, line, egui::StrokeKind::Middle);
        }
        Shape::Ellipse => {
            p.add(egui::Shape::ellipse_filled(r.center(), r.size() / 2.0, bg));
            p.add(egui::Shape::ellipse_stroke(r.center(), r.size() / 2.0, line));
        }
        Shape::Diamond => {
            p.add(egui::Shape::convex_polygon(vec![r.center_top(), r.right_center(), r.center_bottom(), r.left_center()], bg, line));
        }
        Shape::Pill => {
            let round = (r.height() / 2.0).min(255.0);
            p.rect_filled(r, round, bg);
            p.rect_stroke(r, round, line, egui::StrokeKind::Middle);
        }
        Shape::Parallelogram => {
            let k = (r.height() * 0.35).min(r.width() * 0.25);
            p.add(egui::Shape::convex_polygon(vec![Pos2::new(r.left() + k, r.top()), r.right_top(), Pos2::new(r.right() - k, r.bottom()), r.left_bottom()], bg, line));
        }
        Shape::Hexagon => {
            let k = (r.height() * 0.4).min(r.width() * 0.22);
            p.add(egui::Shape::convex_polygon(
                vec![Pos2::new(r.left() + k, r.top()), Pos2::new(r.right() - k, r.top()), r.right_center(), Pos2::new(r.right() - k, r.bottom()), Pos2::new(r.left() + k, r.bottom()), r.left_center()],
                bg,
                line,
            ));
        }
        Shape::Cylinder => {
            let ry = (r.height() * 0.14).min(16.0 * z).max(2.0);
            let rx = r.width() / 2.0;
            let top_c = Pos2::new(r.center().x, r.top() + ry);
            let bot_c = Pos2::new(r.center().x, r.bottom() - ry);
            p.rect_filled(Rect::from_min_max(Pos2::new(r.left(), top_c.y), Pos2::new(r.right(), bot_c.y)), 0.0, bg);
            p.add(egui::Shape::ellipse_filled(bot_c, Vec2::new(rx, ry), bg));
            p.add(egui::Shape::ellipse_filled(top_c, Vec2::new(rx, ry), bg));
            p.add(egui::Shape::ellipse_stroke(top_c, Vec2::new(rx, ry), line));
            p.line_segment([Pos2::new(r.left(), top_c.y), Pos2::new(r.left(), bot_c.y)], line);
            p.line_segment([Pos2::new(r.right(), top_c.y), Pos2::new(r.right(), bot_c.y)], line);
            let arc: Vec<Pos2> = (0..=16).map(|k| {
                let a = std::f32::consts::PI * k as f32 / 16.0;
                Pos2::new(bot_c.x + rx * a.cos(), bot_c.y + ry * a.sin())
            }).collect();
            p.add(egui::Shape::line(arc, line));
        }
        Shape::Note => {
            let fold = (r.width().min(r.height()) * 0.18).min(18.0 * z);
            let pts = vec![r.left_top(), r.right_top(), Pos2::new(r.right(), r.bottom() - fold), Pos2::new(r.right() - fold, r.bottom()), r.left_bottom()];
            let solid = if bg == Color32::TRANSPARENT { bg } else { line.color.gamma_multiply(0.42) };
            p.add(egui::Shape::convex_polygon(pts, solid, line));
            p.add(egui::Shape::convex_polygon(vec![Pos2::new(r.right(), r.bottom() - fold), Pos2::new(r.right() - fold, r.bottom() - fold), Pos2::new(r.right() - fold, r.bottom())], line.color.gamma_multiply(0.7), Stroke::NONE));
        }
    }
}

/// An arrowhead at `b`, pointing away from `a`.
fn head(p: &egui::Painter, a: Pos2, b: Pos2, c: Color32, size: f32) {
    let d = (b - a).normalized();
    if d.length_sq() > 0.0 {
        let n = Vec2::new(-d.y, d.x);
        p.add(egui::Shape::convex_polygon(vec![b, b - d * size * 1.6 + n * size * 0.8, b - d * size * 1.6 - n * size * 0.8], c, Stroke::NONE));
    }
}

fn arrow(p: &egui::Painter, a: Pos2, b: Pos2, s: Stroke, size: f32) {
    p.line_segment([a, b], s);
    head(p, a, b, s.color, size);
}

/// A way drawn as the style says: solid, dashed or dotted, its heads.
fn styled_line(p: &egui::Painter, pts: &[Pos2], s: Stroke, style: &LineStyle, z: f32) {
    if pts.len() < 2 {
        return;
    }
    // (Far out: dashes and dots too fine to tell — and thousands of them
    // slow — a fainter solid line.)
    let dash = if z < 0.35 { Dash::Solid } else { style.dash };
    let s = if z < 0.35 && style.dash != Dash::Solid { Stroke::new(s.width, s.color.gamma_multiply(0.6)) } else { s };
    // (A whole schema of thousands in view: the lines faint, the tables seen.)
    let s = if z < 0.1 { Stroke::new(s.width.min(1.0), s.color.gamma_multiply(0.35)) } else { s };
    match dash {
        Dash::Solid => {
            p.add(egui::Shape::line(pts.to_vec(), s));
        }
        // (Only what's on the screen cut into dashes: a long way across a
        // big board would make thousands.)
        Dash::Dashed => {
            for run in visible_runs(pts, p.clip_rect().expand(8.0)) {
                p.extend(egui::Shape::dashed_line(&run, s, (8.0 * z).max(3.0), (5.0 * z).max(2.0)));
            }
        }
        Dash::Dotted => {
            for run in visible_runs(pts, p.clip_rect().expand(8.0)) {
                p.extend(egui::Shape::dotted_line(&run, s.color, (s.width * 2.6).max(3.0), (s.width * 0.75).max(0.8)));
            }
        }
    }
    if z < 0.2 {
        return;
    }
    let size = (3.0 + s.width * 1.6).clamp(3.0, 12.0);
    let n = pts.len();
    if style.end {
        head(p, pts[n - 2], pts[n - 1], s.color, size);
    }
    if style.start {
        head(p, pts[1], pts[0], s.color, size);
    }
}

/// The parts of a line inside `r` (each a run of points, its ends cut at
/// the edge).
fn visible_runs(pts: &[Pos2], r: Rect) -> Vec<Vec<Pos2>> {
    let mut out: Vec<Vec<Pos2>> = Vec::new();
    let mut run: Vec<Pos2> = Vec::new();
    for w in pts.windows(2) {
        match clip_segment(w[0], w[1], r) {
            Some((a, b)) => {
                if run.last() != Some(&a) {
                    if run.len() > 1 {
                        out.push(std::mem::take(&mut run));
                    }
                    run.clear();
                    run.push(a);
                }
                run.push(b);
            }
            None => {
                if run.len() > 1 {
                    out.push(std::mem::take(&mut run));
                }
                run.clear();
            }
        }
    }
    if run.len() > 1 {
        out.push(run);
    }
    out
}

/// A segment cut to the rect (Liang–Barsky); None: wholly outside.
fn clip_segment(a: Pos2, b: Pos2, r: Rect) -> Option<(Pos2, Pos2)> {
    let d = b - a;
    let (mut t0, mut t1) = (0.0f32, 1.0f32);
    for (p, q) in [(-d.x, a.x - r.min.x), (d.x, r.max.x - a.x), (-d.y, a.y - r.min.y), (d.y, r.max.y - a.y)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((if t0 > 0.0 { a + d * t0 } else { a }, if t1 < 1.0 { a + d * t1 } else { b }))
}

/// "Add": a script, a notebook or a workspace from the tabs, an object of
/// a database from what the tree has seen.
fn add_menu(app: &mut App, ui: &mut egui::Ui, open: &mut board::Open) {
    ui.set_min_width(300.0);
    ui.label(RichText::new(t("Скрипт, ноутбук или пространство", "A script, notebook or workspace")).strong());
    let mut picked = None;
    egui::ScrollArea::vertical().id_salt("board-add-tabs").max_height(220.0).show(ui, |ui| {
        for ws in &app.session.workspaces {
            let tabs: Vec<&crate::config::Tab> = ws.tabs.iter().filter(|tb| placeable(tb)).collect();
            if tabs.is_empty() {
                continue;
            }
            if ui.button(RichText::new(format!("▦ {}", ws.name)).color(rgb(ws.color))).on_hover_text(t("Всё пространство: рамка с его вкладками", "The whole workspace: a frame with its tabs")).clicked() {
                picked = Some(board::Lib::Workspace(ws.id.clone()));
            }
            ui.indent(("add-ws", &ws.id), |ui| {
                for tb in tabs {
                    let mark = if tb.is_notebook() { "📓" } else { "📜" };
                    if ui.button(format!("{mark} {}", tb.title)).clicked() {
                        picked = Some(board::Lib::Tab(tb.id.clone()));
                    }
                }
            });
        }
    });
    if let Some(lib) = picked {
        let at = center_of_view(app, ui.ctx(), &open.board);
        add_lib(app, &mut open.board, &lib, at, false);
        ui.close();
    }
    ui.separator();
    ui.label(RichText::new(t("Схема или база целиком", "A whole schema or database")).strong());
    let mut whole: Option<(String, Option<String>)> = None;
    egui::ScrollArea::vertical().id_salt("board-add-schemas").max_height(160.0).show(ui, |ui| {
        let mut any = false;
        for spec in app.conns.list.clone() {
            let rels = app.hints_of(Some(&spec.id)).rels;
            if rels.is_empty() {
                continue;
            }
            any = true;
            let mut schemas: Vec<String> = rels.iter().map(|r| r.schema.clone()).collect();
            schemas.dedup();
            schemas.sort();
            schemas.dedup();
            ui.horizontal_wrapped(|ui| {
                if ui.button(format!("🗄 {}", spec.title())).on_hover_text(t("Все схемы подключения: каждая в своей зоне", "All the connection's schemas: each in a zone of its own")).clicked() {
                    whole = Some((spec.id.clone(), None));
                }
                if schemas.len() > 1 || spec.kind != crate::db::Kind::Sqlite {
                    for sch in &schemas {
                        if ui.small_button(sch).clicked() {
                            whole = Some((spec.id.clone(), Some(sch.clone())));
                        }
                    }
                }
            });
        }
        if !any {
            ui.label(RichText::new(t("Подключитесь к базе — её схемы появятся здесь", "Connect to a database: its schemas show here")).weak().small());
        }
    });
    if let Some((conn, sch)) = whole {
        let at = center_of_view(app, ui.ctx(), &open.board);
        add_schema(app, &mut open.board, &conn, sch.as_deref(), at);
        ui.close();
    }
    ui.separator();
    ui.label(RichText::new(t("Объект базы", "A database object")).strong());
    ui.add(egui::TextEdit::singleline(&mut app.board_ui.find).hint_text(t("🔎 таблица, вью, функция…", "🔎 a table, view, function…")).desired_width(280.0));
    let q = app.board_ui.find.trim().to_lowercase();
    let mut hits: Vec<board::Drop> = Vec::new();
    for ((conn, path), node) in &app.tree {
        let crate::app::Node::Ready(items) = node else { continue };
        for o in items {
            if !matches!(o.kind, ObjKind::Table | ObjKind::View | ObjKind::MatView | ObjKind::Function | ObjKind::Procedure | ObjKind::Package | ObjKind::Dictionary) {
                continue;
            }
            if !q.is_empty() && !o.name.to_lowercase().contains(&q) {
                continue;
            }
            let mut p = path.clone();
            p.push(o.name.clone());
            hits.push(board::Drop { conn: conn.clone(), path: p, obj: o.kind, name: o.name.clone() });
        }
    }
    hits.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
    egui::ScrollArea::vertical().id_salt("board-add-objs").max_height(260.0).show(ui, |ui| {
        if hits.is_empty() {
            ui.label(RichText::new(t("Раскройте подключение в дереве — его объекты появятся здесь", "Open a connection in the tree: its objects show here")).weak().small());
        }
        for h in hits.iter().take(60) {
            let conn = app.spec(&h.conn).map(|s| s.title()).unwrap_or_default();
            let schema = if h.path.len() > 2 { format!("{}.", h.path[0]) } else { String::new() };
            if ui.button(format!("{} {schema}{}   · {conn}", h.obj.icon(), h.name)).clicked() {
                let at = center_of_view(app, ui.ctx(), &open.board);
                add_object(app, &mut open.board, h, at, false);
                ui.close();
            }
        }
    });
}

/// Tabs that can go on a board (not boards nor objects' designers, not empty).
fn placeable(tb: &crate::config::Tab) -> bool {
    tb.board.is_none() && tb.object.is_none() && (tb.is_notebook() || !tb.text.trim().is_empty())
}

/// The library: tiles and rows to drag onto the canvas (a click puts
/// them in the view's middle).
fn library(app: &mut App, ui: &mut egui::Ui, open: &mut board::Open) {
    let mut put: Option<board::Lib> = None;
    let strong = ui.visuals().strong_text_color();
    let accent = ui.visuals().selection.stroke.color;
    let c = rgb(app.board_ui.color);
    egui::CollapsingHeader::new(RichText::new(t("Базы данных", "Databases")).strong()).id_salt("lib-db").default_open(true).show(ui, |ui| {
        ui.label(RichText::new(t("Таблицы, вью, функции и процедуры перетаскиваются на холст", "Tables, views, functions and procedures drag onto the canvas")).small().weak());
        crate::side::tree_rows(app, ui);
    });
    egui::CollapsingHeader::new(RichText::new(t("Рабочие пространства", "Workspaces")).strong()).id_salt("lib-ws").default_open(true).show(ui, |ui| {
        ui.label(RichText::new(t("Перетащите пространство целиком, вкладку или ячейку ноутбука", "Drag a whole workspace, a tab or a notebook's cell")).small().weak());
        let wss: Vec<(String, String, Rgb, Vec<(String, String, bool, Vec<String>)>)> = app
            .session
            .workspaces
            .iter()
            .map(|ws| {
                let tabs = ws
                    .tabs
                    .iter()
                    .filter(|tb| placeable(tb))
                    .map(|tb| {
                        let cells = if tb.is_notebook() { tb.notebook.as_ref().map(|n| n.cells.iter().map(|c| c.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(40).collect()).collect()).unwrap_or_default() } else { Vec::new() };
                        (tb.id.clone(), tb.title.clone(), tb.is_notebook(), cells)
                    })
                    .collect();
                (ws.id.clone(), ws.name.clone(), ws.color, tabs)
            })
            .collect();
        for (wid, name, color, tabs) in wss {
            let key = egui::Id::new(("lib-ws-open", &wid));
            let mut opened = ui.ctx().data(|d| d.get_temp::<bool>(key)).unwrap_or(false);
            let row = ui.horizontal(|ui| {
                if crate::ui::chevron(ui, opened).clicked() {
                    opened = !opened;
                }
                ui.colored_label(rgb(color), "▌");
                drag_row(ui, board::Lib::Workspace(wid.clone()), &name, true)
            });
            if row.inner {
                put = Some(board::Lib::Workspace(wid.clone()));
            }
            ui.ctx().data_mut(|d| d.insert_temp(key, opened));
            if !opened {
                continue;
            }
            ui.indent(("lib-ws", &wid), |ui| {
                if tabs.is_empty() {
                    ui.label(RichText::new(t("пусто", "empty")).small().weak());
                }
                for (tid, title, nb, cells) in tabs {
                    let mark = if nb { "📓" } else { "📜" };
                    if drag_row(ui, board::Lib::Tab(tid.clone()), &format!("{mark} {title}"), false) {
                        put = Some(board::Lib::Tab(tid.clone()));
                    }
                    if nb {
                        ui.indent(("lib-cells", &tid), |ui| {
                            for (k, first) in cells.iter().enumerate() {
                                let label = format!("{} {}", k + 1, if first.is_empty() { "…" } else { first });
                                if drag_row(ui, board::Lib::Cell(tid.clone(), k), &label, false) {
                                    put = Some(board::Lib::Cell(tid.clone(), k));
                                }
                            }
                        });
                    }
                }
            });
        }
    });
    egui::CollapsingHeader::new(RichText::new(t("Фигуры", "Shapes")).strong()).id_salt("lib-shapes").default_open(true).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for s in Shape::ALL {
                if tile(ui, board::Lib::Shape(s), shape_name(s), |p, r| draw_shape(p, r.shrink2(Vec2::new(4.0, 7.0)), s, c.gamma_multiply(0.16), Stroke::new(1.5, c), 0.6)) {
                    put = Some(board::Lib::Shape(s));
                }
            }
            if tile(ui, board::Lib::Text, t("Текст", "Text"), |p, r| {
                p.text(r.center(), Align2::CENTER_CENTER, "Aa", FontId::proportional(17.0), strong);
            }) {
                put = Some(board::Lib::Text);
            }
            if tile(ui, board::Lib::Entity, t("Таблица-сущность", "Table entity"), |p, r| entity_icon(p, r.shrink2(Vec2::new(9.0, 8.0)), c)) {
                put = Some(board::Lib::Entity);
            }
        });
    });
    egui::CollapsingHeader::new(RichText::new(t("Линии", "Lines")).strong()).id_salt("lib-lines").default_open(true).show(ui, |ui| {
        ui.label(RichText::new(t("Щелчок — так рисует инструмент «Связь»; перетащите — отдельная линия", "A click: how the Link tool draws; drag one: a line on its own")).small().weak());
        ui.horizontal_wrapped(|ui| {
            for (style, name) in line_presets() {
                let on = app.board_ui.line == style;
                let clicked = tile(ui, board::Lib::Line(style), name, |p, r| {
                    if on {
                        p.rect_stroke(r.shrink(1.0), 5.0, Stroke::new(1.5, accent), egui::StrokeKind::Inside);
                    }
                    styled_line(p, &[Pos2::new(r.left() + 7.0, r.bottom() - 9.0), Pos2::new(r.right() - 7.0, r.top() + 9.0)], Stroke::new(style.width, strong), &style, 0.7);
                });
                if clicked {
                    app.board_ui.line = style;
                    app.board_ui.tool = Tool::Arrow;
                }
            }
        });
    });
    egui::CollapsingHeader::new(RichText::new(t("Фоны", "Backgrounds")).strong()).id_salt("lib-backs").default_open(true).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for pat in [Pattern::Plain, Pattern::Dots, Pattern::Grid, Pattern::Stripes] {
                if tile(ui, board::Lib::Zone(pat), pattern_name(pat), |p, r| {
                    let r = r.shrink(5.0);
                    p.rect_filled(r, 4.0, c.gamma_multiply(0.12));
                    pattern(&p.with_clip_rect(r), r, pat, c.gamma_multiply(0.5), 0.5);
                    p.rect_stroke(r, 4.0, Stroke::new(1.0, c.gamma_multiply(0.7)), egui::StrokeKind::Middle);
                }) {
                    put = Some(board::Lib::Zone(pat));
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t("Фон доски:", "The board:")).small());
            for (b, name) in [(Backdrop::Dots, t("точки", "dots")), (Backdrop::Grid, t("клетка", "grid")), (Backdrop::Lines, t("линейка", "lines")), (Backdrop::Plain, t("чистый", "plain"))] {
                if ui.selectable_label(open.board.backdrop == b, name).clicked() {
                    open.board.backdrop = b;
                }
            }
        });
    });
    if let Some(lib) = put {
        let at = center_of_view(app, ui.ctx(), &open.board);
        add_lib(app, &mut open.board, &lib, at, false);
    }
}

/// A library tile: drawn by `paint`, dragged as `lib`; true: clicked.
fn tile(ui: &mut egui::Ui, lib: board::Lib, name: &str, paint: impl FnOnce(&egui::Painter, Rect)) -> bool {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(46.0, 40.0), Sense::click_and_drag());
    let v = ui.visuals();
    let fill = if resp.hovered() || resp.dragged() { v.widgets.hovered.weak_bg_fill } else { v.faint_bg_color };
    ui.painter().rect_filled(r, 6.0, fill);
    paint(ui.painter(), r);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, name));
    resp.dnd_set_drag_payload(lib);
    if resp.dragged() {
        crate::side::drag_ghost(ui.ctx(), name);
    }
    let resp = resp.on_hover_text(format!("{name}\n{}", t("перетащите на холст или щёлкните", "drag onto the canvas or click")));
    resp.clicked()
}

/// A library row (a workspace, a tab, a cell): dragged as `lib`; true:
/// clicked.
fn drag_row(ui: &mut egui::Ui, lib: board::Lib, label: &str, strong: bool) -> bool {
    let text = if strong { RichText::new(label).strong() } else { RichText::new(label) };
    let r = ui.add(egui::Label::new(text).sense(Sense::click_and_drag()).selectable(false).truncate());
    r.dnd_set_drag_payload(lib);
    if r.dragged() {
        crate::side::drag_ghost(ui.ctx(), label);
    }
    r.on_hover_text(t("Перетащите на холст или щёлкните", "Drag onto the canvas or click")).clicked()
}

/// Something put on the last board shown (from the tree's or a tab's menu).
pub fn put_on_last(app: &mut App, what: impl FnOnce(&mut App, &mut Board, Pos2)) {
    let Some(id) = app.boards.last.clone().filter(|id| app.boards.list.iter().any(|(i, _)| i == id)) else { return };
    let Some(mut open) = app.boards.get(&id).map(std::mem::take) else { return };
    let at = center_of_view(app, &app.ctx.clone(), &open.board);
    what(app, &mut open.board, at);
    open.board.fit_heights();
    if open.commit() {
        let _ = board::save(&open.board);
    }
    let name = open.board.name.clone();
    app.boards.open.insert(id, open);
    app.toast(format!("{} «{name}»", t("Добавлено на доску", "Put on the board")));
}

/// A schema (None: the whole database) put on the last board shown, or
/// on a new one named after it; that board opened.
pub fn schema_to_board(app: &mut App, conn: &str, schema: Option<String>) {
    let last = app.boards.last.clone().filter(|id| app.boards.list.iter().any(|(i, _)| i == id));
    let id = match last {
        Some(id) => id,
        None => {
            let id = app.new_board();
            let name = schema.clone().or_else(|| app.spec(conn).map(|s| s.title())).unwrap_or_default();
            app.rename_board(&id, &name);
            id
        }
    };
    app.open_board(&id);
    app.boards.last = Some(id.clone());
    let Some(mut open) = app.boards.get(&id).map(std::mem::take) else { return };
    let at = center_of_view(app, &app.ctx.clone(), &open.board);
    add_schema(app, &mut open.board, conn, schema.as_deref(), at);
    open.board.fit_heights();
    if open.commit() {
        let _ = board::save(&open.board);
    }
    app.boards.open.insert(id, open);
}

/// The board point at the canvas' middle (last frame's canvas).
fn center_of_view(_app: &App, ctx: &egui::Context, b: &Board) -> Pos2 {
    let r: Rect = ctx.data(|d| d.get_temp(egui::Id::new("board-canvas"))).unwrap_or(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0)));
    Pos2::new(b.pan[0] + r.width() / 2.0 / b.zoom, b.pan[1] + r.height() / 2.0 / b.zoom)
}

/// A tab's cells as they are now: (markdown, text); a script: its text.
pub fn cells_of(tab: &crate::config::Tab) -> Vec<(bool, String)> {
    match &tab.notebook {
        Some(nb) if nb.on => nb.cells.iter().map(|c| (c.kind == crate::config::CellKind::Markdown, c.text.clone())).collect(),
        _ => vec![(false, tab.text.clone())],
    }
}

fn find_tab<'a>(app: &'a App, id: &str) -> Option<(usize, usize, &'a crate::config::Tab)> {
    app.session.workspaces.iter().enumerate().find_map(|(wi, ws)| ws.tabs.iter().position(|tb| tb.id == id).map(|ti| (wi, ti, &ws.tabs[ti])))
}

/// A tab (or one cell of its notebook) taken as it is now: its statements
/// and what they are (the hints' tables known for their columns).
pub fn snap_of(app: &App, tab: &str, cell: Option<usize>) -> Option<Snap> {
    let (wi, _, tb) = find_tab(app, tab)?;
    let conn = app.tab_conn(&app.session.workspaces[wi], tb);
    let d = app.dialect_of(conn.as_deref());
    let rels = app.hints_of(conn.as_deref()).rels;
    let mut cells = cells_of(tb);
    let title = match cell {
        Some(k) => {
            let c = cells.get(k)?.clone();
            cells = vec![c];
            format!("{} · {}", tb.title, k + 1)
        }
        None => tb.title.clone(),
    };
    let mut parts = board::parts_of(&cells, d, &rels);
    if let Some(k) = cell {
        for p in &mut parts {
            p.cell = k;
        }
    }
    Some(Snap { tab: tab.to_string(), title, cell, parts })
}

/// Taken anew, the blocks folded before kept folded.
fn refreshed(app: &App, old: &Snap) -> Option<Snap> {
    let mut s = snap_of(app, &old.tab, old.cell)?;
    for p in &mut s.parts {
        p.compact = old.parts.iter().any(|o| o.compact && o.sql == p.sql);
    }
    Some(s)
}

/// Puts an item of this kind at `at` (its middle; `exact`: right there,
/// else where it covers nothing), picked; its id.
fn place(app: &mut App, b: &mut Board, kind: Kind, w: f32, color: Rgb, at: Pos2, exact: bool) -> u64 {
    let mut probe = Item { id: 0, rect: [0.0, 0.0, w, 100.0], color, kind, fold: Fold::default() };
    let w = if matches!(probe.kind, Kind::Notebook { .. } | Kind::Workspace { .. }) { probe.natural_w() } else { w };
    probe.rect[2] = w;
    let size = Vec2::new(w, probe.natural_h().unwrap_or(100.0));
    let at = if exact { at } else { b.free_spot(at, size) };
    let id = b.add(Rect::from_center_size(at, size), color, probe.kind);
    app.board_ui.sel = vec![id];
    app.board_ui.sel_link = None;
    app.board_ui.sub = None;
    id
}

pub fn add_notebook(app: &mut App, b: &mut Board, tab: &str, at: Pos2) -> Option<u64> {
    add_snap(app, b, tab, None, at, false)
}

fn add_snap(app: &mut App, b: &mut Board, tab: &str, cell: Option<usize>, at: Pos2, exact: bool) -> Option<u64> {
    let snap = snap_of(app, tab, cell)?;
    let color = app.board_ui.color;
    Some(place(app, b, Kind::Notebook { snap, note: String::new() }, 340.0, color, at, exact))
}

/// A workspace put on the board at `at`.
#[cfg(test)]
pub fn put_ws(app: &mut App, b: &mut Board, ws: &str, at: Pos2) -> Option<u64> {
    add_workspace(app, b, ws, at, true)
}

fn add_workspace(app: &mut App, b: &mut Board, ws: &str, at: Pos2, exact: bool) -> Option<u64> {
    let w = app.session.workspaces.iter().find(|w| w.id == ws)?;
    let (name, color) = (w.name.clone(), w.color);
    let ids: Vec<String> = w.tabs.iter().filter(|tb| placeable(tb)).map(|tb| tb.id.clone()).collect();
    let tabs: Vec<Snap> = ids.iter().filter_map(|id| snap_of(app, id, None)).collect();
    Some(place(app, b, Kind::Workspace { ws: ws.to_string(), name, tabs, note: String::new() }, 600.0, color, at, exact))
}

/// Something from the library put on the board.
fn add_lib(app: &mut App, b: &mut Board, lib: &board::Lib, at: Pos2, exact: bool) {
    let color = app.board_ui.color;
    match lib {
        board::Lib::Workspace(ws) => {
            add_workspace(app, b, ws, at, exact);
            return;
        }
        board::Lib::Tab(tab) => {
            add_snap(app, b, tab, None, at, exact);
            return;
        }
        board::Lib::Cell(tab, k) => {
            add_snap(app, b, tab, Some(*k), at, exact);
            return;
        }
        _ => {}
    }
    let st = &mut app.board_ui;
    let id = match lib {
        board::Lib::Shape(s) => {
            let size = match s {
                Shape::Diamond => Vec2::new(160.0, 110.0),
                Shape::Note => Vec2::new(170.0, 150.0),
                Shape::Cylinder => Vec2::new(130.0, 120.0),
                _ => Vec2::new(180.0, 90.0),
            };
            let id = b.add(Rect::from_center_size(at, size), color, Kind::Frame { shape: *s, text: String::new(), fill: true });
            st.edit = Some(id);
            st.edit_fresh = 3;
            Some(id)
        }
        board::Lib::Text => {
            let id = b.add(Rect::from_min_size(at, Vec2::new(60.0, 20.0)), color, Kind::Text { text: String::new(), size: 18.0 });
            st.edit = Some(id);
            st.edit_fresh = 3;
            Some(id)
        }
        board::Lib::Entity => {
            let n = b.items.iter().filter(|i| matches!(i.kind, Kind::Entity { .. })).count() + 1;
            let id = b.add(Rect::from_center_size(at, Vec2::new(200.0, 80.0)), color, Kind::Entity { name: format!("{}{n}", t("таблица_", "table_")), fields: vec![Field { name: "id".into(), ty: "bigint".into(), key: true, note: String::new() }], note: String::new() });
            st.focus_prop = 3;
            st.win = Some(Win::Item(id));
            Some(id)
        }
        board::Lib::Line(style) => {
            let (a, z) = (at - Vec2::new(80.0, 0.0), at + Vec2::new(80.0, 0.0));
            Some(b.add(Rect::from_two_pos(a, z), color, Kind::Line { a: [a.x, a.y], b: [z.x, z.y], style: *style, label: String::new() }))
        }
        board::Lib::Zone(p) => Some(b.add(Rect::from_center_size(at, Vec2::new(480.0, 320.0)), color, Kind::Zone { title: t("Зона", "Zone").to_string(), pattern: *p })),
        board::Lib::Workspace(_) | board::Lib::Tab(_) | board::Lib::Cell(..) => None,
    };
    if let Some(id) = id {
        st.sel = vec![id];
        st.sel_link = None;
        st.sub = None;
        st.tool = Tool::Select;
    }
}

/// An object's columns (a table's, a view's) or parameters (a routine's)
/// as the tree or the hints last saw them.
fn columns_of(app: &App, d: &board::Drop) -> Vec<(String, String)> {
    // (PostgreSQL and Oracle keep them in a "columns" folder; ClickHouse
    // and SQLite right under the table. An empty list: not an answer.)
    let mut folder = d.path.clone();
    folder.push("columns".into());
    for p in [folder, d.path.clone()] {
        if let Some(crate::app::Node::Ready(v)) = app.tree.get(&(d.conn.clone(), p)) {
            if !v.is_empty() && v.iter().all(|o| o.kind == ObjKind::Column) {
                return v.iter().map(|o| (o.name.clone(), o.note.clone())).collect();
            }
        }
    }
    let schema = if d.path.len() > 2 { d.path[0].clone() } else { String::new() };
    let bare = d.name.split('(').next().unwrap_or(&d.name).to_string();
    let l = app.hints_of(Some(&d.conn));
    if let Some(r) = l.rels.iter().find(|r| r.name.eq_ignore_ascii_case(&bare) && (schema.is_empty() || r.schema.eq_ignore_ascii_case(&schema))) {
        return r.cols.clone();
    }
    if let Some(r) = l.routines.iter().find(|r| r.name.eq_ignore_ascii_case(&bare) && (schema.is_empty() || r.schema.eq_ignore_ascii_case(&schema))) {
        return r.args.iter().map(|a| (a.name.clone(), a.ty.clone())).collect();
    }
    Vec::new()
}

/// Where the tree keeps a table's columns.
fn columns_path(app: &App, conn: &str, path: &[String]) -> Vec<String> {
    let mut p = path.to_vec();
    if app.spec(conn).is_some_and(|s| matches!(s.kind, crate::db::Kind::Postgres | crate::db::Kind::Oracle | crate::db::Kind::MySql)) {
        p.push("columns".into());
    }
    p
}

pub fn add_object(app: &mut App, b: &mut Board, d: &board::Drop, at: Pos2, exact: bool) -> u64 {
    // (Its columns: asked for when not seen yet.)
    let p = columns_path(app, &d.conn, &d.path);
    if matches!(d.obj, ObjKind::Table | ObjKind::View | ObjKind::MatView) && !app.tree.contains_key(&(d.conn.clone(), p.clone())) && app.live.contains_key(&d.conn) {
        app.request_children(&d.conn, p);
    }
    let cols = columns_of(app, d);
    let (keys, keys_seen) = keys_of(app, &d.conn, &d.path, &d.name);
    let color = app.board_ui.color;
    place(app, b, Kind::Object { conn: d.conn.clone(), path: d.path.clone(), obj: d.obj, name: d.name.clone(), cols, note: String::new(), keys, keys_seen }, 240.0, color, at, exact)
}

/// Most tables put on at once.
const SCHEMA_MAX: usize = 10_000;
/// Tables wider than this: only their keys, links and first fields shown
/// (the rest folded into the tail).
const WIDE_TABLE: usize = 15;

/// Boxes laid left to right in rows `width` wide, `gap` apart: their
/// places (from 0, 0) and the size they take.
fn lay_out(sizes: &[Vec2], width: f32, gap: f32) -> (Vec<Pos2>, Vec2) {
    let mut out = Vec::with_capacity(sizes.len());
    let (mut x, mut y, mut row_h, mut used) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    for s in sizes {
        if x > 0.0 && x + s.x > width {
            x = 0.0;
            y += row_h + gap;
            row_h = 0.0;
        }
        out.push(Pos2::new(x, y));
        used = used.max(x + s.x);
        x += s.x + gap;
        row_h = row_h.max(s.y);
    }
    (out, Vec2::new(used, y + row_h))
}

/// A width that lays these out about as wide as 1.5 times tall.
fn wide_enough(sizes: &[Vec2], gap: f32) -> f32 {
    let area: f32 = sizes.iter().map(|s| (s.x + gap) * (s.y + gap)).sum();
    let widest = sizes.iter().map(|s| s.x).fold(0.0, f32::max);
    (area * 1.5).sqrt().max(widest)
}

/// A schema of a connection (None: all of them) put on the board whole:
/// its tables and views as the hints know them, each schema in a zone of
/// its own, tables linked to each other near each other.
pub fn add_schema(app: &mut App, b: &mut Board, conn: &str, schema: Option<&str>, at: Pos2) {
    add_rels(app, b, conn, schema, None, at);
}

/// Some of a connection's tables (by name, or schema.name), laid out as a
/// schema's are.
pub fn add_tables(app: &mut App, b: &mut Board, conn: &str, names: &[String], at: Pos2) {
    add_rels(app, b, conn, None, Some(names), at);
}

fn add_rels(app: &mut App, b: &mut Board, conn: &str, schema: Option<&str>, only: Option<&[String]>, at: Pos2) {
    let h = app.hints_of(Some(conn));
    let wanted = |r: &crate::db::Relation| only.is_none_or(|v| v.iter().any(|n| n.eq_ignore_ascii_case(&r.name) || n.eq_ignore_ascii_case(&format!("{}.{}", r.schema, r.name))));
    let mut rels: Vec<&crate::db::Relation> = h.rels.iter().filter(|r| schema.is_none_or(|s| r.schema.eq_ignore_ascii_case(s)) && wanted(r)).collect();
    if rels.is_empty() {
        if app.live.contains_key(conn) {
            app.refresh_relations(conn);
            app.toast(t("Список таблиц ещё загружается — повторите через несколько секунд", "The tables are still loading: try again in a few seconds"));
        } else {
            app.toast(t("Таблиц не знаю: подключитесь к базе", "No tables known: connect to the database"));
        }
        return;
    }
    let cut = rels.len() > SCHEMA_MAX;
    rels.truncate(SCHEMA_MAX);
    let sqlite = app.spec(conn).is_some_and(|s| s.kind == crate::db::Kind::Sqlite);
    let in_folder = |app: &App, s: &str, folder: &str, name: &str| {
        let p = if sqlite { vec![folder.to_string()] } else { vec![s.to_string(), folder.to_string()] };
        matches!(app.tree.get(&(conn.to_string(), p)), Some(crate::app::Node::Ready(v)) if v.iter().any(|o| o.name == name))
    };
    let book = KeyBook::of(app, conn);
    let mut schemas: Vec<String> = Vec::new();
    for r in &rels {
        if !schemas.contains(&r.schema) {
            schemas.push(r.schema.clone());
        }
    }
    // Each schema: its tables laid out in a board of their own, a zone round.
    let gap = board::GRID * 3.0;
    let mut blocks: Vec<(String, Board, Vec<(u64, Pos2)>, Vec2)> = Vec::new();
    for sch in &schemas {
        let mut tb = Board::default();
        for r in rels.iter().filter(|r| r.schema == *sch) {
            let obj = if in_folder(app, sch, "matviews", &r.name) {
                ObjKind::MatView
            } else if in_folder(app, sch, "views", &r.name) {
                ObjKind::View
            } else {
                ObjKind::Table
            };
            let folder = match obj {
                ObjKind::MatView => "matviews",
                ObjKind::View => "views",
                _ => "tables",
            };
            let path = if sqlite { vec![folder.to_string(), r.name.clone()] } else { vec![sch.clone(), folder.to_string(), r.name.clone()] };
            let (keys, keys_seen) = book.get(&path, &r.name);
            let kind = Kind::Object { conn: conn.to_string(), path, obj, name: r.name.clone(), cols: r.cols.clone(), note: String::new(), keys, keys_seen };
            tb.add(Rect::from_min_size(Pos2::ZERO, Vec2::new(240.0, 100.0)), [0, 0, 0], kind);
        }
        // Wide tables: their keys, links and first fields; the rest folded.
        let auto = tb.auto_links();
        let ids: Vec<u64> = tb.items.iter().map(|i| i.id).collect();
        for id in &ids {
            let keep = linked_fields(&tb, &auto, *id);
            if let Some(it) = tb.item_mut(*id) {
                let names: Vec<String> = it.field_names().unwrap_or_default().iter().map(|s| s.to_string()).collect();
                if names.len() > WIDE_TABLE {
                    it.fold.hidden = names.iter().enumerate().filter(|(k, _)| *k >= 10 && !keep.contains(k)).map(|(_, n)| n.clone()).collect();
                }
            }
        }
        tb.fit_heights();
        let at: std::collections::HashMap<u64, usize> = ids.iter().enumerate().map(|(k, id)| (*id, k)).collect();
        let index = |id: u64| at.get(&id).copied().unwrap_or(0);
        let edges: Vec<(usize, usize)> = auto.iter().map(|a| (index(a.from), index(a.to))).collect();
        let order = board::order_by_links(ids.len(), &edges);
        let sizes: Vec<Vec2> = order.iter().map(|&k| tb.items[k].rect().size()).collect();
        let (pos, size) = lay_out(&sizes, wide_enough(&sizes, gap), gap);
        let places: Vec<(u64, Pos2)> = order.iter().zip(pos).map(|(&k, p)| (ids[k], p)).collect();
        blocks.push((sch.clone(), tb, places, size));
    }
    // The zones side by side, about as wide as tall.
    let (pad, head) = (board::GRID * 1.5, board::GRID * 2.5);
    let zone_sizes: Vec<Vec2> = blocks.iter().map(|bl| bl.3 + Vec2::new(pad * 2.0, pad + head)).collect();
    let (zpos, total) = lay_out(&zone_sizes, wide_enough(&zone_sizes, gap * 2.0), gap * 2.0);
    let c = b.free_spot(at, total);
    let origin = Pos2::new(board::snap(c.x - total.x / 2.0), board::snap(c.y - total.y / 2.0));
    let mut put = Vec::new();
    let title = app.spec(conn).map(|s| s.title()).unwrap_or_default();
    for (k, ((sch, tb, places, _), zp)) in blocks.into_iter().zip(zpos).enumerate() {
        let color = crate::config::COLORS[k % 8];
        let zmin = origin + zp.to_vec2();
        let zone = if sqlite || sch.is_empty() { title.clone() } else { sch.clone() };
        b.add(Rect::from_min_size(zmin, zone_sizes[k]), color, Kind::Zone { title: zone, pattern: Pattern::Plain });
        for (id, p) in places {
            let Some(it) = tb.item(id) else { continue };
            let r = Rect::from_min_size(zmin + Vec2::new(pad, head) + p.to_vec2(), Vec2::new(it.rect[2], 100.0));
            let nid = b.add(r, color, it.kind.clone());
            if let Some(n) = b.item_mut(nid) {
                n.fold = it.fold.clone();
            }
            put.push(nid);
        }
    }
    b.fit_heights();
    let n = put.len();
    app.board_ui.sel = put;
    app.board_ui.sel_link = None;
    app.board_ui.sub = None;
    app.ctx.data_mut(|d| d.insert_temp(egui::Id::new("board-fit"), true));
    let what = match schema {
        Some(s) => format!("«{s}»"),
        None => format!("«{title}»"),
    };
    let mut msg = format!("{} {what}: {n} {}", t("На доске", "On the board"), t("табл.", "tables"));
    if cut {
        msg.push_str(&format!(" ({} {SCHEMA_MAX})", t("первые", "the first")));
    }
    app.toast(msg);
}

/// A table's keys as last loaded (and whether they were: none loaded
/// for its connection yet, it's asked again later).
fn keys_of(app: &App, conn: &str, path: &[String], name: &str) -> (Vec<crate::db::Constraint>, bool) {
    KeyBook::of(app, conn).get(path, name)
}

/// A connection's keys as last loaded, by their table's name.
struct KeyBook {
    all: std::sync::Arc<Vec<crate::db::Constraint>>,
    by: std::collections::HashMap<String, Vec<usize>>,
}

impl KeyBook {
    fn of(app: &App, conn: &str) -> Self {
        let all = app.hints_of(Some(conn)).keys;
        let mut by: std::collections::HashMap<String, Vec<usize>> = std::collections::HashMap::new();
        for (k, c) in all.iter().enumerate() {
            by.entry(c.table.to_lowercase()).or_default().push(k);
        }
        Self { all, by }
    }

    /// A table's keys (and whether they were loaded: none for its
    /// connection yet, it's asked again later).
    fn get(&self, path: &[String], name: &str) -> (Vec<crate::db::Constraint>, bool) {
        if self.all.is_empty() {
            return (Vec::new(), false);
        }
        let schema = if path.len() > 2 { path[0].as_str() } else { "" };
        let bare = name.split('(').next().unwrap_or(name).to_lowercase();
        let mine = self.by.get(&bare).into_iter().flatten().map(|&k| &self.all[k]).filter(|c| schema.is_empty() || c.schema.is_empty() || c.schema.eq_ignore_ascii_case(schema)).cloned().collect();
        (mine, true)
    }
}

/// Columns arrived since an object was put on: filled in.
fn fill_columns(app: &App, b: &mut Board) {
    let mut books: std::collections::HashMap<String, KeyBook> = std::collections::HashMap::new();
    for it in &mut b.items {
        if let Kind::Object { conn, path, obj, name, cols, keys, keys_seen, .. } = &mut it.kind {
            if cols.is_empty() {
                let d = board::Drop { conn: conn.clone(), path: path.clone(), obj: *obj, name: name.clone() };
                let got = columns_of(app, &d);
                if !got.is_empty() {
                    *cols = got;
                }
            }
            if !*keys_seen && matches!(obj, ObjKind::Table) {
                let book = books.entry(conn.clone()).or_insert_with(|| KeyBook::of(app, conn));
                (*keys, *keys_seen) = book.get(path, name);
            }
        }
    }
}

/// A block of code's fold button (board units): its head's right end.
fn fold_button(r: Rect) -> Rect {
    Rect::from_min_max(Pos2::new(r.right() - 26.0, r.top()), Pos2::new(r.right(), r.top() + HEAD_H))
}

fn backdrop(painter: &egui::Painter, rect: Rect, view: View, kind: Backdrop, dark: bool) {
    let step = 24.0 * view.zoom;
    if step < 8.0 || kind == Backdrop::Plain {
        return;
    }
    let c = if dark { Color32::from_gray(48) } else { Color32::from_gray(214) };
    let first = view.w(rect.min);
    let (x0, y0) = ((first.x / 24.0).floor() * 24.0, (first.y / 24.0).floor() * 24.0);
    let line = Stroke::new(1.0, if dark { Color32::from_gray(36) } else { Color32::from_gray(232) });
    match kind {
        Backdrop::Dots => {
            let mut y = y0;
            while view.s(Pos2::new(0.0, y)).y < rect.bottom() {
                let mut x = x0;
                while view.s(Pos2::new(x, 0.0)).x < rect.right() {
                    painter.circle_filled(view.s(Pos2::new(x, y)), 1.0, c);
                    x += 24.0;
                }
                y += 24.0;
            }
        }
        Backdrop::Grid | Backdrop::Lines => {
            let mut y = y0;
            while view.s(Pos2::new(0.0, y)).y < rect.bottom() {
                painter.hline(rect.x_range(), view.s(Pos2::new(0.0, y)).y, line);
                y += 24.0;
            }
            if kind == Backdrop::Grid {
                let mut x = x0;
                while view.s(Pos2::new(x, 0.0)).x < rect.right() {
                    painter.vline(view.s(Pos2::new(x, 0.0)).x, rect.y_range(), line);
                    x += 24.0;
                }
            }
        }
        Backdrop::Plain => {}
    }
}

/// A zone's pattern over `r` (screen).
fn pattern(p: &egui::Painter, r: Rect, pat: Pattern, c: Color32, z: f32) {
    let sp = 16.0 * z.max(0.4);
    let s = Stroke::new(1.0, c);
    match pat {
        Pattern::Plain => {}
        Pattern::Dots => {
            let mut y = r.top() + sp / 2.0;
            while y < r.bottom() {
                let mut x = r.left() + sp / 2.0;
                while x < r.right() {
                    p.circle_filled(Pos2::new(x, y), 1.3, c);
                    x += sp;
                }
                y += sp;
            }
        }
        Pattern::Grid => {
            let mut y = r.top() + sp;
            while y < r.bottom() {
                p.hline(r.x_range(), y, s);
                y += sp;
            }
            let mut x = r.left() + sp;
            while x < r.right() {
                p.vline(x, r.y_range(), s);
                x += sp;
            }
        }
        Pattern::Stripes => {
            let mut x = r.left() - r.height();
            while x < r.right() {
                p.line_segment([Pos2::new(x, r.bottom()), Pos2::new(x + r.height(), r.top())], s);
                x += sp;
            }
        }
    }
}

fn canvas(app: &mut App, ui: &mut egui::Ui, open: &mut board::Open) {
    let rect = ui.available_rect_before_wrap();
    let resp = ui.allocate_rect(rect, Sense::click_and_drag());
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("board-canvas"), rect));
    let painter = ui.painter_at(rect);
    let dark = ui.visuals().dark_mode;
    painter.rect_filled(rect, 8.0, if dark { Color32::from_gray(24) } else { Color32::from_gray(250) });
    // Framed in the tab's (its workspace's) colour, as the active tab is.
    let frame_c = rgb(app.ws().color);
    // Columns and keys come later: looked for twice a second (or when
    // items come or go), not every frame — boards of thousands.
    let due = {
        let now = std::time::Instant::now();
        let key = (open.board.id.clone(), open.board.items.len());
        let st = &mut app.board_ui;
        let due = st.filled.as_ref().is_none_or(|(t, k)| *k != key || now.duration_since(*t) > std::time::Duration::from_millis(500));
        if due {
            st.filled = Some((now, key));
        }
        due
    };
    if due {
        fill_columns(app, &mut open.board);
    }
    let b = &mut open.board;
    // Show everything.
    if ui.ctx().data_mut(|d| d.remove_temp::<bool>(egui::Id::new("board-fit"))).unwrap_or(false) {
        if let Some(bb) = b.bounds() {
            let bb = bb.expand(40.0);
            b.zoom = (rect.width() / bb.width()).min(rect.height() / bb.height()).clamp(MIN_ZOOM, 2.0);
            b.pan = [bb.center().x - rect.width() / 2.0 / b.zoom, bb.center().y - rect.height() / 2.0 / b.zoom];
        } else {
            b.pan = [0.0, 0.0];
            b.zoom = 1.0;
        }
    }
    let mut view = View { origin: rect.min, pan: Vec2::new(b.pan[0], b.pan[1]), zoom: b.zoom };
    backdrop(&painter, rect, view, b.backdrop, dark);
    let st = &mut app.board_ui;
    let pointer = ui.ctx().pointer_latest_pos();
    let wp = pointer.map(|p| view.w(p));
    // Wheel: pan; Ctrl+wheel (or a pinch): zoom about the pointer.
    if resp.hovered() || resp.contains_pointer() {
        let (zoom, scroll) = ui.input(|i| (i.zoom_delta(), i.smooth_scroll_delta));
        if zoom != 1.0 {
            if let Some(p) = pointer {
                let before = view.w(p);
                b.zoom = (b.zoom * zoom).clamp(MIN_ZOOM, 4.0);
                view.zoom = b.zoom;
                let after = view.w(p);
                view.pan += before - after;
            }
        } else if scroll != Vec2::ZERO {
            view.pan -= scroll / view.zoom;
        }
    }
    // The middle button pans whatever the tool.
    if ui.input(|i| i.pointer.middle_down()) && resp.contains_pointer() {
        view.pan -= ui.input(|i| i.pointer.delta()) / view.zoom;
    }
    // Keys, while no field takes them.
    let typing = ui.ctx().memory(|m| m.focused()).is_some_and(|f| f != resp.id);
    if !typing && st.edit.is_none() {
        let (del, redo, undo, esc, all, dup) = ui.input_mut(|i| {
            (
                i.consume_key(egui::Modifiers::NONE, egui::Key::Delete) || i.consume_key(egui::Modifiers::NONE, egui::Key::Backspace),
                // (Before Ctrl+Z: that one takes Ctrl+Shift+Z too.)
                i.consume_key(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z) || i.consume_key(egui::Modifiers::COMMAND, egui::Key::Y),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::Z),
                i.consume_key(egui::Modifiers::NONE, egui::Key::Escape),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::A),
                i.consume_key(egui::Modifiers::COMMAND, egui::Key::D),
            )
        });
        if resp.contains_pointer() || resp.has_focus() {
            for tool in Tool::ALL {
                if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, tool.key())) {
                    st.tool = tool;
                }
            }
        }
        if del {
            let mut ids = st.sel.clone();
            ids.extend(st.sel_link);
            b.remove(&ids);
            st.sel.clear();
            st.sel_link = None;
        }
        if esc {
            st.sel.clear();
            st.sel_link = None;
            st.tool = Tool::Select;
            st.win = None;
        }
        if all {
            st.sel = b.items.iter().map(|i| i.id).collect();
        }
        if dup && !st.sel.is_empty() {
            let picked: std::collections::HashSet<u64> = st.sel.iter().copied().collect();
            let copies: Vec<Item> = b.items.iter().filter(|i| picked.contains(&i.id)).cloned().collect();
            st.sel.clear();
            for mut c in copies {
                c.id = b.take_id();
                c.shift(Vec2::splat(24.0));
                st.sel.push(c.id);
                b.items.push(c);
            }
        }
        if undo {
            b.pan = [view.pan.x, view.pan.y];
            open.undo();
            st.sel.retain(|id| open.board.item(*id).is_some());
            return finish(open, view);
        }
        if redo {
            b.pan = [view.pan.x, view.pan.y];
            open.redo();
            st.sel.retain(|id| open.board.item(*id).is_some());
            return finish(open, view);
        }
    }
    // Pointer gestures.
    let slack = 4.0 / view.zoom;
    let shift = ui.input(|i| i.modifiers.shift);
    let handle = |view: View, it: &Item| Rect::from_center_size(view.s(it.rect().max), Vec2::splat(10.0));
    // A line's ends (screen).
    let ends = |view: View, it: &Item| match &it.kind {
        Kind::Line { a, b, .. } => Some((Rect::from_center_size(view.s(Pos2::new(a[0], a[1])), Vec2::splat(12.0)), Rect::from_center_size(view.s(Pos2::new(b[0], b[1])), Vec2::splat(12.0)))),
        _ => None,
    };
    if resp.drag_started_by(egui::PointerButton::Primary) {
        // (Where the button went down: the drag counts a few pixels on.)
        if let Some(p) = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos()) {
            let w = view.w(p);
            let on = b.hit(w, slack);
            st.edit = None;
            st.gesture = match st.tool {
                Tool::Select => {
                    let one = (st.sel.len() == 1).then(|| st.sel[0]);
                    let end = one.and_then(|id| b.item(id)).and_then(|it| ends(view, it).map(|e| (it.id, e))).and_then(|(id, (ea, eb))| if eb.contains(p) { Some((id, true)) } else if ea.contains(p) { Some((id, false)) } else { None });
                    let resize = one.filter(|id| b.item(*id).is_some_and(|it| !matches!(it.kind, Kind::Line { .. }) && handle(view, it).contains(p)));
                    if let Some((id, which)) = end {
                        Gesture::End(id, which)
                    } else if let Some(id) = resize {
                        Gesture::Resize(id)
                    } else if let Some((id, f)) = on.and_then(|id| b.item(id)).and_then(|it| it.dot_at(w).filter(|f| has_dot(st, it, *f)).map(|f| (it.id, f))) {
                        // From a field's dot: a link drawn from it (as with the arrow).
                        Gesture::Link(id, At::default(), Some(f), w)
                    } else if let Some(id) = on {
                        if !st.sel.contains(&id) {
                            if !shift {
                                st.sel.clear();
                            }
                            st.sel.push(id);
                        }
                        st.sel_link = None;
                        let start = b.item(id).map_or(w, |it| it.rect().min);
                        Gesture::Move(Vec2::ZERO, id, start)
                    } else if shift {
                        Gesture::Band(w, w)
                    } else {
                        Gesture::Pan
                    }
                }
                Tool::Rect | Tool::Ellipse | Tool::Diamond | Tool::Entity => Gesture::Make(w, w),
                Tool::Brush => Gesture::Draw(vec![[w.x, w.y]]),
                Tool::Arrow => match on.and_then(|id| b.item(id)) {
                    Some(it) => {
                        let (at, row) = it.anchor_at(w);
                        Gesture::Link(it.id, at, row, w)
                    }
                    None => Gesture::Pan,
                },
                Tool::Text => Gesture::Pan,
            };
        }
    }
    // On the grid (Alt held: free).
    let grid = b.snap && !ui.input(|i| i.modifiers.alt);
    let on_grid = |p: Pos2| if grid { Pos2::new(board::snap(p.x), board::snap(p.y)) } else { p };
    if resp.dragged_by(egui::PointerButton::Primary) {
        let d = resp.drag_delta() / view.zoom;
        match &mut st.gesture {
            Gesture::Pan => view.pan -= d,
            Gesture::Move(total, held, start) => {
                *total += d;
                // The one held lands on the grid's points, the rest along.
                let step = match b.item(*held) {
                    Some(it) if grid => on_grid(*start + *total) - it.rect().min,
                    _ => d,
                };
                if step != Vec2::ZERO {
                    let picked: std::collections::HashSet<u64> = st.sel.iter().copied().collect();
                    for it in b.items.iter_mut().filter(|i| picked.contains(&i.id)) {
                        it.shift(step);
                    }
                }
            }
            Gesture::Resize(id) => {
                if let (Some(it), Some(w)) = (b.item_mut(*id), wp) {
                    let r = it.rect();
                    let to = if grid {
                        let w = on_grid(w);
                        Rect::from_min_max(r.min, Pos2::new(w.x.max(r.min.x + board::GRID), w.y.max(r.min.y + board::GRID)))
                    } else {
                        Rect::from_min_max(r.min, Pos2::new(w.x.max(r.min.x + 30.0), w.y.max(r.min.y + 20.0)))
                    };
                    it.resize(to);
                }
            }
            Gesture::End(id, which) => {
                if let (Some(it), Some(w)) = (b.item_mut(*id), wp) {
                    it.set_end(*which, on_grid(w));
                }
            }
            Gesture::Draw(pts) => {
                if let Some(w) = wp {
                    if pts.last().is_none_or(|l| Pos2::new(l[0], l[1]).distance(w) * view.zoom > 1.5) {
                        pts.push([w.x, w.y]);
                    }
                }
            }
            Gesture::Make(_, to) | Gesture::Link(_, _, _, to) | Gesture::Band(_, to) => {
                if let Some(w) = wp {
                    *to = w;
                }
            }
            Gesture::None => {}
        }
    }
    if resp.drag_stopped_by(egui::PointerButton::Primary) {
        match std::mem::take(&mut st.gesture) {
            Gesture::Make(a, z) => {
                let (a, z) = (on_grid(a), on_grid(z));
                let r = Rect::from_two_pos(a, z);
                let id = make(b, st, r, a);
                st.sel = vec![id];
                st.sel_link = None;
            }
            Gesture::Draw(pts) => {
                if pts.len() > 1 {
                    let bb = pts.iter().fold(Rect::NOTHING, |r, p| r.union(Rect::from_center_size(Pos2::new(p[0], p[1]), Vec2::splat(st.width))));
                    b.add(bb, st.color, Kind::Stroke { points: pts, width: st.width });
                }
            }
            Gesture::Link(from, from_at, field, to) => {
                // To any place of any item (another place of the same one too).
                let target = b.items.iter().rev().find(|i| i.hit(to, slack)).map(|i| {
                    let (at, row) = i.anchor_at(to);
                    (i.id, at, row)
                });
                if let Some((tid, to_at, to_field)) = target.filter(|t| *t != (from, from_at, field)) {
                    let id = b.take_id();
                    b.links.push(Link { id, from, to: tid, from_field: field, to_field, label: String::new(), color: st.color, style: st.line, from_at, to_at });
                    st.sel.clear();
                    st.sel_link = Some(id);
                }
            }
            Gesture::Band(a, z) => {
                let r = Rect::from_two_pos(a, z);
                st.sel = b.items.iter().filter(|i| r.intersects(i.rect())).map(|i| i.id).collect();
                st.sel_link = None;
            }
            _ => {}
        }
    }
    if resp.clicked() {
        resp.request_focus();
        if let Some(p) = resp.interact_pointer_pos() {
            let w = view.w(p);
            let on = b.hit(w, slack);
            match st.tool {
                Tool::Select => {
                    st.edit = None;
                    match on {
                        Some(id) if shift => {
                            if let Some(k) = st.sel.iter().position(|x| *x == id) {
                                st.sel.remove(k);
                            } else {
                                st.sel.push(id);
                            }
                        }
                        Some(id) => {
                            if st.sel != [id] {
                                st.sub = None;
                            }
                            st.sel = vec![id];
                            st.sel_link = None;
                            // A field's dot: its links shown or not; the field
                            // itself: its links lit (again: not).
                            if let Some(it) = b.item_mut(id) {
                                let dot = it.dot_at(w).filter(|f| st.dots.1.contains_key(&(id, *f)));
                                let name = |it: &Item, f: usize| it.field_names().and_then(|n| n.get(f).map(|s| s.to_string()));
                                if let Some(n) = dot.and_then(|f| name(it, f)) {
                                    if let Some(k) = it.fold.no_links.iter().position(|x| *x == n) {
                                        it.fold.no_links.remove(k);
                                    } else {
                                        it.fold.no_links.push(n);
                                    }
                                } else {
                                    let f = it.field_at(w.y).filter(|f| st.dots.1.contains_key(&(id, *f)));
                                    st.hl = match f {
                                        Some(f) if st.hl != Some((id, f)) => Some((id, f)),
                                        _ => None,
                                    };
                                }
                            }
                            // A statement inside: picked; a block's fold
                            // button: folds it.
                            if let Some(it) = b.item_mut(id) {
                                // A table's tail: its hidden fields shown or folded.
                                if it.tail_rect().is_some_and(|r| r.contains(w)) {
                                    it.fold.open = !it.fold.open;
                                }
                                let hit = it.inside().parts.into_iter().find(|(_, _, r)| r.contains(w));
                                if let Some((k, j, r)) = hit {
                                    st.sub = Some((k, j));
                                    if fold_button(r).contains(w) {
                                        if let Some(part) = part_mut(it, k, j).filter(|p| matches!(p.what, What::Code { .. })) {
                                            part.compact = !part.compact;
                                        }
                                    }
                                }
                            }
                        }
                        None => {
                            // A link near the pointer, or nothing.
                            st.hl = None;
                            st.sel.clear();
                            st.sub = None;
                            let geo = b.geo_sig();
                            st.sel_link = b.links.iter().find(|l| st.ways.dist(b, &link_key(l), l, geo, w) <= slack + 2.0 / view.zoom).map(|l| l.id);
                        }
                    }
                    // Something else picked: the window goes.
                    let now = st.sel.first().map(|id| Win::Item(*id)).or(st.sel_link.map(Win::Link));
                    if st.win.is_some() && st.win != now {
                        st.win = None;
                    }
                }
                Tool::Text => {
                    let id = b.add(Rect::from_min_size(w, Vec2::new(60.0, 20.0)), st.color, Kind::Text { text: String::new(), size: 18.0 });
                    st.sel = vec![id];
                    st.edit = Some(id);
                    st.edit_fresh = 3;
                    st.tool = Tool::Select;
                }
                Tool::Rect | Tool::Ellipse | Tool::Diamond | Tool::Entity => {
                    let id = make(b, st, Rect::from_min_size(w, Vec2::ZERO), w);
                    st.sel = vec![id];
                }
                _ => {}
            }
        }
    }
    // A right click: what's under the pointer picked, the menu about it.
    if resp.secondary_clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let w = view.w(p);
            st.menu_auto = None;
            st.menu_field = None;
            st.menu = match b.hit(w, slack) {
                Some(id) => {
                    if !st.sel.contains(&id) {
                        st.sel = vec![id];
                    }
                    st.sel_link = None;
                    if let Some(it) = b.item(id) {
                        st.sub = it.inside().parts.into_iter().find(|(_, _, r)| r.contains(w)).map(|(k, j, _)| (k, j));
                        st.menu_field = it.field_names().and_then(|_| it.field_at(w.y));
                    }
                    Some(Win::Item(id))
                }
                None => {
                    let geo = b.geo_sig();
                    let l = b.links.iter().find(|l| st.ways.dist(b, &link_key(l), l, geo, w) <= slack + 3.0 / view.zoom).map(|l| l.id);
                    st.sel.clear();
                    st.sel_link = l;
                    if l.is_none() {
                        st.menu_auto = st.auto.1.iter().filter(|a| !a.off).find(|a| st.ways.dist(b, &a.key, &a.link([0, 0, 0]), geo, w) <= slack + 3.0 / view.zoom).map(|a| a.key.clone());
                    }
                    l.map(Win::Link)
                }
            };
        }
    }
    if resp.double_clicked() && st.tool == Tool::Select {
        if let Some(p) = resp.interact_pointer_pos() {
            let w = view.w(p);
            match b.hit(w, slack).and_then(|id| b.item(id)).map(|it| (it.id, it.kind.clone(), it.inside())) {
                Some((id, Kind::Frame { .. } | Kind::Text { .. }, _)) => {
                    st.edit = Some(id);
                    st.edit_fresh = 3;
                }
                // (A field's dot: clicked twice, on and off — no window.)
                Some((id, _, _)) if b.item(id).is_some_and(|it| it.dot_at(w).is_some_and(|f| has_dot(st, it, f))) => {}
                // The rest: its window (the statement clicked in it shown).
                Some((id, _, _)) => {
                    st.win = Some(Win::Item(id));
                    st.focus_prop = 3;
                }
                None if st.sel_link.is_some() => st.win = st.sel_link.map(Win::Link),
                None => {
                    // Writing right where it was double-clicked.
                    let id = b.add(Rect::from_min_size(w, Vec2::new(60.0, 20.0)), st.color, Kind::Text { text: String::new(), size: 18.0 });
                    st.sel = vec![id];
                    st.edit = Some(id);
                    st.edit_fresh = 3;
                }
            }
        }
    }
    // Something from the tree or the library dropped here.
    // (Asked by type first: taking a payload of the other type drops it.)
    let from_tree = egui::DragAndDrop::has_payload_of_type::<board::Drop>(ui.ctx());
    if let Some(d) = if from_tree { resp.dnd_release_payload::<board::Drop>() } else { None } {
        if let Some(p) = pointer {
            let at = view.w(p);
            open.board.pan = [view.pan.x, view.pan.y];
            if matches!(d.obj, ObjKind::Schema | ObjKind::Database) {
                add_schema(app, &mut open.board, &d.conn, Some(&d.name), at);
            } else {
                add_object(app, &mut open.board, &d, at, true);
            }
            return finish(open, view);
        }
    }
    if let Some(lib) = if from_tree { None } else { resp.dnd_release_payload::<board::Lib>() } {
        if let Some(p) = pointer {
            let at = view.w(p);
            open.board.pan = [view.pan.x, view.pan.y];
            add_lib(app, &mut open.board, &lib, at, true);
            return finish(open, view);
        }
    }
    let st = &mut app.board_ui;
    let dropping = resp.dnd_hover_payload::<board::Drop>().is_some() || resp.dnd_hover_payload::<board::Lib>().is_some();
    if dropping {
        painter.rect_stroke(rect.shrink(2.0), 8.0, Stroke::new(2.0, ui.visuals().selection.stroke.color), egui::StrokeKind::Inside);
    }
    // Drawing: zones, the items in their order, then the links.
    let colors = Colors { text: ui.visuals().text_color(), strong: ui.visuals().strong_text_color(), weak: ui.visuals().weak_text_color(), card: crate::ui::card(ui.visuals()) };
    let accent = ui.visuals().selection.stroke.color;
    let b = &mut open.board;
    // The tables' own links (from their keys, by names): known first,
    // their fields' dots drawn with the cards.
    let sig = b.auto_sig();
    if st.auto.0 != sig {
        st.auto = (sig, b.auto_links());
        let keys: std::collections::HashSet<String> = st.auto.1.iter().map(|a| a.key.clone()).chain(b.links.iter().map(link_key)).collect();
        st.ways.keep(&keys);
        let mut dots = Dots::new();
        for al in &st.auto.1 {
            let c = b.key_color(&al.key_name);
            for end in [al.from_field.map(|f| (al.from, f)), al.to_field.map(|f| (al.to, f))].into_iter().flatten() {
                let e = dots.entry(end).or_insert((c, false));
                e.1 |= !al.off;
            }
        }
        st.dots = (b.key_colors.clone(), dots);
    }
    // (A key recoloured: its dots too.)
    if st.dots.0 != b.key_colors {
        for al in &st.auto.1 {
            let c = b.key_color(&al.key_name);
            for end in [al.from_field.map(|f| (al.from, f)), al.to_field.map(|f| (al.to, f))].into_iter().flatten() {
                if let Some(e) = st.dots.1.get_mut(&end) {
                    e.0 = c;
                }
            }
        }
        st.dots.0 = b.key_colors.clone();
    }
    let zones = b.items.iter().take_while(|i| matches!(i.kind, Kind::Zone { .. })).count();
    let editing = st.edit;
    let hl = st.hl;
    for it in b.items[..zones].iter_mut() {
        draw_item(&painter, ui, it, view, &colors, editing == Some(it.id), None, &st.dots.1, hl);
    }
    for it in b.items[zones..].iter_mut() {
        let sub = if st.sel == [it.id] { st.sub } else { None };
        draw_item(&painter, ui, it, view, &colors, editing == Some(it.id), sub, &st.dots.1, hl);
    }
    // Links over everything (backgrounds, frames, tables): never hidden
    // behind what they join or pass.
    // Their ways: those on the screen found first, the rest after (for
    // pointing at them), as time allows.
    let geo = b.geo_sig();
    let until = std::time::Instant::now() + ROUTE_BUDGET;
    st.ways.on(b, geo);
    let world = Rect::from_min_max(view.w(rect.min), view.w(rect.max));
    let seen = |ways: &Ways, b: &Board, key: &str, l: &Link| ways.span(b, key, l, geo).is_some_and(|r| r.expand(8.0).intersects(world));
    for l in &b.links {
        if !seen(&st.ways, b, &link_key(l), l) {
            continue;
        }
        let Some(path) = st.ways.get(b, &link_key(l), l, geo, Some(until)) else { continue };
        let pts: Vec<Pos2> = path.iter().map(|p| view.s(*p)).collect();
        let picked = st.sel_link == Some(l.id);
        let line = Stroke::new((l.style.width * view.zoom).clamp(1.0, 6.0), rgb(l.color));
        if picked {
            painter.add(egui::Shape::line(pts.clone(), Stroke::new(6.0, accent.gamma_multiply(0.35))));
        }
        styled_line(&painter, &pts, line, &l.style, view.zoom);
        if !l.label.is_empty() && view.zoom > 0.35 {
            let n = pts.len();
            let k = (n - 1) / 2;
            label_on(&painter, pts[k], pts[k + 1], &l.label, view.zoom, &colors);
        }
    }
    // The tables' own links: from their keys (solid), by names (dashed).
    let mut auto_paths: Vec<(usize, Vec<Pos2>)> = Vec::new();
    let lit = |al: &AutoLink| hl.is_some_and(|h| Some(h) == al.from_field.map(|f| (al.from, f)) || Some(h) == al.to_field.map(|f| (al.to, f)));
    for (k, al) in st.auto.1.iter().enumerate() {
        if al.off {
            continue;
        }
        let color = b.key_color(&al.key_name);
        let l = al.link(color);
        if !seen(&st.ways, b, &al.key, &l) {
            continue;
        }
        let Some(path) = st.ways.get(b, &al.key, &l, geo, Some(until)) else { continue };
        let pts: Vec<Pos2> = path.iter().map(|p| view.s(*p)).collect();
        if !Rect::from_points(&pts).expand(4.0).intersects(rect) {
            continue;
        }
        if st.menu_auto.as_deref() == Some(al.key.as_str()) {
            painter.add(egui::Shape::line(pts.clone(), Stroke::new(6.0, accent.gamma_multiply(0.35))));
        }
        // (A field clicked: its links lit, the rest faint.)
        let on = lit(al);
        let c = rgb(color).gamma_multiply(if on { 1.0 } else if hl.is_some() { 0.25 } else if al.fk { 0.9 } else { 0.65 });
        let wdt = (l.style.width * view.zoom).clamp(1.0, 4.0) * if on { 2.0 } else { 1.0 };
        if on {
            painter.add(egui::Shape::line(pts.clone(), Stroke::new(wdt + 5.0, rgb(color).gamma_multiply(0.25))));
        }
        styled_line(&painter, &pts, Stroke::new(wdt, c), &l.style, view.zoom);
        auto_paths.push((k, path));
    }
    // Time left: the ways off the screen too (to point at them later).
    for (key, l) in b.links.iter().map(|l| (link_key(l), l.clone())).chain(st.auto.1.iter().map(|a| (a.key.clone(), a.link([0, 0, 0])))) {
        if std::time::Instant::now() >= until {
            break;
        }
        if !seen(&st.ways, b, &key, &l) {
            st.ways.get(b, &key, &l, geo, Some(until));
        }
    }
    if st.ways.behind {
        ui.ctx().request_repaint();
    }
    // A field's dot under the pointer: what it does.
    if matches!(st.gesture, Gesture::None) && resp.hovered() && st.tool == Tool::Select {
        if let Some(w) = wp {
            let on_dot = b.hit(w, slack).and_then(|id| b.item(id)).and_then(|it| it.dot_at(w).filter(|f| has_dot(st, it, *f)).map(|f| (it.id, f)));
            if let Some(end) = on_dot {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                let off = st.dots.1.get(&end).is_some_and(|d| !d.1);
                let what = if !st.dots.1.contains_key(&end) {
                    t("Потяните — новая связь от этого поля", "Drag: a new link from this field")
                } else if off {
                    t("Щелчок — показать связи поля; потяните — новая связь", "Click: show the field's links; drag: a new link")
                } else {
                    t("Щелчок — скрыть связи поля; потяните — новая связь", "Click: hide the field's links; drag: a new link")
                };
                egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), egui::Id::new("board-dot-tip"), egui::PopupAnchor::Pointer).show(|ui| {
                    ui.label(what);
                });
            }
        }
    }
    // What one under the pointer is.
    if matches!(st.gesture, Gesture::None) && resp.hovered() {
        if let Some(w) = wp.filter(|w| b.hit(*w, slack).is_none()) {
            let near = auto_paths.iter().find(|(_, v)| v.windows(2).any(|s| board::dist_to_segment(w, s[0], s[1]) <= slack + 3.0 / view.zoom));
            if let Some((k, _)) = near {
                let tip = auto_tip(b, &st.auto.1[*k]);
                egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), egui::Id::new("board-auto-tip"), egui::PopupAnchor::Pointer).show(|ui| {
                    ui.label(tip);
                });
            }
        }
    }
    // The picked: framed, with a corner to resize by (one picked; a line:
    // its two ends).
    for id in &st.sel {
        if let Some(it) = b.item(*id) {
            if let Some((ea, eb)) = ends(view, it) {
                for e in [ea, eb] {
                    painter.circle_filled(e.center(), 5.0, accent);
                }
                continue;
            }
            let r = view.rect(it.rect());
            if !r.intersects(rect) {
                continue;
            }
            // (Far out: tinted, not framed — frames would run together.)
            if r.width().min(r.height()) < 14.0 {
                painter.rect_filled(r, 1.0, accent.gamma_multiply(0.7));
                continue;
            }
            let r = r.expand(3.0);
            painter.rect_stroke(r, 4.0, Stroke::new(1.5, accent), egui::StrokeKind::Middle);
            if st.sel.len() == 1 {
                let h = handle(view, it);
                painter.rect_filled(h, 2.0, accent);
            }
        }
    }
    // What's being drawn.
    let c = rgb(st.color);
    match &st.gesture {
        Gesture::Make(a, z) => {
            painter.rect_stroke(view.rect(Rect::from_two_pos(*a, *z)), 4.0, Stroke::new(1.5, c), egui::StrokeKind::Middle);
        }
        Gesture::Draw(pts) => {
            painter.add(egui::Shape::line(pts.iter().map(|p| view.s(Pos2::new(p[0], p[1]))).collect(), Stroke::new(st.width * view.zoom, c)));
        }
        Gesture::Link(from, at, field, to) => {
            if let Some((r, y)) = b.item(*from).and_then(|it| it.anchor(*at, *field)) {
                let start = match y {
                    Some(y) => Pos2::new(if to.x >= r.center().x { r.right() } else { r.left() }, y),
                    None => board::edge_point(r, *to),
                };
                // Along x and y, like the link it makes.
                let pts = if (start.x - to.x).abs() < 1.0 || (start.y - to.y).abs() < 1.0 {
                    vec![start, *to]
                } else if y.is_some() || (start.x - r.left()).abs() < 0.5 || (start.x - r.right()).abs() < 0.5 {
                    vec![start, Pos2::new(to.x, start.y), *to]
                } else {
                    vec![start, Pos2::new(start.x, to.y), *to]
                };
                styled_line(&painter, &pts.iter().map(|p| view.s(*p)).collect::<Vec<_>>(), Stroke::new(st.line.width, c), &st.line, view.zoom);
            }
        }
        Gesture::Band(a, z) => {
            let r = view.rect(Rect::from_two_pos(*a, *z));
            painter.rect_filled(r, 2.0, accent.gamma_multiply(0.12));
            painter.rect_stroke(r, 2.0, Stroke::new(1.0, accent), egui::StrokeKind::Middle);
        }
        _ => {}
    }
    // The link tool: the field row under the pointer lit.
    if st.tool == Tool::Arrow {
        if let Some(w) = wp {
            if let Some(it) = b.hit(w, slack).and_then(|id| b.item(id)) {
                let (at, row) = it.anchor_at(w);
                if let Some((r, y)) = it.anchor(at, row) {
                    let r = match y {
                        Some(y) => Rect::from_min_size(Pos2::new(r.left(), y - ROW_H / 2.0), Vec2::new(r.width(), ROW_H)),
                        None => r,
                    };
                    painter.rect_filled(view.rect(r), 3.0, accent.gamma_multiply(0.15));
                    painter.rect_stroke(view.rect(r), 3.0, Stroke::new(1.0, accent.gamma_multiply(0.6)), egui::StrokeKind::Middle);
                }
            }
        }
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    } else if matches!(st.tool, Tool::Rect | Tool::Ellipse | Tool::Diamond | Tool::Entity | Tool::Brush) && resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
    } else if matches!(st.gesture, Gesture::Pan) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
    } else if st.tool == Tool::Select && st.sel.len() == 1 && pointer.is_some_and(|p| b.item(st.sel[0]).is_some_and(|it| handle(view, it).contains(p) || ends(view, it).is_some_and(|(a, z)| a.contains(p) || z.contains(p)))) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
    }
    // Text typed right on the canvas.
    if let Some(id) = st.edit {
        let fresh = st.edit_fresh > 0;
        st.edit_fresh = st.edit_fresh.saturating_sub(1);
        if let Some(it) = b.item_mut(id) {
            let r = view.rect(it.rect());
            let zoom = view.zoom;
            let (text, size, inner) = match &mut it.kind {
                Kind::Frame { text, shape, .. } => {
                    let inner = if matches!(shape, Shape::Rect | Shape::Note | Shape::Pill) { r.shrink(8.0 * zoom) } else { r.shrink2(r.size() * 0.18) };
                    (text, 14.0, inner)
                }
                Kind::Text { text, size } => {
                    let s = *size;
                    (text, s, Rect::from_min_size(r.min, Vec2::new(r.width().max(160.0), r.height().max(s * zoom + 8.0))))
                }
                _ => return finish(open, view),
            };
            let te = egui::TextEdit::multiline(text).font(FontId::proportional(size * zoom)).frame(egui::Frame::NONE).desired_width(inner.width()).text_color(rgb(it.color).lerp_to_gamma(colors.strong, 0.3));
            let out = ui.put(inner, te);
            if fresh && !out.has_focus() {
                out.request_focus();
            }
            if (out.lost_focus() && !fresh) || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                st.edit = None;
            }
        }
        // An empty text left: gone.
        if st.edit.is_none() && b.item(id).is_some_and(|it| matches!(&it.kind, Kind::Text { text, .. } if text.trim().is_empty())) {
            b.remove(&[id]);
            st.sel.retain(|x| *x != id);
        }
    }
    painter.rect_stroke(rect.shrink(0.5), 8.0, Stroke::new(1.0, frame_c), egui::StrokeKind::Inside);
    finish(open, view);
    resp.context_menu(|ui| canvas_menu(app, ui, open));
}

/// The right-click menu: about what was under the pointer (or the board).
fn canvas_menu(app: &mut App, ui: &mut egui::Ui, open: &mut board::Open) {
    let b = &mut open.board;
    let st = &mut app.board_ui;
    if let Some(key) = st.menu_auto.clone() {
        let Some(al) = st.auto.1.iter().find(|a| a.key == key).cloned() else {
            ui.close();
            return;
        };
        ui.label(RichText::new(auto_tip(b, &al)).small().weak());
        ui.separator();
        if key_color_menu(ui, b, &al.key_name) {
            ui.close();
        }
        ui.separator();
        if ui.button(t("Скрыть эту связь", "Hide this link")).clicked() {
            b.hidden_auto.push(key.clone());
            st.menu_auto = None;
            ui.close();
        }
        if ui.button(t("Сделать обычной связью", "Make it a usual link")).on_hover_text(t("Её можно будет подписать, перекрасить, удалить", "Then it can be labelled, recoloured, deleted")).clicked() {
            let color = b.item(al.from).map_or(st.color, |i| i.color);
            let mut l = al.link(color);
            l.id = b.take_id();
            st.sel_link = Some(l.id);
            b.links.push(l);
            b.hidden_auto.push(key.clone());
            st.menu_auto = None;
            ui.close();
        }
        if !al.fk {
            for id in [al.from, al.to] {
                let name = b.item(id).and_then(|i| i.table_name()).map(|n| n.1).unwrap_or_default();
                if ui.button(format!("{} «{name}»", t("Без связей по именам у", "No links by names for"))).clicked() {
                    if let Some(it) = b.item_mut(id) {
                        it.fold.no_auto = true;
                    }
                    st.menu_auto = None;
                    ui.close();
                }
            }
        }
        return;
    }
    let menu = st.menu;
    let multi = st.sel.len() > 1;
    let mut act = None;
    match menu {
        Some(Win::Item(id)) => {
            let kind = b.item(id).map(|i| i.kind.clone());
            if !multi && ui.button(t("Свойства…", "Properties…")).clicked() {
                act = Some("props");
            }
            // A table's fields: this one hidden or shown; only those that matter.
            let tables: Vec<u64> = st.sel.iter().copied().filter(|i| b.item(*i).is_some_and(|it| it.field_names().is_some())).collect();
            if let (Some(f), false) = (st.menu_field, multi) {
                if let Some(it) = b.item_mut(id) {
                    let name = it.field_names().and_then(|n| n.get(f).map(|s| s.to_string())).unwrap_or_default();
                    let hidden = it.fold.hidden.contains(&name);
                    let label = if hidden { format!("{} «{name}»", t("Показать поле", "Show the field")) } else { format!("{} «{name}» {}", t("Свернуть поле", "Fold the field"), t("в хвост", "into the tail")) };
                    if !name.is_empty() && ui.button(label).clicked() {
                        if hidden {
                            it.fold.hidden.retain(|h| *h != name);
                        } else {
                            it.fold.hidden.push(name);
                        }
                        ui.close();
                    }
                }
            }
            // The field's key: its links' colour; its links on or off.
            if let (Some(f), false) = (st.menu_field, multi) {
                let key = st.auto.1.iter().find(|a| a.from_field.map(|x| (a.from, x)) == Some((id, f)) || a.to_field.map(|x| (a.to, x)) == Some((id, f))).map(|a| a.key_name.clone());
                if let Some(key) = key {
                    ui.separator();
                    if key_color_menu(ui, b, &key) {
                        ui.close();
                    }
                    if let Some(it) = b.item_mut(id) {
                        let name = it.field_names().and_then(|n| n.get(f).map(|s| s.to_string())).unwrap_or_default();
                        let off = it.fold.no_links.contains(&name);
                        if ui.button(if off { t("Показать связи поля", "Show the field's links") } else { t("Скрыть связи поля", "Hide the field's links") }).clicked() {
                            if off {
                                it.fold.no_links.retain(|x| *x != name);
                            } else {
                                it.fold.no_links.push(name);
                            }
                            ui.close();
                        }
                    }
                    ui.separator();
                }
            }
            if !tables.is_empty() {
                if ui.button(t("Только ключи и связи", "Only keys and links")).on_hover_text(t("Остальные поля — в свёрнутый хвост карточки", "The other fields go into the card's folded tail")).clicked() {
                    let auto = st.auto.1.clone();
                    for id in &tables {
                        let keep = linked_fields(b, &auto, *id);
                        if let Some(it) = b.item_mut(*id) {
                            let names: Vec<String> = it.field_names().unwrap_or_default().iter().map(|s| s.to_string()).collect();
                            it.fold.hidden = names.iter().enumerate().filter(|(k, _)| !keep.contains(k)).map(|(_, n)| n.clone()).collect();
                            it.fold.open = false;
                        }
                    }
                    ui.close();
                }
                if tables.iter().any(|id| b.item(*id).is_some_and(|it| !it.fold.hidden.is_empty())) && ui.button(t("Показать все поля", "Show all fields")).clicked() {
                    for id in &tables {
                        if let Some(it) = b.item_mut(*id) {
                            it.fold.hidden.clear();
                        }
                    }
                    ui.close();
                }
                ui.separator();
            }
            match &kind {
                Some(Kind::Object { .. }) if ui.button(t("Открыть объект", "Open the object")).clicked() => act = Some("open"),
                Some(Kind::Notebook { .. } | Kind::Workspace { .. }) => {
                    if ui.button(t("Перейти к вкладке", "Go to the tab")).clicked() {
                        act = Some("open");
                    }
                    if ui.button(t("Обновить из вкладок", "Refresh from the tabs")).clicked() {
                        act = Some("refresh");
                    }
                }
                Some(Kind::Frame { .. } | Kind::Text { .. }) if !multi && ui.button(t("Править текст", "Edit the text")).clicked() => act = Some("edit"),
                _ => {}
            }
            ui.separator();
            if ui.button(t("Копия (Ctrl+D)", "Duplicate (Ctrl+D)")).clicked() {
                act = Some("dup");
            }
            if ui.button(t("Наверх", "To front")).clicked() {
                act = Some("front");
            }
            if ui.button(t("Вниз", "To back")).clicked() {
                act = Some("back");
            }
            if ui.button(t("Удалить (Delete)", "Delete (Delete)")).clicked() {
                act = Some("del");
            }
        }
        Some(Win::Link(_)) => {
            if ui.button(t("Свойства…", "Properties…")).clicked() {
                act = Some("props");
            }
            if ui.button(t("Развернуть", "Reverse")).clicked() {
                act = Some("reverse");
            }
            if ui.button(t("Удалить", "Delete")).clicked() {
                act = Some("del");
            }
        }
        None => {
            if ui.button(t("Показать всё", "Show everything")).clicked() {
                ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("board-fit"), true));
                ui.close();
            }
            if ui.button(if st.lib { t("Скрыть библиотеку", "Hide the library") } else { t("Показать библиотеку", "Show the library") }).clicked() {
                st.lib = !st.lib;
                ui.close();
            }
            if !b.hidden_auto.is_empty() && ui.button(format!("{} ({})", t("Вернуть скрытые связи", "Bring back the hidden links"), b.hidden_auto.len())).clicked() {
                b.hidden_auto.clear();
                for it in &mut b.items {
                    it.fold.no_auto = false;
                }
                ui.close();
            }
        }
    }
    let Some(act) = act else { return };
    ui.close();
    match (act, menu) {
        ("props", Some(w)) => {
            st.win = Some(w);
            st.focus_prop = 3;
        }
        ("edit", Some(Win::Item(id))) => {
            st.edit = Some(id);
            st.edit_fresh = 3;
        }
        ("open", Some(Win::Item(id))) => match b.item(id).map(|i| i.kind.clone()) {
            Some(Kind::Object { conn, path, obj, name, .. }) => open_object(app, &conn, &path, obj, &name),
            Some(Kind::Notebook { snap, .. }) => go_to_tab(app, &snap.tab),
            Some(Kind::Workspace { tabs, .. }) => {
                let k = st.sub.map_or(0, |s| s.0);
                if let Some(s) = tabs.get(k) {
                    go_to_tab(app, &s.tab);
                }
            }
            _ => {}
        },
        ("refresh", Some(Win::Item(id))) => refresh_item(app, b, id),
        ("dup", _) => {
            let picked: std::collections::HashSet<u64> = st.sel.iter().copied().collect();
            let copies: Vec<Item> = b.items.iter().filter(|i| picked.contains(&i.id)).cloned().collect();
            st.sel.clear();
            for mut c in copies {
                c.id = b.take_id();
                c.shift(Vec2::splat(24.0));
                st.sel.push(c.id);
                b.items.push(c);
            }
        }
        ("front", Some(Win::Item(_))) => {
            let picked: std::collections::HashSet<u64> = st.sel.iter().copied().collect();
            let (top, rest): (Vec<Item>, Vec<Item>) = b.items.drain(..).partition(|i| picked.contains(&i.id));
            b.items = rest;
            b.items.extend(top);
        }
        ("back", Some(Win::Item(_))) => {
            let picked: std::collections::HashSet<u64> = st.sel.iter().copied().collect();
            let (low, rest): (Vec<Item>, Vec<Item>) = b.items.drain(..).partition(|i| picked.contains(&i.id));
            b.items = low;
            b.items.extend(rest);
        }
        ("del", Some(Win::Item(_))) => {
            b.remove(&st.sel.clone());
            st.sel.clear();
            st.win = None;
        }
        ("del", Some(Win::Link(id))) => {
            b.links.retain(|l| l.id != id);
            st.sel_link = None;
            st.win = None;
        }
        ("reverse", Some(Win::Link(id))) => {
            if let Some(l) = b.links.iter_mut().find(|l| l.id == id) {
                std::mem::swap(&mut l.from, &mut l.to);
                std::mem::swap(&mut l.from_field, &mut l.to_field);
                std::mem::swap(&mut l.from_at, &mut l.to_at);
            }
        }
        _ => {}
    }
}

/// The properties' window: in the canvas' middle, over it, till closed.
fn props_window(app: &mut App, ui: &mut egui::Ui, b: &mut Board) {
    let Some(win) = app.board_ui.win else { return };
    let gone = match win {
        Win::Item(id) => b.item(id).is_none(),
        Win::Link(id) => !b.links.iter().any(|l| l.id == id),
    };
    if gone {
        app.board_ui.win = None;
        return;
    }
    let canvas: Rect = ui.ctx().data(|d| d.get_temp(egui::Id::new("board-canvas"))).unwrap_or(ui.max_rect());
    let mut shown = true;
    let mut done = false;
    egui::Window::new(t("Свойства", "Properties"))
        .id(egui::Id::new("board-props-win"))
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .default_height(canvas.height() * 0.7)
        .pivot(Align2::CENTER_CENTER)
        .default_pos(canvas.center())
        .open(&mut shown)
        .show(ui.ctx(), |ui| {
            egui::ScrollArea::vertical().id_salt("board-props").max_height(canvas.height() * 0.75).show(ui, |ui| props(app, ui, b, win));
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button(t("Готово", "Done")).clicked() {
                    done = true;
                }
                ui.label(RichText::new(t("Esc — закрыть", "Esc: close")).small().weak());
            });
        });
    let esc = ui.ctx().memory(|m| m.focused().is_none()) && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if !shown || done || esc {
        app.board_ui.win = None;
    }
}

fn part_mut(it: &mut Item, k: usize, j: usize) -> Option<&mut Part> {
    match &mut it.kind {
        Kind::Notebook { snap, .. } => snap.parts.get_mut(j),
        Kind::Workspace { tabs, .. } => tabs.get_mut(k)?.parts.get_mut(j),
        _ => None,
    }
}

fn finish(open: &mut board::Open, view: View) {
    open.board.pan = [view.pan.x, view.pan.y];
    open.board.zoom = view.zoom;
}

/// A frame or an entity from a drawn rect (a click: the usual size).
fn make(b: &mut Board, st: &mut State, r: Rect, at: Pos2) -> u64 {
    let small = r.width() < 12.0 && r.height() < 12.0;
    let id = match st.tool {
        Tool::Entity => {
            let r = if small { Rect::from_min_size(at, Vec2::new(200.0, 80.0)) } else { r };
            let n = b.items.iter().filter(|i| matches!(i.kind, Kind::Entity { .. })).count() + 1;
            b.add(r, st.color, Kind::Entity { name: format!("{}{n}", t("таблица_", "table_")), fields: vec![Field { name: "id".into(), ty: "bigint".into(), key: true, note: String::new() }], note: String::new() })
        }
        tool => {
            let shape = match tool {
                Tool::Ellipse => Shape::Ellipse,
                Tool::Diamond => Shape::Diamond,
                _ => Shape::Rect,
            };
            let r = if small { Rect::from_min_size(at, if shape == Shape::Diamond { Vec2::new(160.0, 110.0) } else { Vec2::new(180.0, 90.0) }) } else { r };
            let id = b.add(r, st.color, Kind::Frame { shape, text: String::new(), fill: true });
            st.edit = Some(id);
            st.edit_fresh = 3;
            id
        }
    };
    if st.tool == Tool::Entity {
        st.focus_prop = 3;
        st.win = Some(Win::Item(id));
    }
    st.tool = Tool::Select;
    id
}

struct Colors {
    text: Color32,
    strong: Color32,
    weak: Color32,
    card: Color32,
}

/// A label on a way's piece from `a` to `z` (screen), on a card.
fn label_on(p: &egui::Painter, a: Pos2, z: Pos2, text: &str, zoom: f32, col: &Colors) {
    let g = p.layout_no_wrap(text.to_string(), FontId::proportional(12.0 * zoom.max(0.6)), col.text);
    let m = a + (z - a) / 2.0;
    let r = Rect::from_center_size(m, g.size() + Vec2::new(8.0, 4.0));
    p.rect_filled(r, 4.0, col.card);
    p.galley(r.min + Vec2::new(4.0, 2.0), g, col.text);
}

/// A key's links' colour picked: the usual ones, any other, its own
/// again. True: one was picked.
fn key_color_menu(ui: &mut egui::Ui, b: &mut Board, key: &str) -> bool {
    ui.label(RichText::new(format!("{} {key}", t("Цвет связей ключа", "The links' colour of the key"))).small());
    let now = b.key_color(key);
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 3.0;
        for c in board::KEY_COLORS {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
            ui.painter().circle_filled(r.center(), if now == *c { 8.0 } else { 6.5 }, rgb(*c));
            if now == *c {
                ui.painter().circle_stroke(r.center(), 8.5, Stroke::new(1.5, ui.visuals().strong_text_color()));
            }
            if resp.clicked() {
                picked = Some(*c);
            }
        }
        let mut own = now;
        if ui.color_edit_button_srgb(&mut own).on_hover_text(t("Свой цвет", "Your own colour")).changed() {
            picked = Some(own);
        }
    });
    if let Some(c) = picked {
        b.key_colors.insert(key.to_string(), c);
    }
    let reset = b.key_colors.contains_key(key) && ui.button(t("Цвет ключа по умолчанию", "The key's own colour")).clicked();
    if reset {
        b.key_colors.remove(key);
    }
    picked.is_some() && !ui.input(|i| i.pointer.any_down()) || reset
}

/// A field with a dot to press: a key's, or one with links by themselves.
fn has_dot(st: &State, it: &Item, f: usize) -> bool {
    st.dots.1.contains_key(&(it.id, f)) || it.pk_fields().contains(&f) || it.fk_fields().contains(&f)
}

/// Fields with links by themselves: their key's colour, and whether
/// their links are shown.
type Dots = std::collections::HashMap<(u64, usize), (Rgb, bool)>;

fn draw_item(p: &egui::Painter, ui: &egui::Ui, it: &mut Item, view: View, col: &Colors, editing: bool, sub: Option<(usize, usize)>, dots: &Dots, hl: Option<(u64, usize)>) {
    let z = view.zoom;
    let r = view.rect(it.rect());
    if !r.intersects(p.clip_rect()) && !matches!(it.kind, Kind::Text { .. }) {
        return;
    }
    let c = rgb(it.color);
    // (Far out, a few pixels wide: a block of its colour, no lines.)
    if r.width().min(r.height()) < 14.0 && !matches!(it.kind, Kind::Zone { .. } | Kind::Line { .. } | Kind::Stroke { .. } | Kind::Text { .. }) {
        p.rect_filled(r, 1.0, c.gamma_multiply(0.55));
        return;
    }
    let line = Stroke::new((1.5 * z).clamp(1.0, 3.0), c);
    let legible = 12.0 * z >= 5.0;
    let inside = it.inside();
    match &it.kind {
        Kind::Frame { shape, text, fill } => {
            let bg = if *fill { c.gamma_multiply(0.16) } else { Color32::TRANSPARENT };
            draw_shape(p, r, *shape, bg, line, z);
            if !editing && legible && !text.is_empty() {
                let inner = if matches!(shape, Shape::Rect | Shape::Note | Shape::Pill) { r.shrink(8.0 * z) } else { r.shrink2(r.size() * 0.18) };
                let g = p.layout(text.clone(), FontId::proportional(14.0 * z), col.strong, inner.width().max(10.0));
                p.with_clip_rect(r.intersect(p.clip_rect())).galley(Pos2::new(inner.center().x - g.size().x / 2.0, inner.center().y - g.size().y / 2.0), g, col.strong);
            }
        }
        Kind::Text { text, size } => {
            let g = p.layout_no_wrap(if text.is_empty() { " ".into() } else { text.clone() }, FontId::proportional(size * z), c.lerp_to_gamma(col.strong, 0.3));
            let sz = g.size() / z;
            if !editing {
                p.galley(r.min, g, col.strong);
            }
            it.rect[2] = sz.x.max(20.0);
            it.rect[3] = sz.y.max(*size);
        }
        Kind::Stroke { points, width } => {
            let pts: Vec<Pos2> = points.iter().map(|q| view.s(Pos2::new(q[0], q[1]))).collect();
            p.add(egui::Shape::line(pts, Stroke::new(width * z, c)));
        }
        Kind::Line { a, b, style, label } => {
            let (pa, pb) = (view.s(Pos2::new(a[0], a[1])), view.s(Pos2::new(b[0], b[1])));
            styled_line(p, &[pa, pb], Stroke::new((style.width * z).clamp(1.0, 8.0), c), style, z);
            if !label.is_empty() && legible {
                label_on(p, pa, pb, label, z, col);
            }
        }
        Kind::Zone { title, pattern: pat } => {
            p.rect_filled(r, 10.0 * z, c.gamma_multiply(0.07));
            pattern(&p.with_clip_rect(r.shrink(2.0).intersect(p.clip_rect())), r, *pat, c.gamma_multiply(0.22), z);
            p.rect_stroke(r, 10.0 * z, Stroke::new(1.2, c.gamma_multiply(0.55)), egui::StrokeKind::Middle);
            if legible && !title.is_empty() {
                p.text(r.min + Vec2::new(12.0 * z, HEAD_H * z / 2.0), Align2::LEFT_CENTER, title, FontId::proportional(15.0 * z), c);
            }
        }
        Kind::Entity { name, note, .. } => {
            table_card(p, r, z, c, name, None, &table_rows(it, dots, hl), note, col);
        }
        Kind::Object { name, obj, cols, note, .. } => {
            let rows = if cols.is_empty() { vec![CardRow::plain(t("колонки — после подключения", "columns: once connected"), "")] } else { table_rows(it, dots, hl) };
            table_card(p, r, z, c, name, Some(*obj), &rows, note, col);
        }
        Kind::Notebook { snap, note } => {
            if snap.alone() {
                draw_part(p, ui, view.rect(inside.parts[0].2), z, c, &snap.parts[0], Some(&snap.title), col, sub.is_some());
                note_text(p, r, z, note, col.weak);
                return;
            }
            frame_head(p, r, z, c, &snap.title, if snap.parts.iter().any(|x| x.cell > 0) { crate::icons::Ic::Notebook } else { crate::icons::Ic::File }, col);
            let clip = p.with_clip_rect(r.intersect(p.clip_rect()));
            for (_, j, pr) in &inside.parts {
                draw_part(&clip, ui, view.rect(*pr), z, c, &snap.parts[*j], None, col, sub == Some((0, *j)));
            }
            if snap.parts.is_empty() && legible {
                clip.text(r.min + Vec2::new(PAD, HEAD_H + PAD) * z, Align2::LEFT_TOP, t("пусто", "empty"), FontId::proportional(12.0 * z), col.weak);
            }
            note_text(&clip, r, z, note, col.weak);
        }
        Kind::Workspace { name, tabs, note, .. } => {
            p.rect_filled(r, 12.0 * z, c.gamma_multiply(0.06));
            p.rect_stroke(r, 12.0 * z, Stroke::new((2.0 * z).clamp(1.0, 3.0), c), egui::StrokeKind::Middle);
            let head = Rect::from_min_size(r.min, Vec2::new(r.width(), HEAD_H * z));
            let round = (12.0 * z).min(255.0) as u8;
            p.rect_filled(head, egui::CornerRadius { nw: round, ne: round, sw: 0, se: 0 }, c.gamma_multiply(0.85));
            if legible {
                p.text(Pos2::new(head.left() + 12.0 * z, head.center().y), Align2::LEFT_CENTER, format!("▦ {name}"), FontId::proportional(14.0 * z), Color32::WHITE);
            }
            let clip = p.with_clip_rect(r.intersect(p.clip_rect()));
            for (k, sr) in &inside.subs {
                let s = view.rect(*sr);
                clip.rect_filled(s, 8.0 * z, col.card);
                clip.rect_stroke(s, 8.0 * z, Stroke::new(1.0, c.gamma_multiply(0.6)), egui::StrokeKind::Middle);
                if legible {
                    let mark = if tabs[*k].parts.iter().any(|x| x.cell > 0) || tabs[*k].parts.iter().any(|x| matches!(x.what, What::Note)) { "📓" } else { "📜" };
                    clip.with_clip_rect(s.intersect(clip.clip_rect())).text(s.min + Vec2::new(10.0 * z, SUB_HEAD * z / 2.0), Align2::LEFT_CENTER, format!("{mark} {}", tabs[*k].title), FontId::proportional(13.0 * z), col.strong);
                    if tabs[*k].parts.is_empty() {
                        clip.text(s.min + Vec2::new(PAD, SUB_HEAD + PAD) * z, Align2::LEFT_TOP, t("пусто", "empty"), FontId::proportional(12.0 * z), col.weak);
                    }
                }
            }
            for (k, j, pr) in &inside.parts {
                draw_part(&clip, ui, view.rect(*pr), z, c, &tabs[*k].parts[*j], None, col, sub == Some((*k, *j)));
            }
            note_text(&clip, r, z, note, col.weak);
        }
    }
}

/// A notebook's frame: a card with a coloured head (an icon, the title).
#[allow(clippy::too_many_arguments)]
fn frame_head(p: &egui::Painter, r: Rect, z: f32, c: Color32, title: &str, icon: crate::icons::Ic, col: &Colors) {
    p.rect_filled(r, 8.0 * z, col.card);
    p.rect_stroke(r, 8.0 * z, Stroke::new((1.5 * z).clamp(1.0, 3.0), c), egui::StrokeKind::Middle);
    let head = Rect::from_min_size(r.min, Vec2::new(r.width(), HEAD_H * z));
    let round = (8.0 * z).min(255.0) as u8;
    p.rect_filled(head, egui::CornerRadius { nw: round, ne: round, sw: 0, se: 0 }, c.gamma_multiply(0.85));
    if 12.0 * z >= 5.0 {
        let ic = Rect::from_center_size(Pos2::new(head.left() + 14.0 * z, head.center().y), Vec2::splat(16.0 * z));
        if !crate::icons::paint_on(p, ic, icon, 15.0 * z, Color32::WHITE) {
            p.text(ic.center(), Align2::CENTER_CENTER, "📓", FontId::proportional(13.0 * z), Color32::WHITE);
        }
        p.with_clip_rect(head.intersect(p.clip_rect())).text(Pos2::new(head.left() + 26.0 * z, head.center().y), Align2::LEFT_CENTER, title, FontId::proportional(13.5 * z), Color32::WHITE);
    }
}

/// A row of a table's card.
#[derive(Clone, Debug, Default)]
struct CardRow {
    name: String,
    ty: String,
    /// The primary key's; a foreign key's.
    key: bool,
    fk: bool,
    /// A hidden field shown under the open tail.
    dim: bool,
    /// The tail itself.
    tail: bool,
    /// Its links' key colour, and whether they're shown (its dot).
    link: Option<(Color32, bool)>,
    /// Its links lit (the field clicked).
    lit: bool,
}

impl CardRow {
    fn plain(name: &str, ty: &str) -> Self {
        Self { name: name.to_string(), ty: ty.to_string(), ..Default::default() }
    }
}

/// Columns as a table's rows, the ones past the most shown counted.
fn rows_of(cols: &[(String, String)]) -> Vec<CardRow> {
    let mut v: Vec<CardRow> = cols.iter().take(MAX_ROWS).map(|(n, ty)| CardRow::plain(n, ty)).collect();
    if cols.len() > MAX_ROWS {
        v.push(CardRow::plain(&format!("… {} {}", t("ещё", "more"), cols.len() - MAX_ROWS), ""));
    }
    v
}

/// A table item's rows as its fold says: keys marked, the hidden ones
/// under the tail.
fn table_rows(it: &Item, dots: &Dots, hl: Option<(u64, usize)>) -> Vec<CardRow> {
    let (pk, fk) = (it.pk_fields(), it.fk_fields());
    let fields: Vec<(String, String)> = match &it.kind {
        Kind::Entity { fields, .. } => fields.iter().map(|f| (f.name.clone(), f.ty.clone())).collect(),
        Kind::Object { cols, .. } => cols.clone(),
        _ => Vec::new(),
    };
    it.rows()
        .into_iter()
        .map(|r| match r {
            Row::Field(f) => {
                let (n, ty) = fields.get(f).cloned().unwrap_or_default();
                let dim = it.fold.hidden.contains(&n);
                let link = dots.get(&(it.id, f)).map(|(c, on)| (rgb(*c), *on));
                CardRow { name: n, ty, key: pk.contains(&f), fk: fk.contains(&f), dim, tail: false, link, lit: hl == Some((it.id, f)) }
            }
            Row::Tail(n) => {
                let what = if it.fold.open { format!("▾ {}", t("свернуть", "fold")) } else { if crate::i18n::is_ru() { format!("▸ ещё {n} {}", fields_word(n)) } else { format!("▸ {n} more {}", fields_word(n)) } };
                CardRow { name: what, tail: true, ..Default::default() }
            }
        })
        .collect()
}

/// "поле / поля / полей" for `n`.
fn fields_word(n: usize) -> &'static str {
    if !crate::i18n::is_ru() {
        return if n == 1 { "field" } else { "fields" };
    }
    match (n % 10, n % 100) {
        (1, k) if k != 11 => "поле",
        (2..=4, k) if !(12..=14).contains(&k) => "поля",
        _ => "полей",
    }
}

/// Fields of a table that matter for its links: keys, foreign keys,
/// those a link (drawn or its own) ends at.
fn linked_fields(b: &Board, auto: &[AutoLink], id: u64) -> Vec<usize> {
    let Some(it) = b.item(id) else { return Vec::new() };
    let mut v = it.pk_fields();
    v.extend(it.fk_fields());
    for l in &b.links {
        if l.from == id && l.from_at == At::default() {
            v.extend(l.from_field);
        }
        if l.to == id && l.to_at == At::default() {
            v.extend(l.to_field);
        }
    }
    for a in auto {
        if a.from == id {
            v.extend(a.from_field);
        }
        if a.to == id {
            v.extend(a.to_field);
        }
    }
    v.sort_unstable();
    v.dedup();
    v
}

/// What a table's own link is: from which field to which, why.
fn auto_tip(b: &Board, a: &AutoLink) -> String {
    let end = |id: u64, f: Option<usize>| {
        let Some(it) = b.item(id) else { return String::new() };
        let table = it.table_name().map(|n| n.1).unwrap_or_default();
        match f.and_then(|f| it.field_names().and_then(|n| n.get(f).map(|s| s.to_string()))) {
            Some(n) => format!("{table}.{n}"),
            None => table,
        }
    };
    let why = if a.fk { format!("{} {}", t("внешний ключ", "foreign key"), a.name) } else { t("по именам полей — угадана", "by the fields' names: a guess").to_string() };
    format!("{} → {}\n{why}\n{}", end(a.from, a.from_field), end(a.to, a.to_field), t("Правый щелчок — скрыть или сделать обычной", "Right click: hide it or make it a usual one"))
}

/// A statement drawn in `r` (screen): a query's table; INSERT's scheme
/// (where from → into which); a change's (UPDATE → the table); a block's
/// code (folded: its first line); a markdown cell's text.
#[allow(clippy::too_many_arguments)]
fn draw_part(p: &egui::Painter, ui: &egui::Ui, r: Rect, z: f32, c: Color32, part: &Part, title: Option<&str>, col: &Colors, picked: bool) {
    let legible = 12.0 * z >= 5.0;
    let accent = ui.visuals().selection.stroke.color;
    match &part.what {
        What::Query { title: t0, cols } => {
            table_card(p, r, z, c, title.unwrap_or(t0), None, &rows_of(cols), "", col);
        }
        What::Insert { verb, target, cols, source, values } => {
            p.rect_filled(r, 8.0 * z, c.gamma_multiply(0.05));
            p.rect_stroke(r, 8.0 * z, Stroke::new(1.0, c.gamma_multiply(0.5)), egui::StrokeKind::Middle);
            if legible {
                p.text(r.min + Vec2::new(10.0 * z, SUB_HEAD * z / 2.0), Align2::LEFT_CENTER, format!("{verb} → {target}"), FontId::monospace(11.5 * z), col.strong);
            }
            let tables = scheme_tables(part, r, z);
            let (from, into) = (tables[0], tables[1]);
            let top = from.top();
            match source {
                Some((st, sc)) => table_card(p, from, z, c, st, None, &rows_of(sc), "", col),
                None => {
                    let n = format!("{values} {}", t("строк(и)", "row(s)"));
                    table_card(p, from, z, c, "VALUES", None, &[CardRow::plain(&n, "")], "", col);
                }
            }
            table_card(p, into, z, c, target, Some(ObjKind::Table), &rows_of(cols), "", col);
            let y = top + (HEAD_H / 2.0) * z;
            let (a, b) = (Pos2::new(from.right() + 4.0 * z, y), Pos2::new(into.left() - 4.0 * z, y));
            arrow(p, a, b, Stroke::new((1.8 * z).clamp(1.0, 3.0), c), (5.0 * z).clamp(3.0, 8.0));
            if legible {
                p.text(Pos2::new((a.x + b.x) / 2.0, y - 4.0 * z), Align2::CENTER_BOTTOM, verb.split(' ').next().unwrap_or(verb), FontId::proportional(10.5 * z), col.weak);
            }
        }
        What::Change { verb, target, cols } => {
            p.rect_filled(r, 8.0 * z, c.gamma_multiply(0.05));
            p.rect_stroke(r, 8.0 * z, Stroke::new(1.0, c.gamma_multiply(0.5)), egui::StrokeKind::Middle);
            if legible {
                p.text(r.min + Vec2::new(10.0 * z, SUB_HEAD * z / 2.0), Align2::LEFT_CENTER, format!("{verb} {target}"), FontId::monospace(11.5 * z), col.strong);
            }
            let tables = scheme_tables(part, r, z);
            let (bx, into) = (tables[0], tables[1]);
            p.rect_filled(bx, 6.0 * z, c.gamma_multiply(0.22));
            p.rect_stroke(bx, 6.0 * z, Stroke::new(1.2, c), egui::StrokeKind::Middle);
            if legible {
                p.text(bx.center(), Align2::CENTER_CENTER, verb, FontId::proportional(12.5 * z), col.strong);
            }
            table_card(p, into, z, c, target, Some(ObjKind::Table), &rows_of(cols), "", col);
            arrow(p, Pos2::new(bx.right() + 4.0 * z, bx.center().y), Pos2::new(into.left() - 4.0 * z, bx.center().y), Stroke::new((1.8 * z).clamp(1.0, 3.0), c), (5.0 * z).clamp(3.0, 8.0));
        }
        What::Code { title: t0 } => {
            card_with_head(p, r, z, c, title.unwrap_or(t0), col);
            if legible {
                let b = fold_button_screen(r, z);
                p.text(b.center(), Align2::CENTER_CENTER, if part.compact { "▸" } else { "▾" }, FontId::proportional(14.0 * z), Color32::WHITE);
                let n = part.sql.lines().count();
                let txt = if part.compact { format!("{}\n… {} {}", part.sql.lines().next().unwrap_or(""), n.saturating_sub(1), t("строк ещё — ▸ развернуть", "more lines — ▸ to unfold")) } else { part.sql.clone() };
                code_text(p, r, z, &txt, col);
            }
        }
        What::Other { title: t0 } => {
            card_with_head(p, r, z, c, t0, col);
            if legible {
                let txt: String = part.sql.lines().take(4).collect::<Vec<_>>().join("\n");
                code_text(p, r, z, &txt, col);
            }
        }
        What::Note => {
            p.vline(r.left(), r.y_range(), Stroke::new(2.0 * z.min(1.0), c.gamma_multiply(0.5)));
            if legible {
                // Headings (# …) bigger and brighter, the rest as text.
                let clip = p.with_clip_rect(r.intersect(p.clip_rect()));
                let mut y = r.top() + 4.0 * z;
                for line in part.sql.lines() {
                    let t = line.trim_start();
                    let level = t.chars().take_while(|c| *c == '#').count();
                    let (text, font, color) = if level > 0 && t[level..].starts_with(' ') {
                        (t[level..].trim().to_string(), FontId::proportional((15.5 - level as f32) * z), col.strong)
                    } else {
                        (line.to_string(), FontId::proportional(12.5 * z), col.text)
                    };
                    let g = clip.layout(text, font, color, r.width() - 12.0 * z);
                    let h = g.size().y.max(board::NOTE_LINE_H * z * 0.8);
                    clip.galley(Pos2::new(r.left() + 8.0 * z, y), g, color);
                    y += h;
                }
            }
        }
    }
    if picked {
        p.rect_stroke(r.expand(2.0), 6.0, Stroke::new(1.5, accent.gamma_multiply(0.8)), egui::StrokeKind::Middle);
    }
}

/// A scheme's tables on screen (the same places links end at).
fn scheme_tables(part: &Part, r: Rect, z: f32) -> Vec<Rect> {
    board::part_tables(part, Rect::from_min_size(Pos2::ZERO, r.size() / z)).into_iter().map(|(_, t, _)| Rect::from_min_size(r.min + t.min.to_vec2() * z, t.size() * z)).collect()
}

fn fold_button_screen(r: Rect, z: f32) -> Rect {
    Rect::from_min_max(Pos2::new(r.right() - 26.0 * z, r.top()), Pos2::new(r.right(), r.top() + HEAD_H * z))
}

fn card_with_head(p: &egui::Painter, r: Rect, z: f32, c: Color32, title: &str, col: &Colors) {
    p.rect_filled(r, 6.0 * z, col.card);
    p.rect_stroke(r, 6.0 * z, Stroke::new((1.4 * z).clamp(1.0, 2.5), c), egui::StrokeKind::Middle);
    let head = Rect::from_min_size(r.min, Vec2::new(r.width(), HEAD_H * z));
    let round = (6.0 * z).min(255.0) as u8;
    p.rect_filled(head, egui::CornerRadius { nw: round, ne: round, sw: 0, se: 0 }, c.gamma_multiply(0.85));
    if 12.0 * z >= 5.0 {
        p.with_clip_rect(Rect::from_min_max(head.min, Pos2::new(head.right() - 26.0 * z, head.bottom())).intersect(p.clip_rect())).text(Pos2::new(head.left() + 9.0 * z, head.center().y), Align2::LEFT_CENTER, title, FontId::monospace(11.5 * z), Color32::WHITE);
    }
}

fn code_text(p: &egui::Painter, r: Rect, z: f32, txt: &str, col: &Colors) {
    let g = p.layout_no_wrap(txt.to_string(), FontId::monospace(11.0 * z), col.text);
    let body = Rect::from_min_max(Pos2::new(r.left(), r.top() + HEAD_H * z), r.max);
    p.with_clip_rect(body.shrink(2.0).intersect(p.clip_rect())).galley(body.min + Vec2::new(9.0 * z, 5.0 * z), g, col.text);
    let _ = CODE_LINE_H;
}

/// A table's card: a coloured head (its icon and name), a row per field
/// (a key's dot, the name, the type), the note below.
#[allow(clippy::too_many_arguments)]
fn table_card(p: &egui::Painter, r: Rect, z: f32, c: Color32, name: &str, obj: Option<ObjKind>, rows: &[CardRow], note: &str, col: &Colors) {
    p.rect_filled(r, 6.0 * z, col.card);
    p.rect_stroke(r, 6.0 * z, Stroke::new((1.4 * z).clamp(1.0, 2.5), c), egui::StrokeKind::Middle);
    let head = Rect::from_min_size(r.min, Vec2::new(r.width(), HEAD_H * z));
    let round = (6.0 * z).min(255.0) as u8;
    p.rect_filled(head, egui::CornerRadius { nw: round, ne: round, sw: 0, se: 0 }, c.gamma_multiply(0.85));
    if 12.0 * z < 5.0 {
        return;
    }
    let mut x = head.left() + 9.0 * z;
    if let Some(k) = obj {
        let ic = Rect::from_center_size(Pos2::new(x + 6.0 * z, head.center().y), Vec2::splat(15.0 * z));
        if !crate::icons::paint_on(&p.with_clip_rect(r.intersect(p.clip_rect())), ic, crate::icons::Ic::of(k), 14.0 * z, Color32::WHITE) {
            p.text(ic.center(), Align2::CENTER_CENTER, k.icon(), FontId::proportional(12.0 * z), Color32::WHITE);
        }
        x += 18.0 * z;
    }
    let clip = p.with_clip_rect(r.intersect(p.clip_rect()));
    clip.text(Pos2::new(x, head.center().y), Align2::LEFT_CENTER, name, FontId::proportional(14.0 * z), Color32::WHITE);
    for (k, row) in rows.iter().enumerate() {
        let y = head.bottom() + ROW_H * z * (k as f32 + 0.5);
        if k > 0 {
            clip.hline(r.x_range().shrink(6.0 * z), y - ROW_H * z / 2.0, Stroke::new(0.5, col.weak.gamma_multiply(0.4)));
        }
        if row.tail {
            let band = Rect::from_center_size(Pos2::new(r.center().x, y), Vec2::new(r.width() - 4.0 * z, ROW_H * z - 2.0));
            clip.rect_filled(band, 3.0 * z, c.gamma_multiply(0.1));
            clip.text(Pos2::new(r.left() + 12.0 * z, y), Align2::LEFT_CENTER, &row.name, FontId::proportional(11.5 * z), col.weak);
            continue;
        }
        let dot = Pos2::new(r.left() + 10.0 * z, y);
        let (dc, on) = row.link.unwrap_or((c, true));
        if row.lit {
            let band = Rect::from_center_size(Pos2::new(r.center().x, y), Vec2::new(r.width() - 4.0 * z, ROW_H * z - 2.0));
            clip.rect_filled(band, 3.0 * z, dc.gamma_multiply(0.22));
        }
        if !on {
            // (Its links turned off: a hollow grey dot, struck through.)
            let g = col.weak;
            clip.circle_stroke(dot, 3.4 * z, Stroke::new((1.2 * z).clamp(0.8, 2.0), g));
            clip.line_segment([dot + Vec2::new(-4.0, 4.0) * z, dot + Vec2::new(4.0, -4.0) * z], Stroke::new((1.2 * z).clamp(0.8, 2.0), g));
        } else if row.key {
            clip.circle_filled(dot, 3.5 * z, dc);
        } else if row.fk || row.link.is_some() {
            clip.circle_stroke(dot, 3.2 * z, Stroke::new((1.3 * z).clamp(0.8, 2.0), dc));
        }
        let text_c = if row.dim { col.weak } else { col.text };
        let tw = if row.ty.is_empty() { 0.0 } else { clip.layout_no_wrap(row.ty.clone(), FontId::monospace(11.0 * z), col.weak).size().x + 12.0 * z };
        let name_clip = Rect::from_min_max(Pos2::new(r.left(), y - ROW_H * z / 2.0), Pos2::new(r.right() - tw, y + ROW_H * z / 2.0));
        clip.with_clip_rect(name_clip.intersect(clip.clip_rect())).text(Pos2::new(r.left() + 19.0 * z, y), Align2::LEFT_CENTER, &row.name, FontId::proportional(12.5 * z), text_c);
        if !row.ty.is_empty() {
            clip.text(Pos2::new(r.right() - 8.0 * z, y), Align2::RIGHT_CENTER, &row.ty, FontId::monospace(11.0 * z), col.weak.gamma_multiply(if row.dim { 0.7 } else { 1.0 }));
        }
    }
    note_text(&clip, r, z, note, col.weak);
}

/// An item's note at its bottom.
fn note_text(p: &egui::Painter, r: Rect, z: f32, note: &str, weak: Color32) {
    if note.trim().is_empty() || 12.0 * z < 5.0 {
        return;
    }
    let n = note.lines().count().max(1) as f32;
    let top = r.bottom() - (NOTE_LINE_H * n + 6.0) * z;
    p.hline(r.x_range().shrink(6.0 * z), top - 2.0 * z, Stroke::new(0.5, weak.gamma_multiply(0.5)));
    let g = p.layout(note.to_string(), FontId::proportional(12.0 * z), weak, r.width() - 16.0 * z);
    p.galley(Pos2::new(r.left() + 8.0 * z, top), g, weak);
}

fn open_object(app: &mut App, conn: &str, path: &[String], obj: ObjKind, name: &str) {
    let title = name.split('(').next().unwrap_or(name).to_string();
    match obj {
        ObjKind::Table | ObjKind::Job => app.open_object(conn, path.to_vec(), obj, title),
        k if k.has_source() => app.open_source_next(conn, path.to_vec(), k, title),
        _ => {}
    }
}

fn go_to_tab(app: &mut App, tab: &str) {
    match find_tab(app, tab).map(|(wi, ti, _)| (wi, ti)) {
        Some((wi, ti)) => {
            app.session.active = wi;
            app.session.workspaces[wi].active = ti;
            app.touch();
        }
        None => app.toast(t("Этой вкладки больше нет", "That tab is gone")),
    }
}

/// How a line or a link is drawn: dash, heads, width.
fn style_props(ui: &mut egui::Ui, s: &mut LineStyle) {
    ui.horizontal(|ui| {
        ui.radio_value(&mut s.dash, Dash::Solid, t("сплошная", "solid"));
        ui.radio_value(&mut s.dash, Dash::Dashed, t("пунктир", "dashed"));
        ui.radio_value(&mut s.dash, Dash::Dotted, t("точки", "dotted"));
    });
    ui.horizontal(|ui| {
        ui.checkbox(&mut s.start, t("стрелка в начале", "head at start"));
        ui.checkbox(&mut s.end, t("в конце", "at end"));
    });
    ui.horizontal(|ui| {
        ui.label(t("Толщина", "Width"));
        ui.add(egui::Slider::new(&mut s.width, 1.0..=8.0));
    });
}

/// A statement's script, read only, in code's font.
fn script_box(ui: &mut egui::Ui, sql: &str) {
    let mut s = sql;
    let rows = sql.lines().count().clamp(2, 18);
    ui.add(egui::TextEdit::multiline(&mut s).code_editor().desired_rows(rows).desired_width(f32::INFINITY));
}

fn part_kind_name(w: &What) -> String {
    match w {
        What::Query { title, cols } => format!("SELECT · {title} · {} {}", cols.len(), t("кол.", "cols")),
        What::Insert { verb, target, .. } => format!("{verb} → {target}"),
        What::Change { verb, target, .. } => format!("{verb} {target}"),
        What::Code { title } => title.clone(),
        What::Note => t("Заметка (markdown)", "Note (markdown)").to_string(),
        What::Other { title } => title.clone(),
    }
}

/// A notebook's or a workspace tab's statements: the picked one first,
/// open, then all of them folded.
fn parts_props(ui: &mut egui::Ui, parts: &mut [Part], picked: Option<usize>, salt: &str) {
    if let Some(j) = picked.filter(|j| *j < parts.len()) {
        let part = &mut parts[j];
        ui.label(RichText::new(part_kind_name(&part.what)).strong());
        if matches!(part.what, What::Code { .. }) {
            ui.checkbox(&mut part.compact, t("Компактно — только первая строка", "Compact: the first line only"));
        }
        script_box(ui, &part.sql);
        ui.add_space(6.0);
    }
    ui.label(RichText::new(format!("{} ({})", t("Скрипты", "Scripts"), parts.len())).small().weak());
    for (j, part) in parts.iter_mut().enumerate() {
        egui::CollapsingHeader::new(part_kind_name(&part.what)).id_salt((salt, j)).show(ui, |ui| {
            if matches!(part.what, What::Code { .. }) {
                ui.checkbox(&mut part.compact, t("Компактно", "Compact"));
            }
            script_box(ui, &part.sql);
        });
    }
}

/// A table's fields on its card: ticked ones shown, the rest folded into
/// its tail; its links by names on or off.
fn fold_props(ui: &mut egui::Ui, fold: &mut Fold, names: &[String], keep: &[usize]) {
    ui.add_space(6.0);
    ui.label(RichText::new(t("Поля на карточке", "Fields on the card")).strong());
    ui.label(RichText::new(t("Снятые с галки уходят в свёрнутый хвост карточки; щелчок по хвосту показывает их", "Unticked ones go into the card's folded tail; a click on the tail shows them")).small().weak());
    ui.horizontal(|ui| {
        if ui.small_button(t("Все", "All")).clicked() {
            fold.hidden.clear();
        }
        if ui.small_button(t("Только ключи и связи", "Only keys and links")).clicked() {
            fold.hidden = names.iter().enumerate().filter(|(k, n)| !keep.contains(k) && !n.is_empty()).map(|(_, n)| n.clone()).collect();
            fold.open = false;
        }
    });
    ui.horizontal_wrapped(|ui| {
        for n in names.iter().filter(|n| !n.is_empty()) {
            let mut on = !fold.hidden.contains(n);
            if ui.checkbox(&mut on, n.as_str()).changed() {
                if on {
                    fold.hidden.retain(|h| h != n);
                } else {
                    fold.hidden.push(n.clone());
                }
            }
        }
    });
    // (Names gone from the table: not kept hidden.)
    fold.hidden.retain(|h| names.contains(h));
    let mut by_names = !fold.no_auto;
    if ui.checkbox(&mut by_names, t("Связи по именам полей", "Links by fields' names")).on_hover_text(t("Угадывать связи этой таблицы по именам полей (ключ subs_id ↔ поле main_subs_id)", "Guess this table's links by fields' names (a key subs_id ↔ a field main_subs_id)")).changed() {
        fold.no_auto = !by_names;
    }
}

/// What's picked, set up: its text, colour, fields, note…
fn props(app: &mut App, ui: &mut egui::Ui, b: &mut Board, win: Win) {
    let st = &mut app.board_ui;
    if let Win::Link(lid) = win {
        let Some(l) = b.links.iter_mut().find(|l| l.id == lid) else {
            st.win = None;
            return;
        };
        ui.label(RichText::new(t("Связь", "Link")).strong());
        ui.label(t("Подпись", "Label"));
        ui.add(egui::TextEdit::singleline(&mut l.label).hint_text(t("например, 1 : N", "e.g. 1 : N")).desired_width(f32::INFINITY));
        style_props(ui, &mut l.style);
        if ui.button(t("Развернуть", "Reverse")).clicked() {
            std::mem::swap(&mut l.from, &mut l.to);
            std::mem::swap(&mut l.from_field, &mut l.to_field);
            std::mem::swap(&mut l.from_at, &mut l.to_at);
        }
        ui.add_space(6.0);
        if ui.add(crate::ui::tinted(t("Удалить связь", "Delete the link").into(), crate::ui::RED)).clicked() {
            b.links.retain(|x| x.id != lid);
            st.sel_link = None;
        }
        return;
    }
    let Win::Item(id) = win else { return };
    let Some(pos) = b.items.iter().position(|i| i.id == id) else {
        st.win = None;
        return;
    };
    // (Asked for a few frames: the click that opened it lets go meanwhile.)
    let focus = st.focus_prop > 0;
    st.focus_prop = st.focus_prop.saturating_sub(1);
    let sub = st.sub;
    let keep = linked_fields(b, &st.auto.1, id);
    let mut open_obj = None;
    let mut go_tab = None;
    let mut refresh = false;
    let mut refresh_obj = false;
    {
        let it = &mut b.items[pos];
        match &mut it.kind {
            Kind::Frame { shape, text, fill } => {
                ui.label(RichText::new(t("Фигура", "Shape")).strong());
                egui::ComboBox::from_id_salt("board-shape").selected_text(shape_name(*shape)).show_ui(ui, |ui| {
                    for s in Shape::ALL {
                        ui.selectable_value(shape, s, shape_name(s));
                    }
                });
                ui.checkbox(fill, t("С заливкой", "Filled"));
                ui.label(t("Текст", "Text"));
                let r = ui.add(egui::TextEdit::multiline(text).desired_rows(4).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
            }
            Kind::Text { text, size } => {
                ui.label(RichText::new(t("Текст", "Text")).strong());
                let r = ui.add(egui::TextEdit::multiline(text).desired_rows(4).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
                ui.horizontal(|ui| {
                    ui.label(t("Размер", "Size"));
                    ui.add(egui::Slider::new(size, 10.0..=64.0));
                });
            }
            Kind::Stroke { width, .. } => {
                ui.label(RichText::new(t("Линия кистью", "A brush line")).strong());
                ui.horizontal(|ui| {
                    ui.label(t("Толщина", "Width"));
                    ui.add(egui::Slider::new(width, 1.0..=24.0));
                });
            }
            Kind::Line { style, label, .. } => {
                ui.label(RichText::new(t("Линия", "Line")).strong());
                ui.label(RichText::new(t("Концы тянутся мышью", "Drag its ends with the mouse")).small().weak());
                ui.label(t("Подпись", "Label"));
                let r = ui.add(egui::TextEdit::singleline(label).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
                style_props(ui, style);
            }
            Kind::Zone { title, pattern: pat } => {
                ui.label(RichText::new(t("Зона", "Zone")).strong());
                ui.label(RichText::new(t("Фон под остальным: берётся за заголовок или край", "A background under the rest: grab it by its title or edge")).small().weak());
                let r = ui.add(egui::TextEdit::singleline(title).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
                egui::ComboBox::from_id_salt("board-pattern").selected_text(pattern_name(*pat)).show_ui(ui, |ui| {
                    for x in [Pattern::Plain, Pattern::Dots, Pattern::Grid, Pattern::Stripes] {
                        ui.selectable_value(pat, x, pattern_name(x));
                    }
                });
            }
            Kind::Entity { name, fields, note } => {
                ui.label(RichText::new(t("Таблица-сущность", "Table entity")).strong());
                let r = ui.add(egui::TextEdit::singleline(name).hint_text(t("имя", "name")).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
                ui.add_space(4.0);
                ui.label(RichText::new(t("Поля (● — ключ)", "Fields (● — a key)")).small().weak());
                let mut drop = None;
                let mut up = None;
                let full = ui.available_width();
                let h = ui.spacing().interact_size.y;
                for (k, f) in fields.iter_mut().enumerate() {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        ui.checkbox(&mut f.key, "").on_hover_text(t("Ключ", "Key"));
                        // Name and type share what the key and the buttons leave.
                        let rest = (full - 28.0 - 50.0 - 9.0).max(80.0);
                        ui.add_sized([rest * 0.58, h], egui::TextEdit::singleline(&mut f.name).hint_text(t("поле", "field")));
                        ui.add_sized([rest * 0.42, h], egui::TextEdit::singleline(&mut f.ty).hint_text(t("тип", "type")));
                        if k > 0 && ui.small_button("↑").on_hover_text(t("Выше", "Up")).clicked() {
                            up = Some(k);
                        }
                        if ui.small_button("✕").on_hover_text(t("Убрать поле", "Remove the field")).clicked() {
                            drop = Some(k);
                        }
                    });
                }
                if let Some(k) = up {
                    fields.swap(k, k - 1);
                }
                if let Some(k) = drop {
                    fields.remove(k);
                }
                if ui.button(format!("➕ {}", t("Поле", "Field"))).clicked() {
                    fields.push(Field::default());
                }
                // Links to fields follow their rows.
                if let Some(k) = drop {
                    for l in b.links.iter_mut() {
                        for (end, at, f) in [(l.from, l.from_at, &mut l.from_field), (l.to, l.to_at, &mut l.to_field)] {
                            if end == id && at == At::default() {
                                *f = match *f {
                                    Some(x) if x == k => None,
                                    Some(x) if x > k => Some(x - 1),
                                    o => o,
                                };
                            }
                        }
                    }
                } else if let Some(k) = up {
                    for l in b.links.iter_mut() {
                        for (end, at, f) in [(l.from, l.from_at, &mut l.from_field), (l.to, l.to_at, &mut l.to_field)] {
                            if end == id && at == At::default() {
                                *f = match *f {
                                    Some(x) if x == k => Some(k - 1),
                                    Some(x) if x == k - 1 => Some(k),
                                    o => o,
                                };
                            }
                        }
                    }
                }
                ui.add_space(4.0);
                ui.label(t("Описание", "Note"));
                ui.add(egui::TextEdit::multiline(note).desired_rows(3).desired_width(f32::INFINITY));
                let names: Vec<String> = fields.iter().map(|f| f.name.clone()).collect();
                fold_props(ui, &mut it.fold, &names, &keep);
            }
            Kind::Object { conn, path, obj, name, cols, note, keys, keys_seen } => {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(obj.icon()).weak());
                    ui.label(RichText::new(name.as_str()).strong());
                });
                let title = app.conns.list.iter().find(|s| s.id == *conn).map(|s| s.title()).unwrap_or_else(|| t("подключение удалено", "connection deleted").to_string());
                ui.label(RichText::new(format!("{title} · {}", path[..path.len().saturating_sub(1)].iter().filter(|p| !matches!(p.as_str(), "tables" | "views" | "functions" | "procedures" | "packages" | "matviews" | "dictionaries")).cloned().collect::<Vec<_>>().join("."))).small().weak());
                ui.horizontal(|ui| {
                    if ui.button(t("Открыть", "Open")).on_hover_text(t("Конструктор или код (двойной щелчок по карточке)", "The designer or the code (double-click the card)")).clicked() {
                        open_obj = Some((conn.clone(), path.clone(), *obj, name.clone()));
                    }
                    if ui.button(t("Обновить колонки", "Refresh columns")).clicked() {
                        cols.clear();
                        keys.clear();
                        *keys_seen = false;
                        refresh_obj = true;
                    }
                });
                ui.add_space(4.0);
                ui.label(t("Заметка", "Note"));
                let r = ui.add(egui::TextEdit::multiline(note).desired_rows(4).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
                // Its keys, as the database declares them.
                if !keys.is_empty() {
                    ui.add_space(4.0);
                    for c in keys.iter() {
                        let line = if c.is_fk() {
                            let to = if c.ref_schema.is_empty() { c.ref_table.clone() } else { format!("{}.{}", c.ref_schema, c.ref_table) };
                            format!("○ {} → {to} ({})  · {}", c.cols.join(", "), c.ref_cols.join(", "), c.name)
                        } else {
                            format!("● {}: {}", t("первичный ключ", "primary key"), c.cols.join(", "))
                        };
                        ui.label(RichText::new(line).small());
                    }
                }
                let names: Vec<String> = cols.iter().map(|c| c.0.clone()).collect();
                fold_props(ui, &mut it.fold, &names, &keep);
            }
            Kind::Notebook { snap, note } => {
                ui.label(RichText::new(snap.title.as_str()).strong());
                ui.horizontal(|ui| {
                    if ui.button(t("Открыть вкладку", "Open the tab")).on_hover_text(t("Двойной щелчок по элементу — то же", "Double-clicking the item does the same")).clicked() {
                        go_tab = Some(snap.tab.clone());
                    }
                    if ui.button(t("Обновить", "Refresh")).on_hover_text(t("Взять скрипт из вкладки, как он сейчас", "Take the script from the tab as it is now")).clicked() {
                        refresh = true;
                    }
                });
                ui.label(t("Заметка", "Note"));
                let r = ui.add(egui::TextEdit::multiline(note).desired_rows(3).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
                ui.add_space(6.0);
                parts_props(ui, &mut snap.parts, sub.map(|s| s.1), "nb-parts");
            }
            Kind::Workspace { name, tabs, note, .. } => {
                ui.label(RichText::new(format!("▦ {name}")).strong());
                if ui.button(t("Обновить", "Refresh")).on_hover_text(t("Взять вкладки пространства, как они сейчас", "Take the workspace's tabs as they are now")).clicked() {
                    refresh = true;
                }
                ui.label(t("Заметка", "Note"));
                let r = ui.add(egui::TextEdit::multiline(note).desired_rows(3).desired_width(f32::INFINITY));
                if focus && !r.has_focus() {
                    r.request_focus();
                }
                ui.add_space(6.0);
                match sub.and_then(|(k, j)| tabs.get_mut(k).map(|s| (s, j))) {
                    Some((snap, j)) => {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(snap.title.as_str()).strong());
                            if ui.small_button(t("к вкладке", "to the tab")).clicked() {
                                go_tab = Some(snap.tab.clone());
                            }
                        });
                        parts_props(ui, &mut snap.parts, Some(j), "ws-parts");
                    }
                    None => {
                        ui.label(RichText::new(t("Щёлкните скрипт внутри — здесь будет его текст", "Click a script inside: its text shows here")).small().weak());
                    }
                }
            }
        }
    }
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button(t("Наверх", "To front")).clicked() {
            let it = b.items.remove(pos);
            b.items.push(it);
        } else if ui.button(t("Вниз", "To back")).clicked() {
            let it = b.items.remove(pos);
            b.items.insert(0, it);
        }
    });
    if ui.add(crate::ui::tinted(t("Удалить", "Delete").into(), crate::ui::RED)).clicked() {
        b.remove(&[id]);
        app.board_ui.sel.clear();
    }
    if let Some((conn, path, obj, name)) = open_obj {
        open_object(app, &conn, &path, obj, &name);
    }
    if let Some(tab) = go_tab {
        go_to_tab(app, &tab);
    }
    if refresh_obj {
        if let Some(Kind::Object { conn, path, .. }) = b.item(id).map(|i| &i.kind) {
            let conn = conn.clone();
            let p = columns_path(app, &conn, path);
            app.tree.remove(&(conn.clone(), p.clone()));
            let ctx = app.ctx.clone();
            if app.ensure_live(&ctx, &conn, None) {
                app.request_children(&conn, p);
            }
        }
    }
    if refresh {
        refresh_item(app, b, id);
    }
}

/// A notebook's or a workspace's scripts taken anew from the tabs.
fn refresh_item(app: &mut App, b: &mut Board, id: u64) {
    let Some(kind) = b.item(id).map(|i| i.kind.clone()) else { return };
    match kind {
        Kind::Notebook { snap, .. } => match refreshed(app, &snap) {
            Some(new) => {
                if let Some(Kind::Notebook { snap, .. }) = b.item_mut(id).map(|i| &mut i.kind) {
                    *snap = new;
                }
            }
            None => app.toast(t("Этой вкладки больше нет", "That tab is gone")),
        },
        Kind::Workspace { ws, tabs, .. } => {
            let Some(w) = app.session.workspaces.iter().find(|w| w.id == ws) else {
                app.toast(t("Этого пространства больше нет", "That workspace is gone"));
                return;
            };
            let name = w.name.clone();
            let ids: Vec<String> = w.tabs.iter().filter(|tb| placeable(tb)).map(|tb| tb.id.clone()).collect();
            let new: Vec<Snap> = ids
                .iter()
                .filter_map(|tid| match tabs.iter().find(|s| s.tab == *tid) {
                    Some(old) => refreshed(app, old),
                    None => snap_of(app, tid, None),
                })
                .collect();
            if let Some(Kind::Workspace { tabs, name: n, .. }) = b.item_mut(id).map(|i| &mut i.kind) {
                *tabs = new;
                *n = name;
            }
        }
        _ => {}
    }
    app.board_ui.sub = None;
}

#[cfg(test)]
mod line_tests {
    use super::*;

    /// Lines cut to the screen: what's inside kept, in runs.
    #[test]
    fn lines_cut_to_the_screen() {
        let r = Rect::from_min_max(Pos2::ZERO, Pos2::new(100.0, 100.0));
        assert_eq!(clip_segment(Pos2::new(-50.0, 50.0), Pos2::new(150.0, 50.0), r), Some((Pos2::new(0.0, 50.0), Pos2::new(100.0, 50.0))));
        assert_eq!(clip_segment(Pos2::new(-50.0, -5.0), Pos2::new(150.0, -5.0), r), None);
        assert_eq!(clip_segment(Pos2::new(10.0, 10.0), Pos2::new(20.0, 30.0), r), Some((Pos2::new(10.0, 10.0), Pos2::new(20.0, 30.0))));
        // In, out, in again: two runs.
        let pts = [Pos2::new(50.0, 50.0), Pos2::new(50.0, 500.0), Pos2::new(80.0, 500.0), Pos2::new(80.0, 20.0)];
        let runs = visible_runs(&pts, r);
        assert_eq!(runs, vec![vec![Pos2::new(50.0, 50.0), Pos2::new(50.0, 100.0)], vec![Pos2::new(80.0, 100.0), Pos2::new(80.0, 20.0)]]);
        assert!(visible_runs(&[Pos2::new(500.0, 0.0), Pos2::new(600.0, 0.0)], r).is_empty());
    }
}
