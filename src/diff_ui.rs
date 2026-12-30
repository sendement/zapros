//! A comparison's tab: two queries side by side (each on its own
//! connection, if wished), and what differs — their texts line by line,
//! their plans step by step, their results row by row and field by field.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat};
use egui::{Color32, FontId, RichText, Ui};

use crate::app::{App, LogKind};
use crate::config::Compare;
use crate::db::Stmt;
use crate::diff::{self, Line};
use crate::editor;
use crate::i18n::t;

const SIDES: [&str; 2] = ["L", "R"];

fn side(c: &Compare, k: usize) -> &crate::config::CompareSide {
    if k == 0 { &c.left } else { &c.right }
}

fn side_mut(c: &mut Compare, k: usize) -> &mut crate::config::CompareSide {
    if k == 0 { &mut c.left } else { &mut c.right }
}

/// The colours: removed, added, changed (on the line's ground), and the
/// changed words'.
fn tints(dark: bool) -> (Color32, Color32, Color32, Color32) {
    if dark {
        (Color32::from_rgba_unmultiplied(230, 80, 70, 46), Color32::from_rgba_unmultiplied(80, 200, 110, 46), Color32::from_rgba_unmultiplied(230, 190, 70, 34), Color32::from_rgba_unmultiplied(240, 170, 60, 110))
    } else {
        (Color32::from_rgba_unmultiplied(230, 80, 70, 40), Color32::from_rgba_unmultiplied(60, 180, 90, 40), Color32::from_rgba_unmultiplied(230, 180, 50, 40), Color32::from_rgba_unmultiplied(240, 160, 40, 110))
    }
}

/// A new, empty comparison beside the current tab (on its connection).
pub fn open(app: &mut App) {
    open_with(app, String::new());
}

/// The current tab's code compared: its whole text (a script's; nothing
/// from a board, a designer or a comparison).
pub fn open_current(app: &mut App) {
    let cur = app.tab();
    let text = if cur.compare.is_some() || cur.board.is_some() || cur.kanban || cur.object.as_ref().is_some_and(|o| !o.code) { String::new() } else { cur.full_text() };
    open_with(app, text);
}

/// A comparison beside the current tab, `text` on its left (the right
/// left empty for the other query), on the tab's connection.
pub fn open_with(app: &mut App, text: String) {
    let cur = app.tab().clone();
    let conn = app.tab_conn(app.ws(), &cur);
    let id = app.new_tab_next(Some(format!("⇄ {}", t("Сравнение", "Compare"))), String::new(), conn);
    let tab = app.tab_mut();
    debug_assert_eq!(tab.id, id);
    tab.compare = Some(Compare { left: crate::config::CompareSide { text, conn: None }, ..Default::default() });
    app.touch();
}

/// Both sides run (`explain`: their last statement's plan).
fn run(app: &mut App, ctx: &egui::Context, explain: bool) {
    let tab = app.tab().clone();
    let Some(c) = tab.compare.clone() else { return };
    for (k, key) in SIDES.iter().enumerate() {
        let s = side(&c, k);
        let Some(conn) = s.conn.clone().or_else(|| app.tab_conn(app.ws(), &tab)) else {
            app.toast(t("Выберите подключение", "Pick a connection"));
            return;
        };
        let d = app.dialect_of(Some(&conn));
        let mut stmts: Vec<Stmt> = crate::sql::split(&s.text, d, app.settings.blank_line_splits).into_iter().map(|r| Stmt { sql: crate::sql::runnable(&s.text[r.clone()], d), at: r.start }).filter(|s| !s.sql.trim().is_empty()).collect();
        if stmts.is_empty() {
            continue;
        }
        if explain {
            stmts = crate::app::explain_stmts(stmts.split_off(stmts.len() - 1), d);
        }
        let k = App::cell_key(&tab.id, key);
        if app.rt.get(&k).is_some_and(|r| r.run.is_some()) {
            continue;
        }
        app.dispatch(ctx, k, stmts, &conn);
    }
}

pub fn show(app: &mut App, ui: &mut Ui) {
    let ctx = ui.ctx().clone();
    let tab_id = app.tab().id.clone();
    let Some(mut c) = app.tab().compare.clone() else { return };
    let before = c.clone();
    let dark = ui.visuals().dark_mode;
    let busy = SIDES.iter().any(|k| app.rt.get(&App::cell_key(&tab_id, k)).is_some_and(|r| r.run.is_some()));
    // What's compared, and doing it.
    let mut go: Option<bool> = None;
    ui.horizontal_wrapped(|ui| {
        use crate::plan::Icon;
        for (m, icon, label, tip) in [
            (0u8, Icon::Text, t("Текст", "Text"), t("Что изменилось в тексте запросов, строка за строкой", "What changed in the queries' text, line by line")),
            (1, Icon::Tree, t("Планы", "Plans"), t("Планы обоих запросов рядом: какие шаги разные, сколько стоят", "Both queries' plans side by side: which steps differ, what they cost")),
            (2, Icon::Table, t("Данные", "Data"), t("Результаты обоих запросов: каких строк нет, какие поля отличаются", "Both queries' results: rows missing, fields that differ")),
        ] {
            if crate::plan::icon_label(ui, c.mode == m, icon, label).on_hover_text(tip).clicked() {
                c.mode = m;
            }
        }
        ui.separator();
        match c.mode {
            1 => {
                if ui.add_enabled(!busy, crate::ui::tinted(format!("🔍 {}", t("Построить планы", "Explain both")), crate::ui::BLUE)).on_hover_text(t("План последнего запроса каждой стороны", "The plan of each side's last statement")).clicked() {
                    go = Some(true);
                }
            }
            2 => {
                if ui.add_enabled(!busy, crate::ui::tinted(format!("▶ {}", t("Выполнить и сравнить", "Run and compare")), crate::ui::GREEN)).on_hover_text(t("Выполнить оба и сравнить результаты последних запросов", "Run both and compare the last statements' results")).clicked() {
                    go = Some(false);
                }
                ui.label(t("Ключ:", "Key:"));
                ui.add(egui::TextEdit::singleline(&mut c.key).hint_text(t("сам", "by itself")).desired_width(140.0)).on_hover_text(t(
                    "Колонки, по которым сопоставлять строки (через запятую). Пусто — первая колонка, если её значения уникальны, иначе строка целиком",
                    "Columns to match the rows by (comma-separated). Empty: the first column when its values are unique, else the whole row",
                ));
                ui.checkbox(&mut c.raw, t("результаты как есть", "results as they are"));
            }
            _ => {}
        }
        if busy {
            ui.add(egui::Spinner::new().size(14.0));
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("⇄").on_hover_text(t("Поменять стороны местами", "Swap the sides")).clicked() {
                std::mem::swap(&mut c.left, &mut c.right);
            }
        });
    });
    if let Some(explain) = go {
        app.tab_mut().compare = Some(c.clone());
        run(app, &ctx, explain);
    }
    ui.add_space(4.0);
    // The two queries.
    let top = (ui.available_height() * if c.mode == 0 { 0.42 } else { 0.36 }).clamp(110.0, 420.0);
    let width = ui.available_width();
    ui.horizontal_top(|ui| {
        let w = (width - 10.0) / 2.0;
        for k in 0..2 {
            ui.allocate_ui_with_layout(egui::vec2(w, top), egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.set_width(w);
                ui.set_height(top);
                side_editor(app, ui, &tab_id, k, &mut c)
            });
            if k == 0 {
                ui.add_space(6.0);
            }
        }
    });
    ui.add_space(6.0);
    ui.separator();
    match c.mode {
        0 => text_diff(ui, &c.left.text, &c.right.text, dark),
        1 => plan_diff(app, ui, &tab_id, dark),
        _ if c.raw => {
            let h = ui.available_height();
            ui.horizontal_top(|ui| {
                let w = (width - 10.0) / 2.0;
                for k in SIDES {
                    ui.allocate_ui_with_layout(egui::vec2(w, h), egui::Layout::top_down(egui::Align::Min), |ui| {
                        ui.set_width(w);
                        crate::results::panel_for(app, ui, &App::cell_key(&tab_id, k))
                    });
                    ui.add_space(6.0);
                }
            });
        }
        _ => data_diff(app, ui, &tab_id, &c.key, dark),
    }
    if c != before {
        if let Some(cur) = app.session.workspaces.get_mut(app.session.active).and_then(|w| w.tabs.iter_mut().find(|x| x.id == tab_id)) {
            cur.compare = Some(c);
        }
        app.hold_tab(&tab_id);
        app.touch();
    }
}

/// A side's head (its connection, how its run went) and its editor.
fn side_editor(app: &mut App, ui: &mut Ui, tab_id: &str, k: usize, c: &mut Compare) {
    let key = App::cell_key(tab_id, SIDES[k]);
    let tab = app.tab().clone();
    let conn = side(c, k).conn.clone().or_else(|| app.tab_conn(app.ws(), &tab));
    ui.horizontal(|ui| {
        ui.label(RichText::new(if k == 0 { t("◀ Слева", "◀ Left") } else { t("Справа ▶", "Right ▶") }).strong());
        let label = |app: &App, c: &Option<String>| c.as_ref().and_then(|c| app.spec(c)).map_or(t("— подключение —", "— connection —").to_string(), |s| format!("{} · {}", s.title(), s.kind.name()));
        let mut chosen: Option<Option<String>> = None;
        egui::ComboBox::from_id_salt(("cmp-conn", tab_id, k)).width(220.0).selected_text(label(app, &conn)).show_ui(ui, |ui| {
            if ui.selectable_label(side(c, k).conn.is_none(), t("Как у вкладки", "The tab's")).clicked() {
                chosen = Some(None);
            }
            for s in &app.conns.list {
                if ui.selectable_label(side(c, k).conn.as_deref() == Some(&s.id), format!("{} · {}", s.title(), s.kind.name())).clicked() {
                    chosen = Some(Some(s.id.clone()));
                }
            }
        });
        if let Some(ch) = chosen {
            side_mut(c, k).conn = ch;
        }
        if let Some(rt) = app.rt.get(&key) {
            if rt.run.is_some() {
                ui.add(egui::Spinner::new().size(12.0));
            } else if let Some(e) = rt.log.iter().rev().find(|l| l.kind == LogKind::Error) {
                ui.label(RichText::new(format!("⛔ {}", crate::app::head(&e.text, 80))).small().color(Color32::from_rgb(230, 90, 90))).on_hover_text(&e.text);
            } else if let Some(r) = rt.results.last() {
                ui.label(RichText::new(format!("{} {} · {}", r.table.rows.len(), t("строк", "rows"), crate::app::fmt_took(r.took))).small().weak());
            }
        }
    });
    let dialect = app.dialect_of(conn.as_deref());
    let crate::app::Hints { rels, routines, parts, keys, values, about } = app.hints_of(conn.as_deref());
    let (snips, user) = app.snippets_of(conn.as_deref());
    let settings = app.settings.clone();
    let dark = ui.visuals().dark_mode;
    let mut rt = app.rt.remove(&key).unwrap_or_default();
    let server_err = rt.server_err.clone();
    let cx = editor::Ctx { dialect, settings: &settings, dark, issues: &[], server_err: server_err.as_ref(), rels: &rels, lent: &[], routines: &routines, db: crate::sql::complete::Db { parts: &parts, keys: &keys, values: &values, about: &about, bytes: false, snippets: Some(&snips), user: &user }, rows: 6, other: None, read_only: false, outer_wheel: false, under: None };
    let v = ui.visuals();
    let ground = crate::themes::mix(v.panel_fill, v.text_color(), if v.dark_mode { 0.045 } else { 0.035 });
    let mut text = side(c, k).text.clone();
    let out = egui::Frame::NONE
        .fill(ground)
        .corner_radius(6)
        .inner_margin(egui::Margin { left: 0, right: 2, top: 2, bottom: 0 })
        .show(ui, |ui| {
            egui::ScrollArea::both().id_salt(("cmp-scroll", tab_id, k)).auto_shrink([false, false]).max_height(ui.available_height()).show(ui, |ui| editor::show(ui, egui::Id::new(("cmp-editor", tab_id, k)), &mut text, &mut rt.ed, &cx)).inner
        })
        .inner;
    if out.changed {
        rt.server_err = None;
        side_mut(c, k).text = text;
    }
    app.rt.insert(key, rt);
    // (Ctrl+Enter in a side: both run, as the mode says.)
    if out.actions.iter().any(|a| matches!(a, crate::editor::Action::RunStatement | crate::editor::Action::RunScript | crate::editor::Action::Explain)) {
        let explain = c.mode == 1 || out.actions.iter().any(|a| matches!(a, crate::editor::Action::Explain));
        if c.mode == 0 {
            c.mode = if explain { 1 } else { 2 };
        }
        app.tab_mut().compare = Some(c.clone());
        run(app, &ui.ctx().clone(), explain);
    }
}

/// A line of code with its changed words on a brighter ground.
fn code_line(ui: &mut Ui, s: &str, changed: &[std::ops::Range<usize>], ground: Color32, word: Color32, width: f32) {
    let font = FontId::monospace(ui.style().text_styles[&egui::TextStyle::Monospace].size);
    let color = ui.visuals().text_color();
    let mut job = LayoutJob::default();
    let mut at = 0;
    let fmt = |bg: Color32| TextFormat { font_id: font.clone(), color, background: bg, ..Default::default() };
    for r in changed {
        if r.start > at {
            job.append(&s[at..r.start], 0.0, fmt(Color32::TRANSPARENT));
        }
        job.append(&s[r.clone()], 0.0, fmt(word));
        at = r.end;
    }
    job.append(&s[at.min(s.len())..], 0.0, fmt(Color32::TRANSPARENT));
    let (rect, r) = ui.allocate_exact_size(egui::vec2(width, ui.text_style_height(&egui::TextStyle::Monospace) + 2.0), egui::Sense::hover());
    if ground != Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 2.0, ground);
    }
    let galley = ui.fonts_mut(|f| f.layout_job(job));
    // (Cut at the side's edge: whole under the pointer.)
    if galley.size().x + 4.0 > rect.width() {
        r.on_hover_text(RichText::new(s.trim()).monospace());
    }
    ui.painter().with_clip_rect(rect).galley(rect.min + egui::vec2(4.0, 1.0), galley, color);
}

/// The texts side by side: lines only one side has, lines changed (their
/// changed words lit), the rest as they are.
fn text_diff(ui: &mut Ui, a: &str, b: &str, dark: bool) {
    let lines = diff::lines(a, b);
    counts(ui, &lines);
    let rows: Vec<Result<Line, usize>> = lines.into_iter().map(Ok).collect();
    side_by_side(ui, a, b, &rows, dark);
}

/// How many lines differ, and how.
pub fn counts(ui: &mut Ui, lines: &[Line]) {
    ui.horizontal(|ui| {
        if lines.iter().all(|l| matches!(l, Line::Same(..))) {
            ui.label(RichText::new(format!("✔ {}", t("Тексты одинаковые", "The texts are the same"))).color(crate::ui::GREEN));
        } else {
            let (d, ad, c) = lines.iter().fold((0, 0, 0), |(d, a, c), l| match l {
                Line::Del(_) => (d + 1, a, c),
                Line::Add(_) => (d, a + 1, c),
                Line::Change(..) => (d, a, c + 1),
                _ => (d, a, c),
            });
            ui.label(RichText::new(format!("{} {c}", t("изменено строк:", "lines changed:"))).color(Color32::from_rgb(230, 180, 60)));
            ui.label(RichText::new(format!("{} {d}", t("только слева:", "only left:"))).color(Color32::from_rgb(230, 100, 90)));
            ui.label(RichText::new(format!("{} {ad}", t("только справа:", "only right:"))).color(crate::ui::GREEN));
        }
    });
}

/// The two texts' lines beside each other (`rows`: which of them, or how
/// many are left out there).
pub fn side_by_side(ui: &mut Ui, a: &str, b: &str, rows: &[Result<Line, usize>], dark: bool) {
    let (del, add, chg, word) = tints(dark);
    let (la, lb): (Vec<&str>, Vec<&str>) = (a.lines().collect(), b.lines().collect());
    let w = (ui.available_width() - 10.0) / 2.0;
    let num_w = 34.0;
    let weak = ui.visuals().weak_text_color();
    let code_h = ui.text_style_height(&egui::TextStyle::Monospace) + 2.0;
    let row_h = code_h.max(ui.spacing().interact_size.y);
    egui::ScrollArea::vertical().id_salt("cmp-text").auto_shrink([false, false]).show_rows(ui, row_h, rows.len(), |ui, seen| {
        for row in &rows[seen] {
            let l = match row {
                Ok(l) => l,
                Err(n) => {
                    let (r, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), row_h), egui::Sense::hover());
                    ui.painter().rect_filled(r.shrink2(egui::vec2(0.0, 2.0)), 3.0, ui.visuals().faint_bg_color);
                    ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, format!("⋯  {} {n}", t("строк без изменений:", "lines the same:")), FontId::proportional(12.0), weak);
                    continue;
                }
            };
            ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), row_h), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_height(row_h);
                ui.spacing_mut().item_spacing.x = 0.0;
                let (left, right): (Option<usize>, Option<usize>) = match l {
                    Line::Same(i, j) | Line::Change(i, j) => (Some(*i), Some(*j)),
                    Line::Del(i) => (Some(*i), None),
                    Line::Add(j) => (None, Some(*j)),
                };
                let (wa, wb) = match l {
                    Line::Change(i, j) => diff::words(la[*i], lb[*j]),
                    _ => (Vec::new(), Vec::new()),
                };
                for (side, idx, words, ground) in [(0, left, wa, if matches!(l, Line::Del(_)) { del } else if matches!(l, Line::Change(..)) { chg } else { Color32::TRANSPARENT }), (1, right, wb, if matches!(l, Line::Add(_)) { add } else if matches!(l, Line::Change(..)) { chg } else { Color32::TRANSPARENT })] {
                    ui.add_sized([num_w, 16.0], egui::Label::new(RichText::new(idx.map_or(String::new(), |i| format!("{}", i + 1))).monospace().small().color(weak)));
                    match idx {
                        Some(i) => code_line(ui, if side == 0 { la[i] } else { lb[i] }, &words, ground, word, w - num_w - 6.0),
                        None => {
                            // (A gap where the other side has a line.)
                            let (r, _) = ui.allocate_exact_size(egui::vec2(w - num_w - 6.0, code_h), egui::Sense::hover());
                            ui.painter().rect_filled(r, 2.0, ui.visuals().faint_bg_color);
                        }
                    }
                    if side == 0 {
                        ui.add_space(10.0);
                    }
                }
            });
        }
    });
}

/// The plan each side's last run gave (Oracle: its second result).
fn plan_of(app: &App, key: &str) -> Option<Arc<crate::plan::Plan>> {
    let rt = app.rt.get(key)?;
    rt.results.iter().rev().find(|v| crate::plan::is_plan_sql(&v.sql)).and_then(|v| crate::plan::parse(&v.table)).map(Arc::new)
}

fn delta(a: f64, b: f64) -> (String, Color32) {
    if a <= 0.0 {
        return (String::new(), Color32::GRAY);
    }
    let k = (b - a) / a * 100.0;
    let c = if k.abs() < 1.0 { Color32::GRAY } else if k < 0.0 { crate::ui::GREEN } else { Color32::from_rgb(230, 100, 90) };
    (format!("{}{k:.0}%", if k > 0.0 { "+" } else { "" }), c)
}

/// Both plans, step against step: the steps one side lacks lit, the
/// same steps with how their cost and rows differ.
fn plan_diff(app: &mut App, ui: &mut Ui, tab_id: &str, dark: bool) {
    let (pa, pb) = (plan_of(app, &App::cell_key(tab_id, "L")), plan_of(app, &App::cell_key(tab_id, "R")));
    let (Some(a), Some(b)) = (pa, pb) else {
        ui.label(RichText::new(t("Нажмите «Построить планы» (или Ctrl+E в одном из запросов) — планы обоих появятся здесь", "Press «Explain both» (or Ctrl+E in either query): both plans show here")).weak());
        return;
    };
    let (del, add, _, _) = tints(dark);
    ui.horizontal_wrapped(|ui| {
        for (name, x, y) in [(t("Стоимость", "Cost"), a.total_cost(), b.total_cost())] {
            if let (Some(x), Some(y)) = (x, y) {
                let (d, col) = delta(x, y);
                ui.label(format!("{name}: {} → {}", crate::plan::fmt_num(x), crate::plan::fmt_num(y)));
                ui.label(RichText::new(d).strong().color(col));
                ui.separator();
            }
        }
        let time = |p: &crate::plan::Plan| p.roots.first().and_then(|&r| p.nodes[r].time);
        if let (Some(x), Some(y)) = (time(&a), time(&b)) {
            let (d, col) = delta(x, y);
            ui.label(format!("{}: {} → {}", t("Время", "Time"), crate::plan::fmt_ms(x), crate::plan::fmt_ms(y)));
            ui.label(RichText::new(d).strong().color(col));
            ui.separator();
        }
        let pairs = diff::plans(&a, &b);
        let changed = pairs.iter().filter(|(x, y)| x.is_none() || y.is_none()).count();
        if changed == 0 {
            ui.label(RichText::new(format!("✔ {}", t("Шаги планов те же", "The plans' steps are the same"))).color(crate::ui::GREEN));
        } else {
            ui.label(RichText::new(format!("{} {changed}", t("шагов отличаются:", "steps differ:"))).color(Color32::from_rgb(230, 180, 60)));
        }
        let wa: usize = a.nodes.iter().map(|n| n.warns.len()).sum();
        let wb: usize = b.nodes.iter().map(|n| n.warns.len()).sum();
        if wa + wb > 0 {
            ui.separator();
            ui.label(RichText::new(format!("⚠ {wa} → {wb}")).color(Color32::from_rgb(235, 160, 50))).on_hover_text(t("Мест, на которые стоит посмотреть: слева → справа", "Places worth a look: left → right"));
        }
    });
    ui.add_space(4.0);
    let w = (ui.available_width() - 10.0) / 2.0;
    let pairs = diff::plans(&a, &b);
    let weak = ui.visuals().weak_text_color();
    egui::ScrollArea::vertical().id_salt(("cmp-plan", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        for (x, y) in pairs {
            ui.horizontal(|ui| {
                for (k, (p, i)) in [(&a, x), (&b, y)].into_iter().enumerate() {
                    let other = if k == 0 { y } else { x };
                    let ground = match (i, other) {
                        (Some(_), None) => if k == 0 { del } else { add },
                        _ => Color32::TRANSPARENT,
                    };
                    egui::Frame::NONE.fill(ground).corner_radius(3).show(ui, |ui| {
                        ui.set_width(w);
                        let Some(i) = i else {
                            ui.label(" ");
                            return;
                        };
                        let n = &p.nodes[i];
                        ui.horizontal(|ui| {
                            ui.add_space(4.0 + n.depth as f32 * 16.0);
                            ui.label(RichText::new(&n.op).strong().color(crate::plan::kind_color(crate::plan::kind(&n.op), dark)));
                            if !n.object.is_empty() {
                                ui.label(RichText::new(&n.object).monospace());
                            }
                            if let Some(c) = n.cost {
                                ui.label(RichText::new(crate::plan::fmt_num(c)).small().color(weak));
                            }
                            // The same step's cost, against the left's.
                            if k == 1 {
                                if let (Some(xi), Some(c)) = (x, n.cost) {
                                    if let Some(c0) = a.nodes[xi].cost {
                                        let (d, col) = delta(c0, c);
                                        if col != Color32::GRAY {
                                            ui.label(RichText::new(d).small().strong().color(col));
                                        }
                                    }
                                }
                            }
                            if !n.warns.is_empty() {
                                ui.label(RichText::new("⚠").color(Color32::from_rgb(235, 160, 50))).on_hover_text(n.warns.join("\n"));
                            }
                        });
                    });
                    if k == 0 {
                        ui.add_space(10.0);
                    }
                }
            });
        }
    });
}

/// A value shown in a cell (NULL told apart).
fn val(v: &Option<String>) -> RichText {
    match v {
        Some(s) => RichText::new(crate::app::head(s, 80)).monospace(),
        None => RichText::new("NULL").italics().weak(),
    }
}

/// Both results compared: the columns one lacks, the rows only one has,
/// the fields that differ.
fn data_diff(app: &mut App, ui: &mut Ui, tab_id: &str, key: &str, dark: bool) {
    let (kl, kr) = (App::cell_key(tab_id, "L"), App::cell_key(tab_id, "R"));
    let last = |k: &str| app.rt.get(k).and_then(|r| r.results.last()).map(|v| (v.table.clone(), v.table.more || v.cursor.is_some()));
    let (Some((l, lmore)), Some((r, rmore))) = (last(&kl), last(&kr)) else {
        ui.label(RichText::new(t("Нажмите «Выполнить и сравнить» (или Ctrl+Enter в одном из запросов) — здесь будет, чем отличаются результаты", "Press «Run and compare» (or Ctrl+Enter in either query): what differs in the results shows here")).weak());
        return;
    };
    let keys: Vec<String> = key.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    // (Worked out once per pair of results and key.)
    let id = egui::Id::new(("cmp-data", tab_id, l.rows.len(), r.rows.len(), key, l.cols.len(), r.cols.len(), l.rows.first().cloned(), r.rows.first().cloned()));
    let d: Arc<diff::DataDiff> = match ui.ctx().data(|m| m.get_temp(id)) {
        Some(d) => d,
        None => {
            let d = Arc::new(diff::data(&l, &r, &keys));
            ui.ctx().data_mut(|m| m.insert_temp(id, d.clone()));
            d
        }
    };
    let (del, add, chg, _) = tints(dark);
    let orange = Color32::from_rgb(230, 180, 60);
    ui.horizontal_wrapped(|ui| {
        if d.equal() {
            ui.label(RichText::new(format!("✔ {} ({} {})", t("Результаты совпадают", "The results are the same"), d.same, t("строк", "rows"))).strong().color(crate::ui::GREEN));
        } else {
            ui.label(RichText::new(format!("{} {}", t("совпадает строк:", "rows the same:"), d.same)).weak());
            ui.label(RichText::new(format!("{} {}", t("отличаются:", "differ:"), d.changed.len())).strong().color(orange));
            ui.label(RichText::new(format!("{} {}", t("только слева:", "only left:"), d.only_left.len())).strong().color(Color32::from_rgb(230, 100, 90)));
            ui.label(RichText::new(format!("{} {}", t("только справа:", "only right:"), d.only_right.len())).strong().color(crate::ui::GREEN));
        }
        ui.separator();
        let how = if d.whole_row { t("строки целиком", "whole rows").to_string() } else { d.key.join(", ") };
        ui.label(RichText::new(format!("{} {how}{}", t("ключ:", "key:"), if d.key_auto { t(" (сам)", " (by itself)") } else { "" })).small().weak());
        if d.repeated > 0 {
            ui.label(RichText::new(format!("⚠ {} {}", d.repeated, t("повторов ключа справа — сопоставлены по порядку", "repeated keys on the right — matched in order"))).small().color(orange));
        }
    });
    if lmore || rmore {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("⚠ {}", t("Сравниваются загруженные строки — у результата есть ещё", "The rows loaded are compared: a result has more"))).small().color(orange));
            if ui.small_button(t("Загрузить все", "Load all")).clicked() {
                for k in [&kl, &kr] {
                    let i = app.rt.get(k).map_or(0, |r| r.results.len().saturating_sub(1));
                    if app.rt.get(k).and_then(|r| r.results.last()).is_some_and(|v| v.cursor.is_some() && v.loading.is_none()) {
                        app.fetch_more(k, i, true);
                    }
                }
            }
        });
    }
    if !d.only_left_cols.is_empty() || !d.only_right_cols.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t("Колонки:", "Columns:")).strong());
            for c in &d.only_left_cols {
                ui.label(RichText::new(format!("− {c}")).monospace().background_color(del)).on_hover_text(t("Только слева", "Only on the left"));
            }
            for c in &d.only_right_cols {
                ui.label(RichText::new(format!("+ {c}")).monospace().background_color(add)).on_hover_text(t("Только справа", "Only on the right"));
            }
        });
    }
    ui.add_space(4.0);
    let key_cols: Vec<usize> = d.key.iter().filter_map(|k| l.cols.iter().position(|c| c.name.eq_ignore_ascii_case(k))).collect();
    let key_text = |row: &Vec<Option<String>>| key_cols.iter().map(|&i| row.get(i).cloned().flatten().unwrap_or_else(|| "NULL".into())).collect::<Vec<_>>().join(", ");
    const MAX: usize = 500;
    egui::ScrollArea::both().id_salt(("cmp-data-scroll", tab_id)).auto_shrink([false, false]).show(ui, |ui| {
        if !d.changed.is_empty() {
            egui::CollapsingHeader::new(RichText::new(format!("≠ {} ({})", t("Отличаются поля", "Fields differ"), d.changed.len())).strong().color(orange)).id_salt("cmp-changed").default_open(true).show(ui, |ui| {
                egui::Grid::new("cmp-changed-grid").striped(true).num_columns(4).spacing([14.0, 3.0]).show(ui, |ui| {
                    ui.label(RichText::new(if d.whole_row { t("строка", "row") } else { t("ключ", "key") }).weak());
                    ui.label(RichText::new(t("поле", "field")).weak());
                    ui.label(RichText::new(t("слева", "left")).weak());
                    ui.label(RichText::new(t("справа", "right")).weak());
                    ui.end_row();
                    for ch in d.changed.iter().take(MAX) {
                        for (k, (col, a, b)) in ch.cells.iter().enumerate() {
                            ui.label(if k == 0 { RichText::new(key_text(&l.rows[ch.left])).monospace().strong() } else { RichText::new("") });
                            ui.label(RichText::new(col).monospace());
                            ui.label(val(a).background_color(chg));
                            ui.label(val(b).background_color(chg));
                            ui.end_row();
                        }
                    }
                });
                if d.changed.len() > MAX {
                    ui.label(RichText::new(format!("… {} {}", d.changed.len() - MAX, t("ещё", "more"))).weak());
                }
            });
        }
        for (title, rows, t_, ground, color) in [
            (t("Есть только слева", "Only on the left"), &d.only_left, &l, del, Color32::from_rgb(230, 100, 90)),
            (t("Есть только справа", "Only on the right"), &d.only_right, &r, add, crate::ui::GREEN),
        ] {
            if rows.is_empty() {
                continue;
            }
            egui::CollapsingHeader::new(RichText::new(format!("{} ({})", title, rows.len())).strong().color(color)).id_salt(("cmp-only", title)).default_open(true).show(ui, |ui| {
                egui::Grid::new(("cmp-only-grid", title)).striped(true).num_columns(t_.cols.len()).spacing([14.0, 3.0]).show(ui, |ui| {
                    for c in &t_.cols {
                        ui.label(RichText::new(&c.name).weak());
                    }
                    ui.end_row();
                    for &k in rows.iter().take(MAX) {
                        for v in &t_.rows[k] {
                            ui.label(val(v).background_color(ground));
                        }
                        ui.end_row();
                    }
                });
                if rows.len() > MAX {
                    ui.label(RichText::new(format!("… {} {}", rows.len() - MAX, t("ещё", "more"))).weak());
                }
            });
        }
    });
}
