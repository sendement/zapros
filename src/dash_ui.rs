//! A dashboard's tab: its tiles on the grid (moved by their heads,
//! sized by their corners, stacking like Tetris), each running its
//! source's SELECT on its interval and showing what it gave.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2};

use crate::app::{App, LogKind, ResultView};
use crate::chart::{self, Axis};
use crate::dash::{self, Chart, Dash, Tile};
use crate::i18n::t;

/// The dashboards' state on screen (one set for all).
#[derive(Default)]
pub struct State {
    drag: Option<Drag>,
    /// The tile whose settings window is open.
    pub win: Option<u64>,
    /// Why a tile couldn't run (by run key).
    pub errors: HashMap<String, String>,
    /// Runs going on: since when (by run key), for how long they took.
    started: HashMap<String, Instant>,
    /// The source picker open (for the tile in `win`), its filter.
    pick: bool,
    pick_filter: String,
}

/// A tab (or a cell) to close that a dashboard takes its query from:
/// asked first.
#[derive(Clone, Debug)]
pub enum CloseAsk {
    Tabs { wi: usize, ids: Vec<String> },
    Ws { id: String, ids: Vec<String> },
    Cell { tab: String, cell: String },
}

struct Drag {
    tile: u64,
    resize: bool,
    /// The tiles as they were when it began (each frame laid out anew
    /// from them).
    from: Vec<Tile>,
    /// Where in the tile it was taken (pixels from its corner).
    grab: Vec2,
    /// The place it would land (x, y, w, h).
    to: (i32, i32, i32, i32),
}

const AMBER: Color32 = Color32::from_rgb(232, 160, 40);

fn took_text(d: Duration) -> String {
    let s = d.as_secs_f64();
    if s < 60.0 {
        format!("{s:.1} {}", t("с", "s"))
    } else if s < 3600.0 {
        format!("{} {} {} {}", (s / 60.0) as u64, t("мин", "min"), (s % 60.0) as u64, t("с", "s"))
    } else {
        format!("{} {} {} {}", (s / 3600.0) as u64, t("ч", "h"), ((s % 3600.0) / 60.0) as u64, t("мин", "min"))
    }
}

/// A tile's session closed (it's gone).
fn drop_seat(app: &mut App, key: &str) {
    for l in app.live.values_mut() {
        if let Some(s) = l.seats.remove(key) {
            s.worker.abandon();
        }
    }
    app.dashes.took.remove(key);
    app.dashes.ran.remove(key);
}

/// Gaps between tiles (pixels).
const GAP: f32 = 8.0;

/// Intervals offered (seconds; 0: by hand).
const EVERY: [u32; 9] = [0, 5, 10, 30, 60, 300, 900, 1800, 3600];

fn every_text(s: u32) -> String {
    match s {
        0 => t("вручную", "by hand").to_string(),
        s if s < 60 => format!("{s} {}", t("с", "s")),
        s if s < 3600 => format!("{} {}", s / 60, t("мин", "min")),
        s => format!("{} {}", s / 3600, t("ч", "h")),
    }
}

/// A source's tab and cell as text, its connection; or why not.
fn source_query(app: &App, s: &dash::Source) -> Result<(String, String), String> {
    if s.tab.is_empty() {
        return Err(t("Выберите источник в настройках элемента", "Pick a source in the tile's settings").to_string());
    }
    let Some((wi, tb)) = app.session.workspaces.iter().enumerate().find_map(|(wi, ws)| ws.tabs.iter().find(|tb| tb.id == s.tab).map(|tb| (wi, tb))) else {
        return Err(t("Вкладки-источника больше нет", "The source tab is gone").to_string());
    };
    let text = match &s.cell {
        Some(c) => match tb.notebook.as_ref().and_then(|n| n.cells.iter().find(|x| x.id == *c)) {
            Some(cell) => cell.text.clone(),
            None => return Err(t("Ячейки-источника больше нет", "The source cell is gone").to_string()),
        },
        None => tb.full_text(),
    };
    let Some(conn) = app.tab_conn(&app.session.workspaces[wi], tb) else {
        return Err(t("У вкладки-источника нет подключения", "The source tab has no connection").to_string());
    };
    let d = app.dialect_of(Some(&conn));
    let sql = dash::one_select(&text, d)?;
    if !crate::sql::params::names(std::iter::once(sql.as_str()), d).is_empty() {
        return Err(t("В запросе дашборда не может быть параметров (:x, &x)", "A dashboard's query can't have parameters (:x, &x)").to_string());
    }
    Ok((sql, conn))
}

/// A source's name: its tab's title (and the cell's first line).
fn source_name(app: &App, s: &dash::Source) -> String {
    let Some(tb) = app.session.workspaces.iter().flat_map(|ws| ws.tabs.iter()).find(|tb| tb.id == s.tab) else { return String::new() };
    match &s.cell {
        Some(c) => {
            let line = tb.notebook.as_ref().and_then(|n| n.cells.iter().find(|x| x.id == *c)).map(|cell| first_line(&cell.text)).unwrap_or_default();
            format!("{} · {line}", tb.title)
        }
        None => tb.title.clone(),
    }
}

pub fn first_line(s: &str) -> String {
    let l = s.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("--")).unwrap_or("");
    let mut v: String = l.chars().take(48).collect();
    if l.chars().count() > 48 {
        v.push('…');
    }
    v
}

/// A tab's (or a cell's) query put on a dashboard as a new tile (None: a
/// new dashboard), that dashboard opened and the tile run.
pub fn put_source(app: &mut App, dash: Option<String>, src: dash::Source) {
    let id = match dash {
        Some(id) => {
            app.open_dash(&id);
            id
        }
        None => app.new_dash(),
    };
    let Some(d) = app.dashes.get(&id) else { return };
    let w = (d.cols / 2).max(2);
    let tid = d.add(Tile { w, h: 4, source: src, ..Default::default() });
    let tile = d.tile(tid).cloned().unwrap_or_default();
    let _ = dash::save(d);
    run_tile(app, &id, &tile);
}

/// A tile run now (its source checked first).
fn run_tile(app: &mut App, dash_id: &str, tile: &Tile) {
    let key = dash::key(dash_id, tile.id);
    app.dashes.ran.insert(key.clone(), Instant::now());
    match source_query(app, &tile.source) {
        Ok((sql, conn)) => {
            app.dash_ui.errors.remove(&key);
            app.dash_ui.started.insert(key.clone(), Instant::now());
            let ctx = app.ctx.clone();
            app.dispatch(&ctx, key, vec![crate::db::Stmt { sql, at: 0 }], &conn);
        }
        Err(e) => {
            app.dash_ui.errors.insert(key, e);
        }
    }
}

fn running(app: &App, key: &str) -> bool {
    app.rt.get(key).is_some_and(|r| r.run.is_some())
}

/// What a tile's last run gave: its rows, or its error.
fn outcome<'a>(app: &'a App, key: &str) -> Option<Result<&'a ResultView, String>> {
    if let Some(e) = app.dash_ui.errors.get(key) {
        return Some(Err(e.clone()));
    }
    let rt = app.rt.get(key)?;
    if rt.run.is_none() {
        if let Some(l) = rt.log.iter().rev().find(|l| l.kind == LogKind::Error) {
            if rt.results.is_empty() {
                return Some(Err(l.text.clone()));
            }
        }
    }
    rt.results.last().map(Ok)
}

pub fn show(app: &mut App, ui: &mut egui::Ui, id: &str) {
    let Some(mut d) = app.dashes.get(id).map(std::mem::take) else {
        ui.label(t("Дашборд не найден", "The dashboard isn't there"));
        return;
    };
    let before = d.clone();
    toolbar(app, ui, &mut d);
    ui.add_space(4.0);
    // Tiles due run (on opening, then each on its interval).
    let now = Instant::now();
    let mut next: Option<Duration> = None;
    for tile in d.tiles.clone() {
        let key = dash::key(&d.id, tile.id);
        // Ended: how long it took.
        if !running(app, &key) {
            if let Some(at) = app.dash_ui.started.remove(&key) {
                app.dashes.took.insert(key.clone(), now.duration_since(at));
            }
        }
        if running(app, &key) || tile.source.tab.is_empty() && !app.dash_ui.errors.contains_key(&key) {
            if tile.source.tab.is_empty() {
                app.dash_ui.errors.insert(key, t("Выберите источник в настройках элемента", "Pick a source in the tile's settings").to_string());
            }
            continue;
        }
        // (The AI's query not looked at yet: waits for the user.)
        if tile.held {
            continue;
        }
        let due = match app.dashes.ran.get(&key) {
            None => true,
            Some(_) if tile.every == 0 => false,
            Some(at) => now.duration_since(*at) >= Duration::from_secs(tile.every as u64),
        };
        if due {
            run_tile(app, &d.id, &tile);
        }
        if tile.every > 0 {
            let left = Duration::from_secs(tile.every as u64).saturating_sub(app.dashes.ran.get(&key).map_or(Duration::ZERO, |at| now.duration_since(*at)));
            next = Some(next.map_or(left, |n| n.min(left)));
        }
    }
    if let Some(n) = next {
        ui.ctx().request_repaint_after(n.max(Duration::from_millis(200)));
    }
    egui::ScrollArea::vertical().id_salt(("dash", id)).auto_shrink([false, false]).show(ui, |ui| {
        grid(app, ui, &mut d);
    });
    settings_window(app, ui.ctx(), &mut d);
    if d != before {
        let _ = dash::save(&d);
        if d.name != before.name {
            app.dashes.list = dash::list();
        }
        let sources = |x: &Dash| x.tiles.iter().map(|t| t.source.clone()).collect::<Vec<_>>();
        let reindex = sources(&d) != sources(&before);
        app.dashes.open.insert(id.to_string(), d);
        if reindex {
            app.dashes.reindex();
        }
        return;
    }
    app.dashes.open.insert(id.to_string(), d);
}

fn toolbar(app: &mut App, ui: &mut egui::Ui, d: &mut Dash) {
    ui.horizontal(|ui| {
        if ui.button(format!("➕ {}", t("Элемент", "Tile"))).on_hover_text(t("Новый элемент: источник, вид графика, интервал — в его настройках", "A new tile: its source, chart and interval in its settings")).clicked() {
            let id = d.add(Tile { w: (d.cols / 3).max(2), h: 3, ..Default::default() });
            app.dash_ui.win = Some(id);
        }
        let any_running = d.tiles.iter().any(|tl| running(app, &dash::key(&d.id, tl.id)));
        if ui.add_enabled(!d.tiles.is_empty() && !any_running, egui::Button::new(format!("⟳ {}", t("Обновить всё", "Refresh all")))).clicked() {
            for tile in &mut d.tiles {
                tile.held = false;
            }
            for tile in d.tiles.clone() {
                run_tile(app, &d.id, &tile);
            }
        }
        if any_running {
            ui.spinner();
        }
        ui.separator();
        ui.label(t("Сетка:", "Grid:"));
        let mut cols = d.cols;
        if ui.add(egui::DragValue::new(&mut cols).range(2..=48).suffix(t(" столбцов", " columns"))).on_hover_text(t("Сколько клеток в ширину", "How many cells across")).changed() {
            d.set_cols(cols);
        }
        ui.add(egui::DragValue::new(&mut d.cell).range(24.0..=240.0).speed(1.0).suffix(t(" пикс. ряд", " px a row"))).on_hover_text(t("Высота клетки", "A cell's height"));
    });
}

/// The grid and its tiles.
fn grid(app: &mut App, ui: &mut egui::Ui, d: &mut Dash) {
    let width = ui.available_width();
    let cw = width / d.cols.max(1) as f32;
    let rh = d.cell;
    let dragging = app.dash_ui.drag.is_some();
    // (Room for the rows there are, and one or more to drop into.)
    let rows = d.rows() + if dragging { 6 } else { 1 };
    let height = (rows as f32 * rh).max(ui.available_height());
    let (area, bg) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    let o = area.min;
    // (Where the grid is, for tests: origin, a column's width, a row's height.)
    ui.ctx().data_mut(|dd| dd.insert_temp(egui::Id::new("dash-grid"), (o, cw, rh)));
    let cell_rect = |x: i32, y: i32, w: i32, h: i32| Rect::from_min_size(o + Vec2::new(x as f32 * cw, y as f32 * rh), Vec2::new(w as f32 * cw, h as f32 * rh)).shrink(GAP / 2.0);
    let p = ui.painter_at(area);
    let v = ui.visuals().clone();
    // The grid shows while a tile is moved or sized.
    if dragging {
        let c = v.weak_text_color().gamma_multiply(0.35);
        for y in 0..=rows {
            for x in 0..=d.cols {
                p.circle_filled(o + Vec2::new(x as f32 * cw, y as f32 * rh), 1.2, c);
            }
        }
    }
    if d.tiles.is_empty() {
        p.text(area.center_top() + Vec2::new(0.0, 80.0), Align2::CENTER_CENTER, t("Пусто. «➕ Элемент» — добавить график, число или таблицу из вкладки или ячейки ноутбука", "Empty. \"➕ Tile\" adds a chart, a number or a table from a tab or a notebook cell"), FontId::proportional(14.0), v.weak_text_color());
    }
    let _ = bg;
    // A drag going on: the tiles laid out as if it landed where it is.
    let pointer = ui.input(|i| i.pointer.interact_pos());
    if let (Some(dr), Some(pp)) = (app.dash_ui.drag.as_mut(), pointer) {
        let t0 = dr.from.iter().find(|x| x.id == dr.tile).cloned().unwrap_or_default();
        let to = if dr.resize {
            let br = pp - o;
            let w = ((br.x / cw).round() as i32 - t0.x).clamp(dash::MIN_W, (d.cols - t0.x).max(dash::MIN_W));
            let h = ((br.y / rh).round() as i32 - t0.y).max(dash::MIN_H);
            (t0.x, t0.y, w, h)
        } else {
            let tl = pp - dr.grab - o;
            ((tl.x / cw).round() as i32, (tl.y / rh).round() as i32, t0.w, t0.h)
        };
        if to != dr.to {
            dr.to = to;
            d.tiles = dr.from.clone();
            d.place(dr.tile, to.0, to.1, to.2, to.3);
        }
    }
    let dragged = app.dash_ui.drag.as_ref().map(|dr| dr.tile);
    let mut start: Option<Drag> = None;
    let mut open_win = None;
    let mut refresh = None;
    let mut remove = None;
    for k in 0..d.tiles.len() {
        let tile = d.tiles[k].clone();
        let r = cell_rect(tile.x, tile.y, tile.w, tile.h);
        let key = dash::key(&d.id, tile.id);
        // The landing place under the one held: a shadow.
        if dragged == Some(tile.id) {
            p.rect_filled(r, 8.0, v.selection.bg_fill.gamma_multiply(0.25));
            p.rect_stroke(r, 8.0, Stroke::new(1.5, v.selection.stroke.color), egui::StrokeKind::Middle);
        }
        // The card (the held one drawn at the pointer, over the rest).
        let shown = match (dragged == Some(tile.id), app.dash_ui.drag.as_ref(), pointer) {
            (true, Some(dr), Some(pp)) if !dr.resize => Rect::from_min_size(pp - dr.grab, r.size()),
            (true, Some(_), Some(pp)) if r.contains(pp) || true => Rect::from_min_max(r.min, pp.max(r.min + Vec2::splat(40.0))),
            _ => r,
        };
        let layer = if dragged == Some(tile.id) { egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("dash-held")) } else { ui.layer_id() };
        let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(shown).layer_id(layer).id_salt(("tile", tile.id)));
        cui.set_clip_rect(shown.intersect(ui.clip_rect()).expand(if dragged == Some(tile.id) { 4000.0 } else { 0.0 }));
        let cp = cui.painter().clone();
        cp.rect_filled(shown, 8.0, crate::ui::card(&v));
        cp.rect_stroke(shown, 8.0, Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color), egui::StrokeKind::Inside);
        // Head: its title (dragged by), refresh and settings.
        let head = Rect::from_min_size(shown.min, Vec2::new(shown.width(), 26.0));
        let title = if tile.title.is_empty() { source_name(app, &tile.source) } else { tile.title.clone() };
        let title = if title.is_empty() { t("Новый элемент", "A new tile").to_string() } else { title };
        let head_resp = cui.interact(head, egui::Id::new(("tile-head", tile.id)), Sense::click_and_drag());
        if head_resp.hovered() && dragged.is_none() {
            cui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        let btn = |cui: &mut egui::Ui, at: Rect, glyph: &str, tip: &str, salt: (&str, u64)| -> bool {
            let r = cui.interact(at, egui::Id::new(salt), Sense::click());
            if r.hovered() {
                cui.painter().rect_filled(at, 4.0, v.widgets.hovered.weak_bg_fill);
            }
            cui.painter().text(at.center(), Align2::CENTER_CENTER, glyph, FontId::proportional(13.0), v.text_color());
            r.on_hover_text(tip).clicked()
        };
        let gear = Rect::from_min_size(Pos2::new(head.right() - 26.0, head.top() + 3.0), Vec2::splat(20.0));
        let again = gear.translate(Vec2::new(-22.0, 0.0));
        let busy = running(app, &key);
        let took = app.dashes.took.get(&key).copied().unwrap_or_default().max(app.dash_ui.started.get(&key).filter(|_| busy).map_or(Duration::ZERO, |at| at.elapsed()));
        let slow = tile.every > 0 && took > Duration::from_secs(tile.every as u64);
        if btn(&mut cui, gear, "⚙", t("Настройки элемента", "The tile's settings"), ("tile-gear", tile.id)) {
            open_win = Some(tile.id);
        }
        if busy {
            egui::Spinner::new().size(13.0).paint_at(&cui, again.shrink(2.0));
        } else if btn(&mut cui, again, "⟳", t("Обновить", "Refresh"), ("tile-again", tile.id)) {
            refresh = Some(tile.id);
        }
        let title_clip = Rect::from_min_max(head.min, Pos2::new(again.left() - if slow { 26.0 } else { 4.0 }, head.bottom()));
        cp.with_clip_rect(title_clip.intersect(cp.clip_rect())).text(head.left_center() + Vec2::new(10.0, 1.0), Align2::LEFT_CENTER, &title, FontId::proportional(13.0), v.strong_text_color());
        // Slower than its interval: the next waits for it, and it says so.
        let mut badge_left = again.left();
        if slow {
            let at = again.translate(Vec2::new(-22.0, 0.0));
            badge_left = at.left();
            let r = cui.interact(at, egui::Id::new(("tile-slow", tile.id)), Sense::hover());
            cp.text(at.center(), Align2::CENTER_CENTER, "⚠", FontId::proportional(13.0), AMBER);
            r.on_hover_text(format!(
                "{} {} {} {}. {}",
                t("Запрос выполняется", "The query takes"),
                took_text(took),
                t("при интервале", "with an interval of"),
                every_text(tile.every),
                t("Обновления не копятся: следующее начнётся только после окончания текущего. Увеличьте интервал или ускорьте запрос.", "Refreshes don't pile up: the next starts only once this one ends. Make the interval longer or the query faster.")
            ));
            cp.rect_stroke(shown, 8.0, Stroke::new(1.0, AMBER.gamma_multiply(0.7)), egui::StrokeKind::Inside);
        }
        if tile.every > 0 {
            let when = every_text(tile.every);
            let g = cp.layout_no_wrap(format!("⏱ {when}"), FontId::proportional(10.5), if slow { AMBER } else { v.weak_text_color() });
            if g.size().x + 120.0 < head.width() {
                cp.galley(Pos2::new(badge_left - g.size().x - 6.0, head.center().y - g.size().y / 2.0), g, if slow { AMBER } else { v.weak_text_color() });
            }
        }
        if head_resp.drag_started() {
            if let Some(pp) = head_resp.interact_pointer_pos() {
                start = Some(Drag { tile: tile.id, resize: false, from: d.tiles.clone(), grab: pp - r.min, to: (tile.x, tile.y, tile.w, tile.h) });
            }
        }
        if head_resp.double_clicked() {
            open_win = Some(tile.id);
        }
        head_resp.context_menu(|ui| {
            if ui.button(t("Настройки…", "Settings…")).clicked() {
                open_win = Some(tile.id);
                ui.close();
            }
            if ui.button(t("Обновить", "Refresh")).clicked() {
                refresh = Some(tile.id);
                ui.close();
            }
            ui.separator();
            if ui.add(crate::ui::tinted(t("Убрать элемент", "Remove the tile").into(), crate::ui::RED)).clicked() {
                remove = Some(tile.id);
                ui.close();
            }
        });
        // The body: what it shows.
        let body = Rect::from_min_max(Pos2::new(shown.left() + 8.0, head.bottom() + 2.0), shown.max - Vec2::new(8.0, 8.0));
        if body.height() > 8.0 && body.width() > 8.0 {
            let mut bui = cui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(("tile-body", tile.id)));
            bui.set_clip_rect(body.intersect(cui.clip_rect()));
            match outcome(app, &key).filter(|_| !tile.held) {
                // The AI's query, not run yet: shown, run by the user.
                None if tile.held => {
                    let sql = source_query(app, &tile.source).map(|(q, _)| q).unwrap_or_else(|e| e);
                    let mut c = egui::Ui::new_child(&mut bui, egui::UiBuilder::new().max_rect(body.shrink(4.0)).layout(egui::Layout::top_down(egui::Align::Center)));
                    c.add_space((body.height() / 2.0 - 46.0).max(0.0));
                    c.label(RichText::new(format!("🛡 {}", t("Запрос от ИИ ждёт проверки", "The AI's query waits to be checked"))).color(AMBER));
                    c.add(egui::Label::new(RichText::new(sql.trim().replace('\n', " ")).monospace().small().weak()).truncate())
                        .on_hover_text(RichText::new(sql.trim()).monospace());
                    if c.button(format!("▶ {}", t("Запустить", "Run"))).on_hover_text(t("Модели не разрешено выполнять запросы (настройки → ИИ): этот запрос она написала или поменяла сама. Дальше элемент обновляется как обычно.", "The model may not run queries (settings → AI): it wrote or changed this one. From then on the tile refreshes as usual.")).clicked() {
                        refresh = Some(tile.id);
                    }
                }
                Some(Ok(view)) => paint(&mut bui, body, &tile, view),
                Some(Err(e)) => {
                    bui.painter().text(body.center(), Align2::CENTER_CENTER, "⚠", FontId::proportional(20.0), crate::ui::RED);
                    let g = bui.painter().layout(e, FontId::proportional(11.5), v.weak_text_color(), body.width() - 8.0);
                    bui.painter().galley(Pos2::new(body.center().x - g.size().x / 2.0, body.center().y + 16.0), g, v.weak_text_color());
                }
                None => {
                    if busy {
                        egui::Spinner::new().size(18.0).paint_at(&bui, Rect::from_center_size(body.center(), Vec2::splat(18.0)));
                    }
                }
            }
        }
        // The corner it's sized by.
        let grip = Rect::from_min_size(shown.max - Vec2::splat(14.0), Vec2::splat(14.0));
        let gr = cui.interact(grip, egui::Id::new(("tile-grip", tile.id)), Sense::drag());
        let gc = if gr.hovered() || gr.dragged() { v.strong_text_color() } else { v.weak_text_color().gamma_multiply(0.6) };
        for k in 0..3 {
            let s = 3.0 + k as f32 * 3.5;
            cp.line_segment([grip.max - Vec2::new(s, 2.0), grip.max - Vec2::new(2.0, s)], Stroke::new(1.0, gc));
        }
        if gr.hovered() {
            cui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
        }
        if gr.drag_started() {
            start = Some(Drag { tile: tile.id, resize: true, from: d.tiles.clone(), grab: Vec2::ZERO, to: (tile.x, tile.y, tile.w, tile.h) });
        }
    }
    if let Some(s) = start {
        app.dash_ui.drag = Some(s);
    }
    // Let go: where it was shown, it stays.
    if app.dash_ui.drag.is_some() && !ui.input(|i| i.pointer.any_down()) {
        app.dash_ui.drag = None;
    }
    if app.dash_ui.drag.is_some() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        ui.ctx().request_repaint();
    }
    if let Some(id) = open_win {
        app.dash_ui.win = Some(id);
    }
    if let Some(id) = refresh {
        if let Some(tile) = d.tile_mut(id) {
            tile.held = false;
            let tile = tile.clone();
            run_tile(app, &d.id, &tile);
        }
    }
    if let Some(id) = remove {
        d.tiles.retain(|x| x.id != id);
        d.rise(None);
        app.rt.remove(&dash::key(&d.id, id));
        drop_seat(app, &dash::key(&d.id, id));
        if app.dash_ui.win == Some(id) {
            app.dash_ui.win = None;
        }
    }
}

/// The settings of the tile picked: source, chart, columns, interval.
fn settings_window(app: &mut App, ctx: &egui::Context, d: &mut Dash) {
    let Some(id) = app.dash_ui.win else { return };
    let Some(mut tile) = d.tile(id).cloned() else {
        app.dash_ui.win = None;
        return;
    };
    let key = dash::key(&d.id, id);
    let mut open = true;
    let mut run_now = false;
    let mut remove = false;
    let cols: Vec<String> = app.rt.get(&key).and_then(|r| r.results.last()).map(|v| v.table.cols.iter().map(|c| c.name.clone()).collect()).unwrap_or_default();
    let rows_n = app.rt.get(&key).and_then(|r| r.results.last()).map_or(0, |v| v.table.rows.len());
    // (What its colours are set for: its series, or a pie's slices.)
    let view = app.rt.get(&key).and_then(|r| r.results.last()).map(|v| {
        if slices(tile.chart) {
            pie_parts(&tile, v).into_iter().map(|p| p.0).collect::<Vec<String>>()
        } else if matches!(tile.chart, Chart::Number | Chart::Gauge | Chart::HBars | Chart::Heatmap) {
            frame(&tile, v).series.into_iter().take(1).map(|s| s.name).collect()
        } else {
            frame(&tile, v).series.into_iter().map(|s| s.name).collect()
        }
    });
    egui::Window::new(t("Элемент дашборда", "A dashboard tile")).id(egui::Id::new("dash-tile-win")).open(&mut open).collapsible(false).resizable(false).default_width(380.0).show(ctx, |ui| {
        egui::Grid::new("dash-tile-grid").num_columns(2).spacing([10.0, 8.0]).show(ui, |ui| {
            ui.label(t("Заголовок", "Title"));
            ui.add(egui::TextEdit::singleline(&mut tile.title).hint_text(source_name(app, &tile.source)).desired_width(260.0));
            ui.end_row();
            ui.label(t("Источник", "Source"));
            let now = source_name(app, &tile.source);
            let label = if now.is_empty() { t("— выберите вкладку или ячейку —", "— pick a tab or a cell —").to_string() } else { now };
            if ui.add(egui::Button::new(format!("{label}  ▾")).min_size(Vec2::new(260.0, 0.0)).truncate()).on_hover_text(t("Вкладки и ячейки ноутбуков с их запросами", "Tabs and notebook cells with their queries")).clicked() {
                app.dash_ui.pick = !app.dash_ui.pick;
            }
            ui.end_row();
            ui.label(t("Обновлять", "Refresh"));
            egui::ComboBox::from_id_salt("dash-every").width(260.0).selected_text(every_text(tile.every)).show_ui(ui, |ui| {
                for s in EVERY {
                    ui.selectable_value(&mut tile.every, s, every_text(s));
                }
            });
            ui.end_row();
        });
        ui.add_space(6.0);
        ui.label(t("Вид", "Chart"));
        ui.horizontal_wrapped(|ui| {
            for c in Chart::ALL {
                let on = tile.chart == c;
                let (r, resp) = ui.allocate_exact_size(Vec2::new(62.0, 58.0), Sense::click());
                resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, on, c.name()));
                let v = ui.visuals();
                let fill = if on { v.selection.bg_fill.gamma_multiply(0.6) } else if resp.hovered() { v.widgets.hovered.weak_bg_fill } else { Color32::TRANSPARENT };
                ui.painter().rect_filled(r, 6.0, fill);
                chart_icon(ui.painter(), Rect::from_min_size(r.min + Vec2::new(16.0, 5.0), Vec2::new(30.0, 22.0)), c, if on { v.strong_text_color() } else { v.text_color() });
                // (The name wrapped under it, centred.)
                let mut job = egui::text::LayoutJob::simple(c.name().to_string(), FontId::proportional(9.5), v.text_color(), r.width() - 4.0);
                job.halign = egui::Align::Center;
                let g = ui.painter().layout_job(job);
                ui.painter().galley(Pos2::new(r.center().x, r.top() + 30.0), g, v.text_color());
                if resp.on_hover_text(c.name()).clicked() {
                    tile.chart = c;
                }
            }
        });
        ui.add_space(6.0);
        if cols.is_empty() {
            ui.label(RichText::new(t("Колонки — после первого запуска", "Columns: after the first run")).weak().small());
        } else {
            columns_ui(ui, &mut tile, &cols, rows_n);
        }
        if tile.chart == Chart::Gauge {
            ui.horizontal(|ui| {
                ui.label(t("Шкала от", "Scale from"));
                let mut lo = tile.min.unwrap_or(0.0);
                if ui.add(egui::DragValue::new(&mut lo).speed(1.0)).changed() {
                    tile.min = Some(lo);
                }
                ui.label(t("до", "to"));
                let mut hi = tile.max.unwrap_or(100.0);
                if ui.add(egui::DragValue::new(&mut hi).speed(1.0)).changed() {
                    tile.max = Some(hi);
                }
                if (tile.min.is_some() || tile.max.is_some()) && ui.small_button(t("сама", "guessed")).clicked() {
                    (tile.min, tile.max) = (None, None);
                }
            });
        }
        colours(ui, &mut tile, view.as_ref());
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(format!("⟳ {}", t("Запустить", "Run"))).clicked() {
                run_now = true;
            }
            if ui.add(crate::ui::tinted(t("Убрать элемент", "Remove the tile").into(), crate::ui::RED)).clicked() {
                remove = true;
            }
        });
        if let Some(Err(e)) = outcome(app, &key) {
            ui.label(RichText::new(e).color(crate::ui::RED).small());
        }
    });
    if remove {
        d.tiles.retain(|x| x.id != id);
        d.rise(None);
        app.rt.remove(&key);
        drop_seat(app, &key);
        app.dash_ui.win = None;
        return;
    }
    if let Some(slot) = d.tile_mut(id) {
        *slot = tile.clone();
    }
    if app.dash_ui.pick {
        if let Some(src) = source_picker(app, ctx, &tile.source) {
            if let Some(slot) = d.tile_mut(id) {
                slot.source = src;
                tile = slot.clone();
            }
            app.dash_ui.pick = false;
            run_now = true;
        }
    }
    if run_now {
        run_tile(app, &d.id, &tile);
    }
    if !open {
        app.dash_ui.win = None;
        app.dash_ui.pick = false;
    }
}

/// One column of `cols` picked ("guessed" first: empty).
fn one_col(ui: &mut egui::Ui, salt: &str, v: &mut String, cols: &[String]) {
    egui::ComboBox::from_id_salt(salt).width(200.0).selected_text(if v.is_empty() { t("сама", "guessed").to_string() } else { v.clone() }).show_ui(ui, |ui| {
        ui.selectable_value(v, String::new(), t("сама", "guessed"));
        for c in cols {
            ui.selectable_value(v, c.clone(), c);
        }
    });
}

/// Columns ticked (none: every numeric one).
fn many_cols(ui: &mut egui::Ui, tile: &mut Tile, cols: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.set_max_width(260.0);
        for c in cols {
            let mut on = tile.y_cols.contains(c);
            if ui.checkbox(&mut on, c).changed() {
                if on {
                    tile.y_cols.push(c.clone());
                } else {
                    tile.y_cols.retain(|x| x != c);
                }
            }
        }
    });
}

/// The single value column (kept as `y_cols`' only one).
fn value_col(ui: &mut egui::Ui, salt: &str, tile: &mut Tile, cols: &[String]) {
    let mut v = tile.y_cols.first().cloned().unwrap_or_default();
    let before = v.clone();
    one_col(ui, salt, &mut v, cols);
    if v != before || tile.y_cols.len() > 1 {
        tile.y_cols = if v.is_empty() { Vec::new() } else { vec![v] };
    }
}

/// The columns' settings, as the chart takes them.
fn columns_ui(ui: &mut egui::Ui, tile: &mut Tile, cols: &[String], rows: usize) {
    let hint = |ui: &mut egui::Ui, s: &str| {
        ui.label("");
        ui.label(RichText::new(s).weak().small());
        ui.end_row();
    };
    egui::Grid::new("dash-cols").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| match tile.chart {
        Chart::Table => {
            ui.label(RichText::new(t("Таблица показывает все колонки как есть", "The table shows every column as it is")).weak().small());
            ui.end_row();
        }
        Chart::Pie | Chart::Donut => {
            ui.label(t("Доли", "Slices"));
            ui.horizontal(|ui| {
                use crate::dash::Slices;
                ui.selectable_value(&mut tile.slices, Slices::Auto, t("сами", "guessed")).on_hover_text(t("Одна строка — доли по колонкам, несколько — по строкам", "One row: slices by columns; more: by rows"));
                ui.selectable_value(&mut tile.slices, Slices::Rows, t("по строкам", "by rows")).on_hover_text(t("Каждая строка — доля: подпись из одной колонки, величина из другой", "Each row a slice: its label from one column, its size from another"));
                ui.selectable_value(&mut tile.slices, Slices::Columns, t("по колонкам", "by columns")).on_hover_text(t("Каждая отмеченная колонка — доля: соотношение величин в строке (несколько строк — суммы)", "Each ticked column a slice: how the row's values compare (more rows: their sums)"));
            });
            ui.end_row();
            if by_columns(tile, rows) {
                ui.label(t("Колонки-доли", "Slice columns"));
                many_cols(ui, tile, cols);
                ui.end_row();
                if tile.y_cols.is_empty() {
                    hint(ui, t("Ничего не отмечено — все числовые колонки", "None ticked: every numeric column"));
                }
                if rows > 1 {
                    hint(ui, t("Строк несколько — доли из сумм колонок", "Several rows: slices from the columns' sums"));
                }
            } else {
                ui.label(t("Подписи", "Labels"));
                one_col(ui, "dash-x", &mut tile.x_col, cols);
                ui.end_row();
                ui.label(t("Величина", "Size"));
                value_col(ui, "dash-y", tile, cols);
                ui.end_row();
            }
        }
        Chart::HBars => {
            ui.label(t("Подписи", "Labels"));
            one_col(ui, "dash-x", &mut tile.x_col, cols);
            ui.end_row();
            ui.label(t("Длина полосы", "Bar length"));
            value_col(ui, "dash-y", tile, cols);
            ui.end_row();
        }
        Chart::Number | Chart::Gauge => {
            ui.label(t("Значение", "Value"));
            value_col(ui, "dash-y", tile, cols);
            ui.end_row();
            if tile.chart == Chart::Number {
                hint(ui, t("Из первой строки; вторая строка — для изменения ▲▼", "From the first row; a second row gives the change ▲▼"));
            }
        }
        Chart::Heatmap => {
            ui.label(t("Столбцы (X)", "Across (X)"));
            one_col(ui, "dash-x", &mut tile.x_col, cols);
            ui.end_row();
            ui.label(t("Строки (Y)", "Down (Y)"));
            one_col(ui, "dash-hy", &mut tile.y_col, cols);
            ui.end_row();
            ui.label(t("Значение", "Value"));
            value_col(ui, "dash-y", tile, cols);
            ui.end_row();
        }
        _ => {
            ui.label(t("По оси X", "Along X"));
            one_col(ui, "dash-x", &mut tile.x_col, cols);
            ui.end_row();
            ui.label(t("Значения", "Values"));
            many_cols(ui, tile, cols);
            ui.end_row();
            if tile.y_cols.is_empty() {
                hint(ui, t("Ничего не отмечено — все числовые колонки", "None ticked: every numeric column"));
            }
        }
    });
}

/// A pie's slices taken by columns (else by rows).
fn by_columns(tile: &Tile, rows: usize) -> bool {
    match tile.slices {
        crate::dash::Slices::Columns => true,
        crate::dash::Slices::Rows => false,
        crate::dash::Slices::Auto => rows == 1,
    }
}

/// A pie's slices: (label, size), biggest first, the small ones as "the
/// rest" past 9.
pub(crate) fn pie_parts(tile: &Tile, v: &ResultView) -> Vec<(String, f64)> {
    let mut parts: Vec<(String, f64)> = if by_columns(tile, v.table.rows.len()) {
        let names: Vec<&str> = v.table.cols.iter().map(|c| c.name.as_str()).collect();
        let mut cs: Vec<usize> = tile.y_cols.iter().filter_map(|c| names.iter().position(|n| n == c)).collect();
        if cs.is_empty() {
            cs = chart::numeric_cols(v);
        }
        cs.into_iter().map(|c| (names[c].to_string(), v.table.rows.iter().filter_map(|r| r.get(c).and_then(|x| x.as_deref()).and_then(chart::number)).sum::<f64>())).filter(|p| p.1 > 0.0).collect()
    } else {
        let f = frame(tile, v);
        let Some(s) = f.series.first() else { return Vec::new() };
        (0..f.labels.len()).filter_map(|k| s.vals[k].filter(|x| *x > 0.0).map(|x| (f.labels[k].clone(), x))).collect()
    };
    parts.sort_by(|a, b| b.1.total_cmp(&a.1));
    if parts.len() > 9 {
        let rest: f64 = parts[8..].iter().map(|x| x.1).sum();
        parts.truncate(8);
        parts.push((t("остальное", "the rest").to_string(), rest));
    }
    parts
}

fn slices(c: Chart) -> bool {
    matches!(c, Chart::Pie | Chart::Donut)
}

/// A colour button each for the series (a pie's slices), and "the usual".
fn colours(ui: &mut egui::Ui, tile: &mut Tile, names: Option<&Vec<String>>) {
    ui.label(t("Цвета", "Colours"));
    let Some(names) = names.filter(|n| !n.is_empty()) else {
        ui.label(RichText::new(t("Цвета серий — после первого запуска", "Series' colours: after the first run")).weak().small());
        return;
    };
    egui::Grid::new("dash-colours").num_columns(3).spacing([8.0, 4.0]).show(ui, |ui| {
        for (k, name) in names.iter().enumerate() {
            let c = series_color(tile, name, k);
            let mut rgb = [c.r(), c.g(), c.b()];
            if ui.color_edit_button_srgb(&mut rgb).changed() {
                tile.colors.insert(name.clone(), rgb);
                if k == 0 {
                    tile.color = None;
                }
            }
            ui.label(if name.is_empty() { "∅" } else { name.as_str() });
            let own = tile.colors.contains_key(name) || (k == 0 && tile.color.is_some());
            if own {
                if ui.small_button(t("обычный", "the usual")).clicked() {
                    tile.colors.remove(name);
                    if k == 0 {
                        tile.color = None;
                    }
                }
            } else {
                ui.label("");
            }
            ui.end_row();
        }
    });
}

/// A series' (or a slice's) colour: its own, else the usual by its place.
fn series_color(tile: &Tile, name: &str, k: usize) -> Color32 {
    if let Some(c) = tile.colors.get(name) {
        return Color32::from_rgb(c[0], c[1], c[2]);
    }
    match (k, tile.color) {
        (0, Some(c)) => Color32::from_rgb(c[0], c[1], c[2]),
        _ => chart::color(k),
    }
}

/// The tabs and notebooks' cells to take a query from, each with its
/// first lines coloured: the one clicked.
fn source_picker(app: &mut App, ctx: &egui::Context, now: &dash::Source) -> Option<dash::Source> {
    struct Item {
        src: dash::Source,
        title: String,
        ws: String,
        text: String,
        dialect: crate::sql::Dialect,
        conn: String,
    }
    let mut items = Vec::new();
    for ws in &app.session.workspaces {
        for tb in ws.tabs.iter().filter(|tb| tb.board.is_none() && tb.dash.is_none() && tb.compare.is_none() && tb.object.as_ref().is_none_or(|o| o.code)) {
            let conn = app.tab_conn(ws, tb);
            let dialect = app.dialect_of(conn.as_deref());
            let conn = conn.and_then(|c| app.spec(&c).map(|s| s.title())).unwrap_or_else(|| t("без подключения", "no connection").to_string());
            match tb.notebook.as_ref().filter(|n| n.on) {
                Some(nb) => {
                    for (k, c) in nb.cells.iter().enumerate().filter(|(_, c)| c.kind == crate::config::CellKind::Sql && !c.text.trim().is_empty()) {
                        items.push(Item { src: dash::Source { tab: tb.id.clone(), cell: Some(c.id.clone()) }, title: format!("📓 {} · {} {}", tb.title, t("блок", "cell"), k + 1), ws: ws.name.clone(), text: c.text.clone(), dialect, conn: conn.clone() });
                    }
                }
                None if !tb.full_text().trim().is_empty() => {
                    items.push(Item { src: dash::Source { tab: tb.id.clone(), cell: None }, title: format!("📄 {}", tb.title), ws: ws.name.clone(), text: tb.full_text(), dialect, conn: conn.clone() });
                }
                None => {}
            }
        }
    }
    let mut picked = None;
    let mut open = true;
    let dark = ctx.global_style().visuals.dark_mode;
    let mono_bold = ctx.fonts(|f| f.families().iter().any(|fam| *fam == egui::FontFamily::Name("mono-bold".into())));
    let font = app.settings.font_size * 0.85;
    let mut filter = std::mem::take(&mut app.dash_ui.pick_filter);
    egui::Window::new(t("Источник элемента", "The tile's source")).id(egui::Id::new("dash-src-win")).open(&mut open).collapsible(false).default_width(520.0).default_height(460.0).show(ctx, |ui| {
        ui.add(egui::TextEdit::singleline(&mut filter).hint_text(t("🔎 по названию или тексту запроса", "🔎 by title or the query's text")).desired_width(f32::INFINITY));
        ui.add_space(4.0);
        let q = filter.to_lowercase();
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            let mut shown = 0;
            for it in items.iter().filter(|it| q.is_empty() || it.title.to_lowercase().contains(&q) || it.text.to_lowercase().contains(&q)) {
                shown += 1;
                let on = it.src == *now;
                // (Its first three lines that say something.)
                let lines: Vec<&str> = it.text.lines().filter(|l| !l.trim().is_empty()).collect();
                let mut head = lines.iter().take(3).copied().collect::<Vec<_>>().join("\n");
                if lines.len() > 3 {
                    head.push_str("\n…");
                }
                let ok = dash::one_select(&it.text, it.dialect).is_ok();
                let frame = egui::Frame::group(ui.style()).fill(if on { ui.visuals().selection.bg_fill.gamma_multiply(0.35) } else { ui.visuals().extreme_bg_color }).corner_radius(6.0);
                let r = frame
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&it.title).strong());
                            ui.label(RichText::new(format!("{} · {}", it.ws, it.conn)).weak().small());
                            if !ok {
                                ui.label(RichText::new(format!("⚠ {}", t("не один SELECT", "not one SELECT"))).color(AMBER).small());
                            }
                        });
                        let cx = crate::editor::Ctx { dialect: it.dialect, settings: &app.settings, dark, issues: &[], server_err: None, rels: &[], lent: &[], routines: &[], db: crate::sql::complete::NO_DB, rows: 1, other: None, read_only: true, outer_wheel: false, under: None };
                        let job = crate::editor::layout(&head, &cx, None, font, mono_bold);
                        ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Truncate).selectable(false).sense(Sense::hover()));
                    })
                    .response;
                let r = ui.interact(r.rect, egui::Id::new(("dash-src-item", &it.src.tab, &it.src.cell)), Sense::click());
                if r.hovered() {
                    ui.painter().rect_stroke(r.rect, 6.0, Stroke::new(1.0, ui.visuals().selection.stroke.color), egui::StrokeKind::Inside);
                }
                if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    picked = Some(it.src.clone());
                }
                ui.add_space(2.0);
            }
            if shown == 0 {
                ui.label(RichText::new(t("Нет вкладок с запросами", "No tabs with queries")).weak());
            }
        });
    });
    app.dash_ui.pick_filter = filter;
    if !open {
        app.dash_ui.pick = false;
    }
    picked
}

/// Closing a tab (deleting a cell) a dashboard takes its query from:
/// asked first.
pub fn close_ask_window(app: &mut App, ctx: &egui::Context) {
    let Some(ask) = app.close_ask.clone() else { return };
    let (what, names): (String, Vec<String>) = match &ask {
        CloseAsk::Tabs { ids, .. } | CloseAsk::Ws { ids, .. } => {
            let mut names: Vec<String> = ids.iter().flat_map(|id| app.dashes.used_by(id, None)).collect();
            names.sort();
            names.dedup();
            let titles: Vec<String> = ids.iter().filter(|id| !app.dashes.used_by(id, None).is_empty()).filter_map(|id| app.find_tab(id).map(|tb| format!("«{}»", tb.title))).collect();
            (format!("{} {}", if titles.len() > 1 { t("Вкладки", "The tabs") } else { t("Вкладка", "The tab") }, titles.join(", ")), names)
        }
        CloseAsk::Cell { tab, cell } => (t("Этот блок ноутбука", "This notebook cell").to_string(), app.dashes.used_by(tab, Some(cell))),
    };
    let mut answer = None;
    egui::Modal::new(egui::Id::new("dash-close-ask")).show(ctx, |ui| {
        ui.set_max_width(420.0);
        ui.heading(t("Закреплено за дашбордом", "Pinned to a dashboard"));
        ui.add_space(6.0);
        ui.label(format!(
            "{what} — {} {}.",
            t("источник данных для", "the data source of"),
            names.iter().map(|n| format!("«{n}»")).collect::<Vec<_>>().join(", ")
        ));
        ui.label(RichText::new(t("Если продолжить, элементы дашборда потеряют свой запрос и покажут ошибку, пока не выберете им новый источник.", "If you go on, the dashboard's tiles lose their query and show an error until you pick them a new source.")).weak());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let go = match ask {
                CloseAsk::Tabs { .. } | CloseAsk::Ws { .. } => t("Всё равно закрыть", "Close anyway"),
                CloseAsk::Cell { .. } => t("Всё равно удалить", "Delete anyway"),
            };
            if ui.add(crate::ui::tinted(go.into(), crate::ui::RED)).clicked() {
                answer = Some(true);
            }
            if ui.button(t("Отмена", "Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                answer = Some(false);
            }
        });
    });
    match answer {
        Some(true) => {
            app.close_ask = None;
            match ask {
                CloseAsk::Tabs { wi, ids } => app.close_tabs_now(wi, &ids),
                CloseAsk::Ws { id, .. } => app.close_ws_now(&id),
                CloseAsk::Cell { tab, cell } => {
                    if let Some(nb) = app.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == tab).and_then(|tb| tb.notebook.as_mut()) {
                        nb.cells.retain(|c| c.id != cell);
                        if nb.cells.is_empty() {
                            nb.cells.push(crate::config::Cell::default());
                        }
                    }
                    app.touch();
                }
            }
        }
        Some(false) => app.close_ask = None,
        None => {}
    }
}

// What the rows give, for the charts.

struct Series {
    name: String,
    color: Color32,
    vals: Vec<Option<f64>>,
}

struct Frame {
    /// X per row: its text, and its place when it's a number or a date.
    labels: Vec<String>,
    xs: Option<Vec<Option<f64>>>,
    dates: bool,
    series: Vec<Series>,
}

fn frame(tile: &Tile, v: &ResultView) -> Frame {
    let names: Vec<&str> = v.table.cols.iter().map(|c| c.name.as_str()).collect();
    let (gx, gys) = chart::guess(v);
    let x = names.iter().position(|n| *n == tile.x_col).unwrap_or(gx);
    let mut ys: Vec<usize> = tile.y_cols.iter().filter_map(|c| names.iter().position(|n| n == c)).collect();
    if ys.is_empty() {
        ys = gys.into_iter().collect();
        if ys.is_empty() {
            ys = chart::numeric_cols(v);
        }
    }
    let rows: Vec<usize> = if v.order.len() == v.table.rows.len() { v.order.clone() } else { (0..v.table.rows.len()).collect() };
    let cell = |r: usize, c: usize| v.table.rows.get(r).and_then(|row| row.get(c)).and_then(|s| s.as_deref());
    let labels: Vec<String> = rows.iter().map(|&r| cell(r, x).unwrap_or("").to_string()).collect();
    let axis = chart::axis_of(v, x);
    let (xs, dates) = match axis {
        Axis::Numbers if !ys.contains(&x) || ys.len() > 1 => (Some(rows.iter().map(|&r| cell(r, x).and_then(chart::number)).collect()), false),
        Axis::Dates => (Some(rows.iter().map(|&r| cell(r, x).and_then(chart::date)).collect()), true),
        _ => (None, false),
    };
    let series = ys
        .iter()
        .filter(|&&c| c != x || ys.len() == 1)
        .enumerate()
        .map(|(k, &c)| {
            let name = names.get(c).unwrap_or(&"").to_string();
            let color = series_color(tile, &name, k);
            Series { name, color, vals: rows.iter().map(|&r| cell(r, c).and_then(chart::number)).collect() }
        })
        .collect();
    Frame { labels, xs, dates, series }
}

/// A number short enough for an axis or a tile (12.5k, 3.1M).
fn short(x: f64) -> String {
    let a = x.abs();
    let (v, s) = if a >= 1e9 {
        (x / 1e9, "B")
    } else if a >= 1e6 {
        (x / 1e6, "M")
    } else if a >= 1e4 {
        (x / 1e3, "k")
    } else {
        (x, "")
    };
    let t = if v.fract() == 0.0 { format!("{}", v as i64) } else if v.abs() >= 100.0 { format!("{v:.0}") } else if v.abs() >= 10.0 { format!("{v:.1}") } else { format!("{v:.2}") };
    let t = if t.contains('.') { t.trim_end_matches('0').trim_end_matches('.').to_string() } else { t };
    format!("{t}{s}")
}

/// A number in full, its thousands spaced.
fn full(x: f64) -> String {
    let neg = x < 0.0;
    let a = x.abs();
    let int = a.trunc() as u128;
    let digits = int.to_string();
    let mut g = String::new();
    for (k, ch) in digits.chars().enumerate() {
        if k > 0 && (digits.len() - k) % 3 == 0 {
            g.push('\u{202f}');
        }
        g.push(ch);
    }
    let frac = a.fract();
    let tail = if frac > 1e-9 && a < 1e12 {
        let f = format!("{:.2}", frac);
        f.trim_start_matches('0').trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        String::new()
    };
    format!("{}{g}{tail}", if neg { "-" } else { "" })
}

/// Round steps for an axis from `lo` to `hi` (about `n` of them).
fn ticks(lo: f64, hi: f64, n: usize) -> Vec<f64> {
    let span = (hi - lo).abs().max(1e-9);
    let raw = span / n.max(1) as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let step = [1.0, 2.0, 2.5, 5.0, 10.0].iter().map(|m| m * mag).find(|s| *s >= raw).unwrap_or(10.0 * mag);
    let mut v = Vec::new();
    let mut x = (lo / step).ceil() * step;
    while x <= hi + step * 1e-6 && v.len() < 50 {
        v.push(if x.abs() < step * 1e-9 { 0.0 } else { x });
        x += step;
    }
    v
}

/// The tile's body drawn as its chart says.
fn paint(ui: &mut egui::Ui, r: Rect, tile: &Tile, v: &ResultView) {
    if v.table.rows.is_empty() {
        ui.painter().text(r.center(), Align2::CENTER_CENTER, t("Нет строк", "No rows"), FontId::proportional(13.0), ui.visuals().weak_text_color());
        return;
    }
    match tile.chart {
        Chart::Table => table(ui, r, v),
        Chart::Number => number(ui, r, tile, v),
        Chart::Gauge => gauge(ui, r, tile, v),
        Chart::Pie | Chart::Donut => pie(ui, r, tile, v),
        Chart::Heatmap => heatmap(ui, r, tile, v),
        Chart::HBars => hbars(ui, r, tile, v),
        _ => xy(ui, r, tile, v),
    }
}

fn first_number(tile: &Tile, v: &ResultView, row: usize) -> Option<(String, f64)> {
    let f = frame(tile, v);
    f.series.iter().find_map(|s| s.vals.get(row).copied().flatten().map(|x| (s.name.clone(), x)))
}

fn number(ui: &mut egui::Ui, r: Rect, tile: &Tile, v: &ResultView) {
    let p = ui.painter();
    let vis = ui.visuals();
    let Some((name, x)) = first_number(tile, v, 0) else {
        // (No number: the first cell as text.)
        let s = v.table.rows[0].first().cloned().flatten().unwrap_or_default();
        p.text(r.center(), Align2::CENTER_CENTER, s, FontId::proportional((r.height() * 0.4).clamp(12.0, 64.0)), vis.strong_text_color());
        return;
    };
    let text = full(x);
    // Under it: the column's name, and (a second row) the change since.
    let change = first_number(tile, v, 1).filter(|(_, prev)| *prev != 0.0).map(|(_, prev)| {
        let ch = (x - prev) / prev.abs() * 100.0;
        let (sym, col) = if ch >= 0.0 { ("▲", Color32::from_rgb(76, 175, 80)) } else { ("▼", crate::ui::RED) };
        (format!("{sym} {:.1}%", ch.abs()), col)
    });
    let small = 11.5f32;
    let under = small + 4.0 + if change.is_some() { small + 4.0 } else { 0.0 };
    let mut size = ((r.height() - under) * 0.8).clamp(10.0, 96.0);
    let color = if tile.colors.contains_key(&name) || tile.color.is_some() { series_color(tile, &name, 0) } else { vis.strong_text_color() };
    let mut g = p.layout_no_wrap(text.clone(), FontId::proportional(size), color);
    while g.size().x > r.width() - 8.0 && size > 10.0 {
        size *= 0.85;
        g = p.layout_no_wrap(text.clone(), FontId::proportional(size), color);
    }
    let block = g.size().y + under;
    let top = r.center().y - block / 2.0;
    p.galley(Pos2::new(r.center().x - g.size().x / 2.0, top), g.clone(), color);
    let mut y = top + g.size().y + 2.0;
    p.text(Pos2::new(r.center().x, y), Align2::CENTER_TOP, &name, FontId::proportional(small), vis.weak_text_color());
    y += small + 4.0;
    if let Some((text, col)) = change {
        p.text(Pos2::new(r.center().x, y), Align2::CENTER_TOP, text, FontId::proportional(small), col);
    }
}

fn gauge(ui: &mut egui::Ui, r: Rect, tile: &Tile, v: &ResultView) {
    let p = ui.painter();
    let vis = ui.visuals();
    let Some((name, x)) = first_number(tile, v, 0) else { return };
    let lo = tile.min.unwrap_or(0.0);
    let hi = tile.max.unwrap_or_else(|| {
        let t = ticks(0.0, x.abs().max(1.0) * 1.1, 4);
        t.last().copied().unwrap_or(100.0).max(x)
    });
    let f = ((x - lo) / (hi - lo).max(1e-9)).clamp(0.0, 1.0) as f32;
    let rad = (r.width() / 2.0).min(r.height() * 0.8).max(10.0) - 6.0;
    let c = Pos2::new(r.center().x, r.top() + r.height() * 0.5 + rad * 0.35);
    let (a0, a1) = (std::f32::consts::PI * 1.1, std::f32::consts::PI * 1.9);
    let arc = |from: f32, to: f32| -> Vec<Pos2> { (0..=48).map(|k| from + (to - from) * k as f32 / 48.0).map(|a| c + Vec2::new(a.cos(), a.sin()) * rad).collect() };
    let w = (rad * 0.18).clamp(4.0, 22.0);
    p.add(egui::Shape::line(arc(a0 - 0.15, a1 + 0.15), Stroke::new(w, vis.widgets.noninteractive.bg_fill)));
    let color = series_color(tile, &name, 0);
    if f > 0.0 {
        p.add(egui::Shape::line(arc(a0 - 0.15, a0 - 0.15 + (a1 - a0 + 0.3) * f), Stroke::new(w, color)));
    }
    p.text(c - Vec2::new(0.0, rad * 0.25), Align2::CENTER_CENTER, full(x), FontId::proportional((rad * 0.35).clamp(11.0, 48.0)), vis.strong_text_color());
    p.text(c + Vec2::new(0.0, rad * 0.12), Align2::CENTER_CENTER, &name, FontId::proportional(11.0), vis.weak_text_color());
    let end = |a: f32| c + Vec2::new(a.cos(), a.sin()) * rad + Vec2::new(0.0, w * 0.6);
    let (pl, pr) = (end(a0 - 0.15), end(a1 + 0.15));
    p.text(Pos2::new(pl.x.max(r.left() + 2.0), pl.y), Align2::LEFT_TOP, short(lo), FontId::proportional(10.0), vis.weak_text_color());
    p.text(Pos2::new(pr.x.min(r.right() - 2.0), pr.y), Align2::RIGHT_TOP, short(hi), FontId::proportional(10.0), vis.weak_text_color());
}

fn table(ui: &mut egui::Ui, r: Rect, v: &ResultView) {
    let mut cui = ui.new_child(egui::UiBuilder::new().max_rect(r));
    egui::ScrollArea::both().id_salt(("dash-table", r.min.x as i32, r.min.y as i32)).auto_shrink([false, false]).show(&mut cui, |ui| {
        egui::Grid::new(("dash-grid", r.min.x as i32, r.min.y as i32)).striped(true).spacing([12.0, 3.0]).show(ui, |ui| {
            for c in &v.table.cols {
                ui.label(RichText::new(&c.name).strong().small());
            }
            ui.end_row();
            for row in v.table.rows.iter().take(500) {
                for (k, cell) in row.iter().enumerate() {
                    let s = cell.as_deref().unwrap_or("∅");
                    let num = v.table.cols.get(k).is_some_and(|c| c.numeric);
                    let text = RichText::new(s).small();
                    if num {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(text));
                    } else {
                        ui.label(text);
                    }
                }
                ui.end_row();
            }
        });
    });
}

/// Lines, areas, bars, stacked bars, points: X along, values up.
fn xy(ui: &mut egui::Ui, r: Rect, tile: &Tile, v: &ResultView) {
    let f = frame(tile, v);
    let vis = ui.visuals().clone();
    let p = ui.painter().clone();
    if f.series.is_empty() {
        p.text(r.center(), Align2::CENTER_CENTER, t("Нет числовых колонок", "No numeric columns"), FontId::proportional(12.0), vis.weak_text_color());
        return;
    }
    let n = f.labels.len();
    let bars = matches!(tile.chart, Chart::Bars | Chart::Stacked);
    let stacked = tile.chart == Chart::Stacked;
    // (Bars and labels: in their order; numbers and dates: by value.)
    let along = !bars && f.xs.is_some();
    let mut order: Vec<usize> = (0..n).collect();
    if along {
        let xs = f.xs.as_ref().unwrap();
        order.retain(|&k| xs[k].is_some());
        order.sort_by(|&a, &b| xs[a].unwrap().total_cmp(&xs[b].unwrap()));
    }
    // Values' range (from 0 for bars and areas).
    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &k in &order {
        if stacked {
            let (mut pos, mut neg) = (0.0, 0.0);
            for s in &f.series {
                let x = s.vals[k].unwrap_or(0.0);
                if x >= 0.0 {
                    pos += x;
                } else {
                    neg += x;
                }
            }
            hi = hi.max(pos);
            lo = lo.min(neg);
        } else {
            for s in &f.series {
                if let Some(x) = s.vals[k] {
                    lo = lo.min(x);
                    hi = hi.max(x);
                }
            }
        }
    }
    if !lo.is_finite() {
        return;
    }
    if bars || tile.chart == Chart::Area {
        lo = lo.min(0.0);
        hi = hi.max(0.0);
    }
    if hi - lo < 1e-9 {
        hi += 1.0;
        lo -= if lo == 0.0 { 0.0 } else { 1.0 };
    }
    let tks = ticks(lo, hi, ((r.height() / 40.0) as usize).clamp(2, 6));
    let (lo, hi) = (lo.min(tks.first().copied().unwrap_or(lo)), hi.max(tks.last().copied().unwrap_or(hi)));
    let label_w = tks.iter().map(|x| p.layout_no_wrap(short(*x), FontId::proportional(10.0), vis.weak_text_color()).size().x).fold(0.0f32, f32::max) + 6.0;
    let legend = f.series.len() > 1;
    let top = r.top() + if legend { 16.0 } else { 4.0 };
    let plot = Rect::from_min_max(Pos2::new(r.left() + label_w, top), Pos2::new(r.right() - 4.0, r.bottom() - 16.0));
    if plot.width() < 10.0 || plot.height() < 10.0 {
        return;
    }
    let y_of = |x: f64| plot.bottom() - ((x - lo) / (hi - lo)) as f32 * plot.height();
    for x in &tks {
        let y = y_of(*x);
        p.hline(plot.x_range(), y, Stroke::new(0.5, vis.weak_text_color().gamma_multiply(0.25)));
        p.text(Pos2::new(plot.left() - 4.0, y), Align2::RIGHT_CENTER, short(*x), FontId::proportional(10.0), vis.weak_text_color());
    }
    // X places.
    let (x0, x1) = if along {
        let xs = f.xs.as_ref().unwrap();
        (xs[order[0]].unwrap(), xs[*order.last().unwrap()].unwrap())
    } else {
        (0.0, 0.0)
    };
    let slot = plot.width() / order.len().max(1) as f32;
    let x_at = |i: usize| -> f32 {
        if along {
            let xv = f.xs.as_ref().unwrap()[order[i]].unwrap();
            if x1 > x0 { plot.left() + ((xv - x0) / (x1 - x0)) as f32 * plot.width() } else { plot.center().x }
        } else {
            plot.left() + slot * (i as f32 + 0.5)
        }
    };
    // X labels, as many as fit.
    let lab = |i: usize| -> String {
        let k = order[i];
        if f.dates {
            if let Some(x) = f.xs.as_ref().and_then(|xs| xs[k]) {
                let span = (x1 - x0).abs();
                if let Some(d) = chrono::DateTime::from_timestamp_millis((x * 1000.0) as i64) {
                    return d.format(if span < 2.0 * 86400.0 { "%H:%M" } else if span < 400.0 * 86400.0 { "%d.%m" } else { "%m.%Y" }).to_string();
                }
            }
        }
        f.labels[k].clone()
    };
    let lw = (0..order.len().min(40)).map(|i| p.layout_no_wrap(lab(i), FontId::proportional(10.0), vis.weak_text_color()).size().x).fold(20.0f32, f32::max) + 8.0;
    let every = ((lw / (plot.width() / order.len().max(1) as f32)).ceil() as usize).max(1);
    for i in (0..order.len()).step_by(every) {
        let mut s = lab(i);
        if s.chars().count() > 14 {
            s = s.chars().take(13).collect::<String>() + "…";
        }
        p.text(Pos2::new(x_at(i), plot.bottom() + 3.0), Align2::CENTER_TOP, s, FontId::proportional(10.0), vis.weak_text_color());
    }
    // The series.
    let zero = y_of(0.0f64.clamp(lo, hi));
    let ns = f.series.len();
    let mut base_pos = vec![0.0f64; order.len()];
    let mut base_neg = vec![0.0f64; order.len()];
    for (si, s) in f.series.iter().enumerate() {
        match tile.chart {
            Chart::Bars | Chart::Stacked => {
                let gw = slot * 0.75;
                for (i, &k) in order.iter().enumerate() {
                    let Some(x) = s.vals[k] else { continue };
                    let (bx, bw) = if stacked { (x_at(i) - gw / 2.0, gw) } else { (x_at(i) - gw / 2.0 + gw / ns as f32 * si as f32, (gw / ns as f32).max(1.0)) };
                    let (ya, yb) = if stacked {
                        let base = if x >= 0.0 { &mut base_pos[i] } else { &mut base_neg[i] };
                        let a = y_of(*base);
                        *base += x;
                        (a, y_of(*base))
                    } else {
                        (zero, y_of(x))
                    };
                    let br = Rect::from_x_y_ranges(bx..=bx + (bw - 1.0).max(1.0), ya.min(yb)..=ya.max(yb));
                    p.rect_filled(br, 2.0, s.color);
                }
            }
            Chart::Scatter => {
                for (i, &k) in order.iter().enumerate() {
                    if let Some(x) = s.vals[k] {
                        p.circle_filled(Pos2::new(x_at(i), y_of(x)), 3.0, s.color.gamma_multiply(0.85));
                    }
                }
            }
            _ => {
                let pts: Vec<Pos2> = order.iter().enumerate().filter_map(|(i, &k)| s.vals[k].map(|x| Pos2::new(x_at(i), y_of(x)))).collect();
                if tile.chart == Chart::Area && pts.len() > 1 {
                    // (One mesh down to zero: no seams between the steps.)
                    let fill = s.color.gamma_multiply(0.22);
                    let mut mesh = egui::Mesh::default();
                    for q in &pts {
                        mesh.colored_vertex(*q, fill);
                        mesh.colored_vertex(Pos2::new(q.x, zero), fill);
                    }
                    for i in 0..(pts.len() - 1) as u32 {
                        mesh.add_triangle(2 * i, 2 * i + 1, 2 * i + 2);
                        mesh.add_triangle(2 * i + 1, 2 * i + 3, 2 * i + 2);
                    }
                    p.add(egui::Shape::mesh(mesh));
                }
                if pts.len() > 1 {
                    p.add(egui::Shape::line(pts.clone(), Stroke::new(1.8, s.color)));
                }
                if pts.len() <= 40 {
                    for q in &pts {
                        p.circle_filled(*q, 2.3, s.color);
                    }
                }
            }
        }
    }
    if legend {
        legend_row(&p, Rect::from_min_max(r.min, Pos2::new(r.right(), r.top() + 14.0)), f.series.iter().map(|s| (s.name.as_str(), s.color)), &vis);
    }
    // Under the pointer: that X's values.
    let resp = ui.interact(plot, ui.id().with("xy-hover"), Sense::hover());
    if let Some(pp) = resp.hover_pos() {
        let i = (0..order.len()).min_by(|&a, &b| (x_at(a) - pp.x).abs().total_cmp(&(x_at(b) - pp.x).abs()));
        if let Some(i) = i {
            let k = order[i];
            p.vline(x_at(i), plot.y_range(), Stroke::new(0.8, vis.weak_text_color().gamma_multiply(0.6)));
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), ui.id().with("xy-tip"), egui::PopupAnchor::Pointer).show(|ui| {
                ui.label(RichText::new(&f.labels[k]).strong());
                for s in &f.series {
                    ui.horizontal(|ui| {
                        let (d, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
                        ui.painter().circle_filled(d.center(), 4.0, s.color);
                        ui.label(format!("{}: {}", s.name, s.vals[k].map(full).unwrap_or_else(|| "∅".into())));
                    });
                }
            });
        }
    }
}

fn legend_row<'a>(p: &egui::Painter, r: Rect, items: impl Iterator<Item = (&'a str, Color32)>, vis: &egui::Visuals) {
    let mut x = r.left();
    for (name, c) in items {
        let g = p.layout_no_wrap(name.to_string(), FontId::proportional(10.0), vis.text_color());
        if x + g.size().x + 14.0 > r.right() {
            break;
        }
        p.circle_filled(Pos2::new(x + 4.0, r.center().y), 3.5, c);
        p.galley(Pos2::new(x + 10.0, r.center().y - g.size().y / 2.0), g.clone(), vis.text_color());
        x += g.size().x + 22.0;
    }
}

/// Bars lying: labels down the left, the first series' values across.
fn hbars(ui: &mut egui::Ui, r: Rect, tile: &Tile, v: &ResultView) {
    let f = frame(tile, v);
    let vis = ui.visuals().clone();
    let p = ui.painter().clone();
    let Some(s) = f.series.first() else { return };
    let rows: Vec<usize> = (0..f.labels.len()).filter(|&k| s.vals[k].is_some()).take(((r.height() / 16.0) as usize).max(1)).collect();
    let hi = rows.iter().filter_map(|&k| s.vals[k]).fold(0.0f64, f64::max).max(1e-9);
    let lo = rows.iter().filter_map(|&k| s.vals[k]).fold(0.0f64, f64::min);
    let lw = rows.iter().map(|&k| p.layout_no_wrap(f.labels[k].clone(), FontId::proportional(10.5), vis.text_color()).size().x).fold(0.0f32, f32::max).min(r.width() * 0.4) + 8.0;
    let row_h = (r.height() / rows.len().max(1) as f32).min(28.0);
    let area = Rect::from_min_max(Pos2::new(r.left() + lw, r.top()), Pos2::new(r.right() - 44.0, r.bottom()));
    let x_of = |x: f64| area.left() + ((x - lo) / (hi - lo)) as f32 * area.width();
    for (i, &k) in rows.iter().enumerate() {
        let y = r.top() + row_h * (i as f32 + 0.5);
        let x = s.vals[k].unwrap_or(0.0);
        p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(r.left() + lw - 4.0, r.bottom()))).text(Pos2::new(r.left() + lw - 6.0, y), Align2::RIGHT_CENTER, &f.labels[k], FontId::proportional(10.5), vis.text_color());
        let (a, b) = (x_of(0.0f64.max(lo)), x_of(x));
        p.rect_filled(Rect::from_x_y_ranges(a.min(b)..=a.max(b).max(a.min(b) + 1.0), (y - row_h * 0.35)..=(y + row_h * 0.35)), 2.0, s.color);
        p.text(Pos2::new(a.max(b) + 4.0, y), Align2::LEFT_CENTER, short(x), FontId::proportional(10.0), vis.weak_text_color());
    }
}

/// Slices of the first series by X's labels (the small ones together
/// as "the rest").
fn pie(ui: &mut egui::Ui, r: Rect, tile: &Tile, v: &ResultView) {
    let vis = ui.visuals().clone();
    let p = ui.painter().clone();
    let parts = pie_parts(tile, v);
    let total: f64 = parts.iter().map(|x| x.1).sum();
    if total <= 0.0 {
        p.text(r.center(), Align2::CENTER_CENTER, t("Нет положительных значений", "No positive values"), FontId::proportional(12.0), vis.weak_text_color());
        return;
    }
    let legend_w = if r.width() > r.height() * 1.5 { (r.width() * 0.42).min(220.0) } else { 0.0 };
    let pr = Rect::from_min_max(r.min, Pos2::new(r.right() - legend_w, r.bottom()));
    let c = pr.center();
    let rad = (pr.width().min(pr.height()) / 2.0 - 4.0).max(6.0);
    let inner = if tile.chart == Chart::Donut { rad * 0.58 } else { 0.0 };
    let hover = ui.interact(pr, ui.id().with("pie-hover"), Sense::hover()).hover_pos();
    let mut a = -std::f32::consts::FRAC_PI_2;
    let mut lit = None;
    for (k, (name, x)) in parts.iter().enumerate() {
        let sweep = (*x / total) as f32 * std::f32::consts::TAU;
        let color = slice_color(tile, name, k);
        let steps = ((sweep / 0.08).ceil() as usize).max(2);
        let on = hover.is_some_and(|h| {
            let d = h - c;
            let ang = d.y.atan2(d.x);
            let rel = (ang - a).rem_euclid(std::f32::consts::TAU);
            d.length() <= rad && d.length() >= inner && rel <= sweep
        });
        let grow = if on { 4.0 } else { 0.0 };
        // (One mesh a slice: no seams between its pieces; its outer edge
        // smoothed by a line along it.)
        let dir = |b: f32| Vec2::new(b.cos(), b.sin());
        let mut mesh = egui::Mesh::default();
        let outer: Vec<Pos2> = (0..=steps).map(|i| c + dir(a + sweep * i as f32 / steps as f32) * (rad + grow)).collect();
        let inner_pts: Vec<Pos2> = (0..=steps).map(|i| c + dir(a + sweep * i as f32 / steps as f32) * inner).collect();
        for i in 0..=steps {
            mesh.colored_vertex(outer[i], color);
            mesh.colored_vertex(inner_pts[i], color);
        }
        for i in 0..steps as u32 {
            let (o0, i0, o1, i1) = (2 * i, 2 * i + 1, 2 * i + 2, 2 * i + 3);
            mesh.add_triangle(o0, i0, o1);
            mesh.add_triangle(i0, i1, o1);
        }
        p.add(egui::Shape::mesh(mesh));
        p.add(egui::Shape::line(outer, Stroke::new(1.0, color)));
        if inner > 0.0 {
            p.add(egui::Shape::line(inner_pts, Stroke::new(1.0, color)));
        }
        if on {
            lit = Some((name.clone(), *x));
        }
        a += sweep;
    }
    if inner > 0.0 {
        p.text(c, Align2::CENTER_CENTER, short(total), FontId::proportional((inner * 0.45).clamp(10.0, 28.0)), vis.strong_text_color());
    }
    if legend_w > 0.0 {
        let lh = 16.0f32;
        let top = r.center().y - lh * parts.len() as f32 / 2.0;
        for (k, (name, x)) in parts.iter().enumerate() {
            let y = top + lh * (k as f32 + 0.5);
            let color = slice_color(tile, name, k);
            p.circle_filled(Pos2::new(r.right() - legend_w + 8.0, y), 4.0, color);
            let text = format!("{name} · {:.0}%", x / total * 100.0);
            p.with_clip_rect(Rect::from_min_max(Pos2::new(r.right() - legend_w, r.top()), r.max)).text(Pos2::new(r.right() - legend_w + 16.0, y), Align2::LEFT_CENTER, text, FontId::proportional(10.5), vis.text_color());
        }
    }
    if let Some((name, x)) = lit {
        egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), ui.id().with("pie-tip"), egui::PopupAnchor::Pointer).show(|ui| {
            ui.label(format!("{name}: {} ({:.1}%)", full(x), x / total * 100.0));
        });
    }
}

/// A pie's slice colour: its own, else the usual by its place.
fn slice_color(tile: &Tile, label: &str, k: usize) -> Color32 {
    match tile.colors.get(label) {
        Some(c) => Color32::from_rgb(c[0], c[1], c[2]),
        None => chart::color(k),
    }
}

/// X's labels across, the next text column's down, the first value's
/// colour in each.
fn heatmap(ui: &mut egui::Ui, r: Rect, tile: &Tile, v: &ResultView) {
    let vis = ui.visuals().clone();
    let p = ui.painter().clone();
    let f = frame(tile, v);
    let Some(s) = f.series.first() else { return };
    let names: Vec<&str> = v.table.cols.iter().map(|c| c.name.as_str()).collect();
    let nums = chart::numeric_cols(v);
    let xname = names.iter().position(|n| *n == tile.x_col).unwrap_or_else(|| chart::guess(v).0);
    let ycol = names.iter().position(|n| !tile.y_col.is_empty() && *n == tile.y_col).or_else(|| (0..names.len()).find(|c| *c != xname && !nums.contains(c))).or_else(|| (0..names.len()).find(|c| *c != xname && names[*c] != s.name));
    let Some(ycol) = ycol else {
        p.text(r.center(), Align2::CENTER_CENTER, t("Нужны две колонки подписей и число", "Needs two label columns and a number"), FontId::proportional(11.0), vis.weak_text_color());
        return;
    };
    let rows: Vec<usize> = if v.order.len() == v.table.rows.len() { v.order.clone() } else { (0..v.table.rows.len()).collect() };
    let ylab: Vec<String> = rows.iter().map(|&k| v.table.rows[k].get(ycol).cloned().flatten().unwrap_or_default()).collect();
    let mut xs: Vec<String> = Vec::new();
    let mut ys: Vec<String> = Vec::new();
    for (i, x) in f.labels.iter().enumerate() {
        if !xs.contains(x) {
            xs.push(x.clone());
        }
        if !ys.contains(&ylab[i]) {
            ys.push(ylab[i].clone());
        }
    }
    let (lo, hi) = s.vals.iter().flatten().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), x| (a.min(*x), b.max(*x)));
    let lw = ys.iter().map(|y| p.layout_no_wrap(y.clone(), FontId::proportional(10.0), vis.text_color()).size().x).fold(0.0f32, f32::max).min(r.width() * 0.3) + 6.0;
    let area = Rect::from_min_max(Pos2::new(r.left() + lw, r.top()), Pos2::new(r.right(), r.bottom() - 14.0));
    let (cw, ch) = (area.width() / xs.len().max(1) as f32, area.height() / ys.len().max(1) as f32);
    let base = s.color;
    let hover = ui.interact(area, ui.id().with("heat-hover"), Sense::hover()).hover_pos();
    let mut lit = None;
    for (i, x) in f.labels.iter().enumerate() {
        let (Some(cx), Some(cy)) = (xs.iter().position(|a| a == x), ys.iter().position(|a| *a == ylab[i])) else { continue };
        let Some(val) = s.vals[i] else { continue };
        let k = if hi > lo { ((val - lo) / (hi - lo)) as f32 } else { 1.0 };
        let cell = Rect::from_min_size(area.min + Vec2::new(cx as f32 * cw, cy as f32 * ch), Vec2::new(cw, ch)).shrink(1.0);
        p.rect_filled(cell, 2.0, base.gamma_multiply(0.12 + 0.88 * k));
        if cw > 34.0 && ch > 14.0 {
            p.text(cell.center(), Align2::CENTER_CENTER, short(val), FontId::proportional(9.5), if k > 0.55 { Color32::WHITE } else { vis.text_color() });
        }
        if hover.is_some_and(|h| cell.contains(h)) {
            lit = Some(format!("{x} · {}: {}", ylab[i], full(val)));
        }
    }
    for (j, y) in ys.iter().enumerate() {
        p.with_clip_rect(Rect::from_min_max(r.min, Pos2::new(area.left() - 2.0, r.bottom()))).text(Pos2::new(area.left() - 4.0, area.top() + ch * (j as f32 + 0.5)), Align2::RIGHT_CENTER, y, FontId::proportional(10.0), vis.text_color());
    }
    let step = ((50.0 / cw).ceil() as usize).max(1);
    for (i, x) in xs.iter().enumerate().step_by(step) {
        p.text(Pos2::new(area.left() + cw * (i as f32 + 0.5), area.bottom() + 2.0), Align2::CENTER_TOP, x, FontId::proportional(10.0), vis.weak_text_color());
    }
    if let Some(s) = lit {
        egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), ui.id().with("heat-tip"), egui::PopupAnchor::Pointer).show(|ui| {
            ui.label(s);
        });
    }
}

/// A chart kind's little picture (the settings' buttons).
pub fn chart_icon(p: &egui::Painter, r: Rect, c: Chart, col: Color32) {
    let s = Stroke::new(1.5, col);
    let at = |x: f32, y: f32| Pos2::new(r.left() + r.width() * x, r.top() + r.height() * y);
    match c {
        Chart::Line => {
            p.add(egui::Shape::line(vec![at(0.0, 0.8), at(0.3, 0.45), at(0.55, 0.6), at(1.0, 0.1)], s));
        }
        Chart::Area => {
            let pts = [at(0.0, 0.8), at(0.3, 0.45), at(0.55, 0.6), at(1.0, 0.15)];
            for w in pts.windows(2) {
                p.add(egui::Shape::convex_polygon(vec![w[0], w[1], Pos2::new(w[1].x, r.bottom()), Pos2::new(w[0].x, r.bottom())], col.gamma_multiply(0.35), Stroke::NONE));
            }
            p.add(egui::Shape::line(pts.to_vec(), s));
        }
        Chart::Bars => {
            for (k, h) in [0.5f32, 0.8, 0.35, 0.95].iter().enumerate() {
                let x = 0.05 + k as f32 * 0.25;
                p.rect_filled(Rect::from_min_max(at(x, 1.0 - h), at(x + 0.17, 1.0)), 1.0, col);
            }
        }
        Chart::Stacked => {
            for (k, (a, b)) in [(0.35f32, 0.25f32), (0.5, 0.3), (0.25, 0.2), (0.55, 0.35)].iter().enumerate() {
                let x = 0.05 + k as f32 * 0.25;
                p.rect_filled(Rect::from_min_max(at(x, 1.0 - a), at(x + 0.17, 1.0)), 1.0, col);
                p.rect_filled(Rect::from_min_max(at(x, 1.0 - a - b), at(x + 0.17, 1.0 - a - 0.03)), 1.0, col.gamma_multiply(0.5));
            }
        }
        Chart::HBars => {
            for (k, w) in [0.9f32, 0.6, 0.75, 0.35].iter().enumerate() {
                let y = 0.05 + k as f32 * 0.25;
                p.rect_filled(Rect::from_min_max(at(0.0, y), at(*w, y + 0.17)), 1.0, col);
            }
        }
        Chart::Scatter => {
            for (x, y) in [(0.1f32, 0.7f32), (0.3, 0.5), (0.45, 0.75), (0.6, 0.3), (0.8, 0.4), (0.9, 0.1)] {
                p.circle_filled(at(x, y), 2.2, col);
            }
        }
        Chart::Pie => {
            let o = r.center();
            let rad = r.height() / 2.0;
            p.circle_filled(o, rad, col.gamma_multiply(0.45));
            let pts: Vec<Pos2> = std::iter::once(o).chain((0..=12).map(|k| -std::f32::consts::FRAC_PI_2 + k as f32 * 0.17).map(|a| o + Vec2::new(a.cos(), a.sin()) * rad)).collect();
            p.add(egui::Shape::convex_polygon(pts, col, Stroke::NONE));
        }
        Chart::Donut => {
            let o = r.center();
            let rad = r.height() * 0.38;
            p.circle_stroke(o, rad, Stroke::new(r.height() * 0.22, col.gamma_multiply(0.45)));
            let arc: Vec<Pos2> = (0..=12).map(|k| -std::f32::consts::FRAC_PI_2 + k as f32 * 0.17).map(|a| o + Vec2::new(a.cos(), a.sin()) * rad).collect();
            p.add(egui::Shape::line(arc, Stroke::new(r.height() * 0.22, col)));
        }
        Chart::Number => {
            p.text(r.center(), Align2::CENTER_CENTER, "42", FontId::proportional(r.height() * 0.8), col);
        }
        Chart::Gauge => {
            let c = Pos2::new(r.center().x, r.bottom() - 2.0);
            let rad = r.height() * 0.85;
            let arc: Vec<Pos2> = (0..=16).map(|k| std::f32::consts::PI + std::f32::consts::PI * k as f32 / 16.0).map(|a| c + Vec2::new(a.cos(), a.sin()) * rad).collect();
            p.add(egui::Shape::line(arc.clone(), Stroke::new(3.0, col.gamma_multiply(0.35))));
            p.add(egui::Shape::line(arc[..11].to_vec(), Stroke::new(3.0, col)));
        }
        Chart::Heatmap => {
            for y in 0..3 {
                for x in 0..4 {
                    let k = ((x * 7 + y * 5) % 9) as f32 / 9.0;
                    p.rect_filled(Rect::from_min_size(at(x as f32 * 0.25, y as f32 * 0.33), Vec2::new(r.width() * 0.23, r.height() * 0.3)), 1.0, col.gamma_multiply(0.15 + 0.85 * k));
                }
            }
        }
        Chart::Table => {
            p.rect_stroke(r, 2.0, s, egui::StrokeKind::Middle);
            for k in 1..3 {
                p.hline(r.x_range(), r.top() + r.height() * k as f32 / 3.0, Stroke::new(1.0, col));
            }
            p.vline(r.center().x, r.y_range(), Stroke::new(1.0, col));
        }
    }
}
