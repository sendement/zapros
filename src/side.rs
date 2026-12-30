//! The left panel: the databases' objects (each level loaded in the
//! background when opened) or the project folder's files.

use std::path::{Path, PathBuf};

use egui::{Color32, RichText};

use crate::app::{App, Node};
use crate::db::{Kind, Obj, ObjKind, Req};
use crate::i18n::t;
use crate::sql::complete::quote;

pub fn folder_label(key: &str) -> &'static str {
    match key {
        "tables" => t("Таблицы", "Tables"),
        "views" => t("Представления", "Views"),
        "matviews" => t("Мат. представления", "Materialized views"),
        "functions" => t("Функции", "Functions"),
        "procedures" => t("Процедуры", "Procedures"),
        "packages" => t("Пакеты", "Packages"),
        "sequences" => t("Последовательности", "Sequences"),
        "triggers" => t("Триггеры", "Triggers"),
        "types" => t("Типы", "Types"),
        "synonyms" => t("Синонимы", "Synonyms"),
        "jobs" => t("Джобы", "Jobs"),
        "events" => t("События", "Events"),
        "dictionaries" => t("Словари", "Dictionaries"),
        "columns" => t("Колонки", "Columns"),
        "keys" => t("Ключи и ограничения", "Keys and constraints"),
        "indexes" => t("Индексы", "Indexes"),
        _ => "…",
    }
}

pub fn panel(app: &mut App, ui: &mut egui::Ui) {
    // Full height, its top row (icons) level with the workspace tabs.
    let frame = egui::Frame::NONE.fill(crate::ui::backdrop(ui.visuals())).inner_margin(egui::Margin { left: 6, right: 6, top: 0, bottom: 4 });
    // (No line drawn at its edge under the pointer: egui takes its look
    // from the parent's hovered / active strokes, hidden here meanwhile.)
    let own = ui.style().clone();
    {
        let w = &mut ui.style_mut().visuals.widgets;
        w.hovered.fg_stroke = egui::Stroke::NONE;
        w.active.fg_stroke = egui::Stroke::NONE;
    }
    let inner_style = own.clone();
    // Put away by its button, a double click on its edge, or its edge
    // pulled well past the narrowest (dragged back out from the window's
    // edge: there again).
    // (A small window: as wide as leaves the sheet room; beside the chat
    // with no room at all, put away for now — not for good.)
    let fit = crate::ui::fit(app, ui.ctx());
    let mut open = !app.session.side_hidden && !fit.side_hide;
    let resize = egui::Id::new("side").with("__resize");
    let left = ui.available_rect_before_wrap().left();
    if open {
        crate::ui::panel_width(ui.ctx(), egui::Id::new("side"), fit.side_w, true);
    }
    let r = egui::Panel::left("side").frame(frame).show_separator_line(false).resizable(true).default_size(app.session.side_width.min(fit.side_max)).size_range(240.0_f32.min(fit.side_max)..=fit.side_max).show_collapsible(ui, &mut open, |ui| {
        ui.set_style(inner_style);
        // (The gap above the icons on a whole pixel: see icon_bar.)
        ui.add_space(crate::ui::snap(ui.ctx(), 6.0));
        crate::ui::icon_bar(app, ui);
        // The list on a card of its own: no edge, rounded, as tall as the
        // sheet beside it (its top and bottom from the last frame).
        let max = ui.max_rect();
        let sheet = ui.ctx().data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY)));
        let (top, bottom) = sheet.map_or((ui.cursor().top(), max.bottom() - 22.0), |s| (s.top(), s.bottom()));
        let card = egui::Rect::from_min_max(egui::pos2(max.left(), top), egui::pos2(max.right(), bottom.max(top + 40.0)));
        ui.painter().rect_filled(card, crate::ui::SHEET_R, crate::ui::card(ui.visuals()));
        let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(card.shrink2(egui::vec2(7.0, 7.0))).layout(egui::Layout::top_down(egui::Align::Min)));
        inner.set_clip_rect(card.shrink(1.0).intersect(ui.clip_rect()));
        for st in [egui::TextStyle::Body, egui::TextStyle::Button] {
            if let Some(f) = inner.style_mut().text_styles.get_mut(&st) {
                f.size += 1.5;
            }
        }
        if app.session.side_sessions {
            crate::sessions_ui::list(app, &mut inner)
        } else if app.session.side_boards {
            boards(app, &mut inner)
        } else if app.session.side_files {
            files(app, &mut inner)
        } else {
            databases(app, &mut inner)
        }
        ui.allocate_rect(egui::Rect::from_min_max(ui.cursor().min, egui::pos2(max.right(), card.bottom())), egui::Sense::hover());
    });
    ui.set_style(own);
    // (egui puts it away as soon as it's narrower than it may be: only
    // when pulled a good way further.)
    let pulled = ui.ctx().read_response(resize).filter(|r| r.dragged() || r.drag_stopped()).and_then(|r| r.interact_pointer_pos());
    if !open && !app.session.side_hidden && pulled.is_some_and(|p| p.x - left > SIDE_AWAY) {
        open = true;
    }
    if fit.side_hide {
        return;
    }
    if open == app.session.side_hidden {
        app.session.side_hidden = !open;
        app.touch();
    }
    // (Its width while sliding in or out isn't its own.)
    let animating = ui.ctx().animate_bool_responsive(egui::Id::new("side").with("animation"), open) < 1.0;
    // (Its own width as the user pulls it; not as a small window squeezes it.)
    let pulling = ui.ctx().read_response(resize).is_some_and(|r| r.dragged() || r.drag_stopped());
    if let Some(r) = r.filter(|_| open && !animating && pulling) {
        let w = r.response.rect.width();
        if (w - app.session.side_width).abs() > 1.0 {
            app.session.side_width = w;
            app.touch();
        }
    }
}

/// How narrow the side panel gets pulled before it's put away.
const SIDE_AWAY: f32 = 120.0;

/// How an object is written in SQL (schema-qualified where there are schemas).
fn qualified(kind: Kind, path: &[String], name: &str) -> String {
    let d = kind.dialect();
    let bare = name.split('(').next().unwrap_or(name);
    match kind {
        Kind::Sqlite => quote(bare, d),
        _ if path.len() >= 2 && path[0] != "jobs" && path[0] != "functions" => format!("{}.{}", quote(&path[0], d), quote(bare, d)),
        _ => quote(bare, d),
    }
}

fn first_rows(kind: Kind, rel: &str) -> String {
    match kind {
        Kind::Oracle => format!("SELECT *\n  FROM {rel}\n FETCH FIRST 200 ROWS ONLY"),
        _ => format!("SELECT *\n  FROM {rel}\n LIMIT 200"),
    }
}

fn insert_at_cursor(app: &mut App, s: &str) {
    if app.refuse_locked() {
        return;
    }
    let id = app.tab().id.clone();
    let at = app.rt.get(&id).and_then(|r| r.ed.cursor).map_or(app.tab().text.len(), |c| c.0.min(app.tab().text.len()));
    app.tab_mut().text.insert_str(at, s);
    let rt = app.rt.entry(id).or_default();
    rt.ed.goto = Some(at + s.len());
    app.touch();
}

fn databases(app: &mut App, ui: &mut egui::Ui) {
    // The button first (right to left), the field takes what's left: it
    // never pushes the panel wider.
    let row = egui::Vec2::new(ui.available_width(), ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button("➕").on_hover_text(t("Новое подключение", "New connection")).clicked() {
            app.conn_edit = Some(crate::dialogs::ConnEdit::new(None));
        }
        schemas_button(app, ui);
        ui.add(egui::TextEdit::singleline(&mut app.tree_filter).id(egui::Id::new("tree-filter")).hint_text(t("🔎 поиск объектов в базах", "🔎 find objects in the databases")).desired_width(ui.available_width()))
            .on_hover_text(t("От двух букв — поиск по всей базе (во всех схемах, кроме скрытых), а не только по раскрытому", "Two letters or more: the whole database is searched (every schema shown), not just what's open"));
    });
    app.tree_nav.begin();
    egui::ScrollArea::both().id_salt("db-tree").auto_shrink([false, false]).show(ui, |ui| tree_rows(app, ui));
    app.tree_nav.end();
}

/// The connections and what's open under them (a board's library shows
/// them too).
pub fn tree_rows(app: &mut App, ui: &mut egui::Ui) {
    let ctx = ui.ctx().clone();
    {
        ui.spacing_mut().item_spacing.y = 1.0;
        if app.conns.list.is_empty() {
            ui.add_space(20.0);
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(t("Подключений пока нет", "No connections yet")).weak());
                if ui.button(t("Добавить подключение…", "Add a connection…")).clicked() {
                    app.conn_edit = Some(crate::dialogs::ConnEdit::new(None));
                }
            });
        }
        let specs = app.conns.list.clone();
        for spec in specs {
            let key = (spec.id.clone(), Vec::<String>::new());
            let open = app.open_nodes.contains(&key);
            let (dot, tip) = crate::ui::conn_dot(app, &spec.id);
            let bg = ui.painter().add(egui::Shape::Noop);
            let r = ui
                .horizontal(|ui| {
                    let arrow = crate::ui::chevron(ui, open);
                    ui.colored_label(dot, "●");
                    if let Some(c) = spec.color {
                        ui.colored_label(crate::editor::rgb(c), "▌");
                    }
                    let name = ui.add(egui::Label::new(RichText::new(spec.title()).strong()).sense(egui::Sense::click()).selectable(false));
                    ui.label(RichText::new(spec.kind.name()).small().weak());
                    if let Some(w) = app.pw_soon(&spec.id) {
                        ui.label(RichText::new("⚠").small().color(Color32::from_rgb(230, 160, 50))).on_hover_text(format!("{} {w}", t("Пароль", "The password")));
                    }
                    (arrow, name)
                });
            let lit = app.area == crate::nav::Area::Tree;
            let act = app.tree_nav.row(ui, bg, key.clone(), 0, false, open, r.response.rect, lit);
            let (arrow, name) = r.inner;
            let name = name.on_hover_text(tip);
            if arrow.clicked() || name.clicked() {
                app.tree_nav.cursor = Some(key.clone());
                app.area = crate::nav::Area::Tree;
            }
            use crate::nav::TreeAct;
            if act == Some(TreeAct::Beside) {
                app.new_tab(None, String::new(), Some(spec.id.clone()));
            }
            if arrow.clicked() || name.double_clicked() || matches!(act, Some(TreeAct::Enter)) || (act == Some(TreeAct::Open) && !open) || (act == Some(TreeAct::Close) && open) {
                if open {
                    app.open_nodes.remove(&key);
                } else {
                    app.open_nodes.insert(key.clone());
                    if app.ensure_live(&ctx, &spec.id, None) && !app.tree.contains_key(&key) {
                        app.request_children(&spec.id, Vec::new());
                    }
                }
            }
            crate::nav::menu(&name, act == Some(TreeAct::Menu), |ui| {
                let on = app.live.contains_key(&spec.id);
                if !on && ui.button(t("Подключиться", "Connect")).clicked() {
                    app.open_nodes.insert(key.clone());
                    app.ensure_live(&ctx, &spec.id, None);
                    ui.close();
                }
                if on && ui.button(t("Переподключиться", "Reconnect")).clicked() {
                    app.leave(&ctx, &spec.id, crate::app::TxThen::Reconnect);
                    ui.close();
                }
                if on && ui.button(t("Отключиться", "Disconnect")).clicked() {
                    app.leave(&ctx, &spec.id, crate::app::TxThen::Disconnect);
                    ui.close();
                }
                if on && ui.button(t("Обновить дерево и подсказки", "Refresh tree and hints")).clicked() {
                    app.mark_stale(&spec.id, &[]);
                    app.request_children(&spec.id, Vec::new());
                    app.refresh_relations(&spec.id);
                    ui.close();
                }
                if ui.button(t("Всю базу на доску", "The whole database on the board")).on_hover_text(t("Все схемы: каждая в своей зоне, таблицы со связями ключей", "Every schema in a zone of its own, tables with their keys' links")).clicked() {
                    crate::board_ui::schema_to_board(app, &spec.id, None);
                    ui.close();
                }
                ui.separator();
                if ui.button(t("Новый скрипт с ним", "New script on it")).clicked() {
                    app.new_tab(None, String::new(), Some(spec.id.clone()));
                    ui.close();
                }
                if ui.button(t("Сделать подключением пространства", "Make the workspace's connection")).clicked() {
                    app.ws_mut().conn = Some(spec.id.clone());
                    app.touch();
                    ui.close();
                }
                if spec.kind != crate::db::Kind::Sqlite && ui.button(t("Сменить пароль…", "Change the password…")).clicked() {
                    app.change_password(&spec.id, false);
                    ui.close();
                }
                if ui.button(t("Изменить…", "Edit…")).clicked() {
                    app.conn_edit = Some(crate::dialogs::ConnEdit::new(Some(spec.clone())));
                    ui.close();
                }
                if ui.button(t("Копия подключения", "Duplicate")).clicked() {
                    let mut s = spec.clone();
                    s.id = crate::db::new_id();
                    s.name = format!("{} (2)", spec.title());
                    s.save_password = false;
                    app.conn_edit = Some(crate::dialogs::ConnEdit::new(Some(s)));
                    ui.close();
                }
            });
            // (Searching: what it found shows, open or not.)
            if open || (!app.tree_search.q.is_empty() && app.tree_search.hits.contains_key(&spec.id)) {
                ui.indent(("conn", &spec.id), |ui| {
                    if app.tree_search.q.is_empty() {
                        children(app, ui, &spec.id, spec.kind, Vec::new())
                    } else {
                        found(app, ui, &spec.id)
                    }
                });
            }
        }
    }
}

/// Kinds a board can hold.
fn boardable(k: ObjKind) -> bool {
    matches!(k, ObjKind::Table | ObjKind::View | ObjKind::MatView | ObjKind::Function | ObjKind::Procedure | ObjKind::Package | ObjKind::Dictionary)
}

/// What's dragged from the tree, under the pointer.
pub fn drag_ghost(ctx: &egui::Context, name: &str) {
    let Some(p) = ctx.pointer_latest_pos() else { return };
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("tree-drag")));
    let v = ctx.global_style().visuals.clone();
    let g = painter.layout_no_wrap(name.to_string(), egui::FontId::proportional(13.0), v.strong_text_color());
    let r = egui::Rect::from_min_size(p + egui::vec2(14.0, 10.0), g.size() + egui::vec2(12.0, 6.0));
    painter.rect_filled(r, 5.0, v.window_fill);
    painter.rect_stroke(r, 5.0, v.selection.stroke, egui::StrokeKind::Middle);
    painter.galley(r.min + egui::vec2(6.0, 3.0), g, v.strong_text_color());
}

/// The boards: a row each (a click opens it), "New board" above.
fn boards(app: &mut App, ui: &mut egui::Ui) {
    let rename_id = egui::Id::new("board-rename");
    ui.horizontal_wrapped(|ui| {
        if ui.button(format!("➕ {}", t("Новая доска", "New board"))).clicked() {
            let id = app.new_board();
            let name = app.boards.name(&id);
            ui.ctx().data_mut(|d| d.insert_temp(rename_id, Some((id, name, 3u8))));
        }
        if ui.button(format!("➕ {}", t("Новый дашборд", "New dashboard"))).on_hover_text(t("Графики, числа и таблицы из запросов вкладок и ноутбуков, на сетке, с обновлением по времени", "Charts, numbers and tables from the tabs' and notebooks' queries, on a grid, refreshed on time")).clicked() {
            let id = app.new_dash();
            let name = app.dashes.name(&id);
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("dash-rename"), Some((id, name, 3u8))));
        }
    });
    ui.add_space(4.0);
    for (archive, name, tip) in [(false, t("Канбан", "Kanban"), t("Пространства и вкладки карточками по статусам", "Workspaces and tabs as cards by their status")), (true, t("Архив", "Archive"), t("Закрытые вкладки и пространства", "Closed tabs and workspaces"))] {
        let on = app.tab().kanban && app.kanban.archive == archive;
        if ui.add(egui::Button::selectable(on, name).frame_when_inactive(false)).on_hover_text(tip).clicked() {
            app.open_kanban(archive);
        }
    }
    ui.separator();
    let mut rename: Option<(String, String, u8)> = ui.ctx().data(|d| d.get_temp(rename_id)).flatten();
    let open_id = app.tab().board.clone();
    let mut delete = None;
    let mut done_rename = None;
    egui::ScrollArea::vertical().id_salt("boards").auto_shrink([false, false]).show(ui, |ui| {
        if app.boards.list.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new(t("Досок пока нет. На доске рисуют блок-схемы, набрасывают таблицы со связями, кладут ноутбуки и объекты баз и пишут к ним заметки.", "No boards yet. On a board you draw flowcharts, sketch tables with their links, put notebooks and database objects and write notes by them.")).weak());
        }
        for (id, name) in app.boards.list.clone() {
            if let Some((rid, text, fresh)) = rename.as_mut().filter(|r| r.0 == id) {
                let r = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
                // (A few frames: the click that made it lets go meanwhile.)
                if *fresh > 0 {
                    if !r.has_focus() {
                        r.request_focus();
                    }
                    *fresh -= 1;
                }
                if r.lost_focus() && *fresh == 0 {
                    let keep = !ui.input(|i| i.key_pressed(egui::Key::Escape));
                    done_rename = Some((rid.clone(), text.clone(), keep));
                }
                continue;
            }
            let on = open_id.as_deref() == Some(id.as_str());
            let r = ui.horizontal(|ui| {
                let (ic, _) = ui.allocate_exact_size(egui::Vec2::new(16.0, 16.0), egui::Sense::hover());
                let c = ui.visuals().weak_text_color();
                ui.painter().rect_stroke(egui::Rect::from_center_size(ic.center(), egui::Vec2::new(13.0, 10.0)), 2.0, egui::Stroke::new(1.2, c), egui::StrokeKind::Middle);
                ui.painter().line_segment([ic.center() + egui::Vec2::new(-3.0, -1.0), ic.center() + egui::Vec2::new(3.0, 2.0)], egui::Stroke::new(1.2, c));
                ui.add(egui::Button::selectable(on, &name).frame_when_inactive(false))
            }).inner;
            if r.clicked() {
                app.open_board(&id);
            }
            if r.double_clicked() {
                rename = Some((id.clone(), name.clone(), 3));
            }
            r.context_menu(|ui| {
                if ui.button(t("Открыть", "Open")).clicked() {
                    app.open_board(&id);
                    ui.close();
                }
                if ui.button(t("Переименовать", "Rename")).clicked() {
                    rename = Some((id.clone(), name.clone(), 3));
                    ui.close();
                }
                if ui.button(t("Копия доски", "Duplicate")).clicked() {
                    if let Some(o) = app.boards.get(&id) {
                        let mut b = o.board.clone();
                        b.id = crate::db::new_id();
                        b.name = format!("{name} (2)");
                        let _ = crate::board::save(&b);
                        app.boards.list = crate::board::list();
                    }
                    ui.close();
                }
                ui.separator();
                if ui.add(crate::ui::tinted(t("Удалить доску", "Delete the board").into(), crate::ui::RED)).clicked() {
                    delete = Some(id.clone());
                    ui.close();
                }
            });
        }
        dashes(app, ui);
    });
    if let Some((id, name, keep)) = done_rename {
        if keep && !name.trim().is_empty() {
            app.rename_board(&id, name.trim());
        }
        rename = None;
    }
    if let Some(id) = delete {
        app.delete_board(&id);
    }
    ui.ctx().data_mut(|d| d.insert_temp(rename_id, rename));
}

/// The dashboards, under the boards: a row each.
fn dashes(app: &mut App, ui: &mut egui::Ui) {
    if app.dashes.list.is_empty() {
        return;
    }
    let rename_id = egui::Id::new("dash-rename");
    let mut rename: Option<(String, String, u8)> = ui.ctx().data(|d| d.get_temp(rename_id)).flatten();
    let open_id = app.tab().dash.clone();
    let mut delete = None;
    let mut done_rename = None;
    ui.add_space(8.0);
    ui.label(RichText::new(t("Дашборды", "Dashboards")).strong());
    for (id, name) in app.dashes.list.clone() {
        if let Some((rid, text, fresh)) = rename.as_mut().filter(|r| r.0 == id) {
            let r = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
            if *fresh > 0 {
                if !r.has_focus() {
                    r.request_focus();
                }
                *fresh -= 1;
            }
            if r.lost_focus() && *fresh == 0 {
                let keep = !ui.input(|i| i.key_pressed(egui::Key::Escape));
                done_rename = Some((rid.clone(), text.clone(), keep));
            }
            continue;
        }
        let on = open_id.as_deref() == Some(id.as_str());
        let r = ui.horizontal(|ui| {
            let (ic, _) = ui.allocate_exact_size(egui::Vec2::new(16.0, 16.0), egui::Sense::hover());
            let c = ui.visuals().weak_text_color();
            crate::dash_ui::chart_icon(ui.painter(), egui::Rect::from_center_size(ic.center(), egui::Vec2::new(12.0, 10.0)), crate::dash::Chart::Bars, c);
            ui.add(egui::Button::selectable(on, &name).frame_when_inactive(false))
        }).inner;
        if r.clicked() {
            app.open_dash(&id);
        }
        if r.double_clicked() {
            rename = Some((id.clone(), name.clone(), 3));
        }
        r.context_menu(|ui| {
            if ui.button(t("Открыть", "Open")).clicked() {
                app.open_dash(&id);
                ui.close();
            }
            if ui.button(t("Переименовать", "Rename")).clicked() {
                rename = Some((id.clone(), name.clone(), 3));
                ui.close();
            }
            if ui.button(t("Копия дашборда", "Duplicate")).clicked() {
                if let Some(d) = app.dashes.get(&id) {
                    let mut d = d.clone();
                    d.id = crate::db::new_id();
                    d.name = format!("{name} (2)");
                    let _ = crate::dash::save(&d);
                    app.dashes.list = crate::dash::list();
                }
                ui.close();
            }
            ui.separator();
            if ui.add(crate::ui::tinted(t("Удалить дашборд", "Delete the dashboard").into(), crate::ui::RED)).clicked() {
                delete = Some(id.clone());
                ui.close();
            }
        });
    }
    if let Some((id, name, keep)) = done_rename {
        if keep && !name.trim().is_empty() {
            app.rename_dash(&id, name.trim());
        }
        rename = None;
    }
    if let Some(id) = delete {
        app.delete_dash(&id);
    }
    ui.ctx().data_mut(|d| d.insert_temp(rename_id, rename));
}

/// An object kind's icon in the tree: the pack's (in the kind's colour),
/// or the symbol.
fn kind_icon(app: &App, ui: &mut egui::Ui, k: ObjKind) {
    let weak = ui.visuals().weak_text_color();
    let p = if ui.visuals().dark_mode { &app.settings.dark } else { &app.settings.light };
    let c = if app.settings.icon_colors { crate::icons::kind_color(k, p, weak) } else { weak };
    let size = (ui.text_style_height(&egui::TextStyle::Body) - 1.0).max(12.0);
    match crate::icons::image(crate::icons::Ic::of(k), size, c) {
        Some(img) => {
            ui.add(img);
        }
        None => {
            ui.label(RichText::new(k.icon()).weak());
        }
    }
}

/// A file's or folder's icon in the files panel.
fn file_icon(ui: &mut egui::Ui, ic: crate::icons::Ic, glyph: &str, c: Color32) {
    let size = (ui.text_style_height(&egui::TextStyle::Body) - 1.0).max(12.0);
    match crate::icons::image(ic, size, c) {
        Some(img) => {
            ui.add(img);
        }
        None => {
            ui.label(RichText::new(glyph).color(c));
        }
    }
}

/// What the search of the database by name found on this connection:
/// a row each (by schema); double-click — its code, Ctrl+click — beside
/// (a table or a job: its designer).
fn found(app: &mut App, ui: &mut egui::Ui, conn: &str) {
    let hits = match app.tree_search.hits.get(conn) {
        None => {
            ui.label(RichText::new(t("не подключено — поиск по базе после подключения", "not connected: the search comes once connected")).weak().small());
            return;
        }
        Some(None) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(RichText::new(t("ищу…", "searching…")).weak());
            });
            return;
        }
        Some(Some(Err(e))) => {
            ui.colored_label(Color32::from_rgb(230, 80, 80), crate::app::head(e, 160));
            return;
        }
        Some(Some(Ok(v))) => v.clone(),
    };
    let shown = app.session.schema_filters.get(conn).cloned().unwrap_or_default();
    let mut hits: Vec<_> = hits.into_iter().filter(|f| f.schema.is_empty() || shown.shows(&f.schema)).collect();
    if hits.is_empty() {
        ui.label(RichText::new(t("ничего не нашлось", "nothing found")).weak().small());
        return;
    }
    // (The likeliest were kept; shown by schema.)
    let more = hits.len() > crate::db::FIND_MAX;
    hits.truncate(crate::db::FIND_MAX);
    hits.sort_by(|a, b| a.schema.cmp(&b.schema));
    let mut last_schema = None;
    for f in hits {
        if !f.schema.is_empty() && last_schema.as_deref() != Some(f.schema.as_str()) {
            ui.label(RichText::new(&f.schema).small().weak());
            last_schema = Some(f.schema.clone());
        }
        let bg = ui.painter().add(egui::Shape::Noop);
        let row = ui.horizontal(|ui| {
            ui.add_space(8.0);
            kind_icon(app, ui, f.kind);
            ui.add(egui::Label::new(&f.name).sense(egui::Sense::click()).selectable(false))
        });
        let key = (conn.to_string(), f.path.clone());
        let act = app.tree_nav.row(ui, bg, key.clone(), 1, true, false, row.response.rect, app.area == crate::nav::Area::Tree);
        let r = row.inner;
        if r.clicked() {
            app.tree_nav.cursor = Some(key);
            app.area = crate::nav::Area::Tree;
        }
        let title = f.name.split('(').next().unwrap_or(&f.name).to_string();
        let ctrl = (r.clicked() && ui.input(|i| i.modifiers.command)) || act == Some(crate::nav::TreeAct::Beside);
        if ctrl {
            match f.kind {
                ObjKind::Table | ObjKind::Job => app.open_object(conn, f.path.clone(), f.kind, title.clone()),
                k => app.open_source_next(conn, f.path.clone(), k, title.clone()),
            }
        } else if (r.double_clicked() || act == Some(crate::nav::TreeAct::Enter)) && f.kind.has_source() {
            app.open_source_next(conn, f.path.clone(), f.kind, title.clone());
        }
        r.on_hover_text(t("Двойной щелчок — код, Ctrl+щелчок — во вкладке рядом", "Double-click: code; Ctrl+click: in a tab beside"));
    }
    if more {
        ui.label(RichText::new(t("нашлось больше — уточните имя", "there are more: narrow the name down")).weak().small());
    }
}

/// The schemas / databases each connection's tree shows: all but those
/// ticked off, or only those picked.
fn schemas_button(app: &mut App, ui: &mut egui::Ui) {
    let any = app.session.schema_filters.values().any(|f| f.active());
    let c = if any { ui.visuals().hyperlink_color } else { ui.visuals().text_color() };
    let b = match crate::icons::image(crate::icons::Ic::Filter, 15.0, c) {
        Some(img) => egui::Button::image(img),
        None => egui::Button::new(RichText::new("⛃").color(c)),
    };
    let tip = t("Какие схемы / базы показывать", "Which schemas / databases to show");
    let r = ui.add(b.selected(any));
    r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip));
    let r = r.on_hover_text(tip);
    // (Many connections, many schemas: the menu scrolls within the window.)
    let room = (ui.ctx().content_rect().bottom() - r.rect.bottom() - 24.0).max(160.0);
    egui::Popup::menu(&r).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        ui.set_min_width(260.0);
        egui::ScrollArea::vertical().id_salt("schemas-all").max_height(room).min_scrolled_height(room).show(ui, |ui| schemas_menu(app, ui));
    });
}

fn schemas_menu(app: &mut App, ui: &mut egui::Ui) {
    {
        let mut changed = false;
        let specs = app.conns.list.clone();
        let mut none = true;
        for spec in specs {
            let Some(crate::app::Node::Ready(items)) = app.tree.get(&(spec.id.clone(), Vec::new())) else { continue };
            let names: Vec<String> = items.iter().filter(|o| matches!(o.kind, ObjKind::Schema | ObjKind::Database)).map(|o| o.name.clone()).collect();
            if names.is_empty() {
                continue;
            }
            none = false;
            ui.label(RichText::new(spec.title()).strong());
            let f = app.session.schema_filters.entry(spec.id.clone()).or_default();
            ui.horizontal(|ui| {
                changed |= ui.radio_value(&mut f.only, false, t("скрывать отмеченные", "hide the ticked")).changed();
                changed |= ui.radio_value(&mut f.only, true, t("только отмеченные", "only the ticked")).changed();
            });
            egui::ScrollArea::vertical().id_salt(("schemas", &spec.id)).max_height(240.0).min_scrolled_height(240.0).show(ui, |ui| {
                for n in &names {
                    let mut on = f.names.contains(n);
                    if ui.checkbox(&mut on, n).changed() {
                        if on {
                            f.names.push(n.clone());
                        } else {
                            f.names.retain(|x| x != n);
                        }
                        changed = true;
                    }
                }
            });
            ui.horizontal(|ui| {
                if ui.small_button(t("снять все", "untick all")).clicked() {
                    f.names.clear();
                    changed = true;
                }
                if ui.small_button(t("отметить все", "tick all")).clicked() {
                    f.names = names.clone();
                    changed = true;
                }
            });
            ui.separator();
        }
        if none {
            ui.label(RichText::new(t("Раскройте подключение — здесь появятся его схемы", "Open a connection: its schemas show here")).weak());
        }
        if changed {
            app.touch();
        }
    }
}

fn matches_filter(app: &App, o: &Obj) -> bool {
    let f = app.tree_filter.trim().to_lowercase();
    f.is_empty() || o.kind == ObjKind::Folder || o.kind == ObjKind::Schema || o.kind == ObjKind::Database || o.name.to_lowercase().contains(&f)
}

fn children(app: &mut App, ui: &mut egui::Ui, conn: &str, kind: Kind, path: Vec<String>) {
    let key = (conn.to_string(), path.clone());
    // Shown from before: looked at again (the old list stays till then).
    if app.tree_stale.contains(&key) && app.live.contains_key(conn) {
        app.request_children(conn, path.clone());
    }
    let items = match app.tree.get(&key) {
        None => {
            if app.live.contains_key(conn) {
                app.request_children(conn, path);
            }
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(RichText::new(t("загрузка…", "loading…")).weak());
            });
            return;
        }
        Some(Node::Loading) => {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new().size(12.0));
                ui.label(RichText::new(t("загрузка…", "loading…")).weak());
            });
            return;
        }
        Some(Node::Failed(e)) => {
            let e = e.clone();
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(Color32::from_rgb(230, 80, 80), crate::app::head(&e, 160)).on_hover_text(&e);
                if ui.button("↻").clicked() {
                    app.request_children(conn, path.clone());
                }
            });
            return;
        }
        Some(Node::Ready(v)) => v.clone(),
    };
    if items.is_empty() {
        ui.label(RichText::new(t("пусто", "empty")).weak().small());
    }
    let ctx = ui.ctx().clone();
    // Schemas / databases: as the connection's filter says.
    let shown = app.session.schema_filters.get(conn).cloned().unwrap_or_default();
    let items: Vec<Obj> = items.into_iter().filter(|o| matches_filter(app, o) && (!path.is_empty() || !matches!(o.kind, ObjKind::Schema | ObjKind::Database) || shown.shows(&o.name))).collect();
    for o in &items {
        let mut p = path.clone();
        p.push(o.name.clone());
        let nkey = (conn.to_string(), p.clone());
        let open = app.open_nodes.contains(&nkey);
        let label = if o.kind == ObjKind::Folder { folder_label(&o.name).to_string() } else { o.name.clone() };
        let bg = ui.painter().add(egui::Shape::Noop);
        let r = ui
            .horizontal(|ui| {
                let arrow = if o.leaf {
                    ui.add_space(14.0);
                    None
                } else {
                    Some(crate::ui::chevron(ui, open))
                };
                kind_icon(app, ui, o.kind);
                // (Objects can be dragged onto a board.)
                let whole = matches!(o.kind, ObjKind::Schema | ObjKind::Database);
                let sense = if boardable(o.kind) || whole { egui::Sense::click_and_drag() } else { egui::Sense::click() };
                let n = ui.add(egui::Label::new(&label).sense(sense).selectable(false));
                if boardable(o.kind) || whole {
                    n.dnd_set_drag_payload(crate::board::Drop { conn: conn.to_string(), path: p.clone(), obj: o.kind, name: o.name.clone() });
                    if n.dragged() {
                        drag_ghost(ui.ctx(), &o.name);
                    }
                }
                if !o.note.is_empty() {
                    ui.add(egui::Label::new(RichText::new(&o.note).small().weak()).truncate());
                }
                (arrow, n)
            });
        use crate::nav::TreeAct;
        let lit = app.area == crate::nav::Area::Tree;
        let act = app.tree_nav.row(ui, bg, nkey.clone(), p.len(), o.leaf, open, r.response.rect, lit);
        let (arrow, name) = r.inner;
        if name.clicked() || arrow.as_ref().is_some_and(|a| a.clicked()) {
            app.tree_nav.cursor = Some(nkey.clone());
            app.area = crate::nav::Area::Tree;
        }
        // Enter: as a double click; Ctrl+Enter: as a Ctrl+click.
        let double = name.double_clicked() || act == Some(TreeAct::Enter);
        // Ctrl+click: the object in a tab beside (a table or a job: its
        // designer; the rest: its code).
        let ctrl = (name.clicked() && ui.input(|i| i.modifiers.command)) || act == Some(TreeAct::Beside);
        if ctrl {
            let title = o.name.split('(').next().unwrap_or(&o.name).to_string();
            match o.kind {
                ObjKind::Table | ObjKind::Job => app.open_object(conn, p.clone(), o.kind, title),
                k if k.has_source() => app.open_source_next(conn, p.clone(), k, title),
                _ => {}
            }
        }
        let toggle = arrow.is_some_and(|a| a.clicked()) || (!o.leaf && name.clicked() && !ctrl && !o.kind.has_source()) || (!o.leaf && double && !o.kind.has_source()) || (!o.leaf && act == Some(TreeAct::Open) && !open) || (!o.leaf && act == Some(TreeAct::Close) && open);
        if toggle {
            if open {
                app.open_nodes.remove(&nkey);
            } else {
                app.open_nodes.insert(nkey.clone());
            }
        }
        let jobs = kind == crate::db::Kind::Oracle || kind == crate::db::Kind::Postgres;
        if double && o.kind == ObjKind::Job && jobs {
            app.open_object(conn, p.clone(), ObjKind::Job, o.name.clone());
        } else if double && o.kind.has_source() {
            if let Some(l) = app.live.get(conn) {
                l.meta.send(Req::Source { path: p.clone(), kind: o.kind, open_as: o.name.split('(').next().unwrap_or(&o.name).to_string(), into: None });
            }
        }
        let name = match o.kind {
            ObjKind::Table => name.on_hover_text(t("Двойной щелчок — исходный код (DDL), Ctrl+щелчок — конструктор во вкладке рядом", "Double-click: source (DDL); Ctrl+click: the designer in a tab beside")),
            ObjKind::Job if jobs => name.on_hover_text(t("Двойной щелчок или Ctrl+щелчок — расписание и свойства во вкладке рядом", "Double-click or Ctrl+click: schedule and properties in a tab beside")),
            k if k.has_source() => name.on_hover_text(t("Двойной щелчок — исходный код (DDL), Ctrl+щелчок — во вкладке рядом", "Double-click: source (DDL); Ctrl+click: in a tab beside")),
            _ => name,
        };
        crate::nav::menu(&name, act == Some(TreeAct::Menu), |ui| {
            if matches!(o.kind, ObjKind::Schema | ObjKind::Database) {
                let where_ = app.boards.last.clone().filter(|id| app.boards.list.iter().any(|(i, _)| i == id)).map(|b| format!("«{}»", app.boards.name(&b))).unwrap_or_else(|| t("новую", "a new one").to_string());
                let what = if o.kind == ObjKind::Schema { t("Всю схему на доску", "The whole schema on the board") } else { t("Всю базу на доску", "The whole database on the board") };
                if ui.button(format!("{what} {where_}")).on_hover_text(t("Все таблицы и вью со связями ключей; можно и перетащить схему на доску", "All its tables and views with their keys' links; the schema can be dragged onto a board too")).clicked() {
                    crate::board_ui::schema_to_board(app, conn, Some(o.name.clone()));
                    ui.close();
                }
            }
            if boardable(o.kind) {
                if let Some(b) = app.boards.last.clone().filter(|id| app.boards.list.iter().any(|(i, _)| i == id)) {
                    if ui.button(format!("{} «{}»", t("На доску", "On the board"), app.boards.name(&b))).clicked() {
                        let d = crate::board::Drop { conn: conn.to_string(), path: p.clone(), obj: o.kind, name: o.name.clone() };
                        crate::board_ui::put_on_last(app, |app, b, at| {
                            crate::board_ui::add_object(app, b, &d, at, false);
                        });
                        ui.close();
                    }
                }
            }
            let q = qualified(kind, &path, &o.name);
            if o.kind.is_relation() && ui.button(t("Первые 200 строк", "First 200 rows")).clicked() {
                app.new_tab(Some(o.name.clone()), first_rows(kind, &q), Some(conn.to_string()));
                app.run(&ctx, true, false);
                ui.close();
            }
            if o.kind == ObjKind::Table && ui.button(t("Конструктор (Ctrl+щелчок)", "Designer (Ctrl+click)")).clicked() {
                app.open_object(conn, p.clone(), ObjKind::Table, o.name.clone());
                ui.close();
            }
            if o.kind == ObjKind::Job && jobs {
                if ui.button(t("Расписание и свойства (Ctrl+щелчок)", "Schedule and properties (Ctrl+click)")).clicked() {
                    app.open_object(conn, p.clone(), ObjKind::Job, o.name.clone());
                    ui.close();
                }
            }
            if o.kind == ObjKind::Folder && o.name == "jobs" && jobs && ui.button(t("Новый джоб…", "New job…")).clicked() {
                app.new_job(conn, p.clone());
                ui.close();
            }
            if o.kind.has_source() && ui.button(t("Исходный код (DDL)", "Source (DDL)")).clicked() {
                if let Some(l) = app.live.get(conn) {
                    l.meta.send(Req::Source { path: p.clone(), kind: o.kind, open_as: o.name.clone(), into: None });
                }
                ui.close();
            }
            if o.kind != ObjKind::Folder {
                if ui.button(t("Вставить имя в скрипт", "Insert the name")).clicked() {
                    let s = if o.kind == ObjKind::Column { quote(&o.name, kind.dialect()) } else { q.clone() };
                    insert_at_cursor(app, &s);
                    ui.close();
                }
                if ui.button(t("Копировать имя", "Copy name")).clicked() {
                    ui.ctx().copy_text(if o.kind == ObjKind::Column { o.name.clone() } else { q.clone() });
                    ui.close();
                }
            }
            if o.kind.is_relation() {
                // Columns from the hints' cache when there, else the tree's.
                let cols: Vec<String> = Some(app.hints_of(Some(conn))).and_then(|l| l.rels.iter().find(|r| r.name == o.name).map(|r| r.cols.iter().map(|c| quote(&c.0, kind.dialect())).collect())).unwrap_or_default();
                if !cols.is_empty() && ui.button(t("Вставить SELECT со всеми колонками", "Insert SELECT with all columns")).clicked() {
                    insert_at_cursor(app, &format!("SELECT {}\n  FROM {q}", cols.join("\n     , ")));
                    ui.close();
                }
            }
            // A table from a file: on a schema (a database) or its tables.
            let target = match o.kind {
                ObjKind::Schema | ObjKind::Database => Some((o.name.clone(), [p.clone(), vec!["tables".into()]].concat())),
                ObjKind::Folder if o.name == "tables" => Some((if kind == Kind::Sqlite { String::new() } else { path.first().cloned().unwrap_or_default() }, p.clone())),
                _ => None,
            };
            if let Some((schema, folder)) = target {
                if ui.button(t("Создать таблицу из файла…", "New table from a file…")).on_hover_text(t("CSV, TSV, XLSX, XLS, ODS, JSON: колонки, типы, ключ и индексы — на выбор", "CSV, TSV, XLSX, XLS, ODS, JSON: columns, types, key and indexes to choose")).clicked() {
                    let start = crate::import_ui::start_dir(app);
                    app.import = Some(crate::import_ui::ImportDlg::new(conn, kind, &schema, folder, start));
                    ui.close();
                }
            }
            if !o.leaf && ui.button(t("Обновить", "Refresh")).clicked() {
                app.mark_stale(conn, &p);
                app.request_children(conn, p.clone());
                app.open_nodes.insert(nkey.clone());
                ui.close();
            }
        });
        if open && !o.leaf {
            let salt = ("n", conn.to_string(), p.clone());
            ui.indent(salt, |ui| children(app, ui, conn, kind, p));
        }
    }
}

fn list_dir(dir: &Path) -> Vec<(String, bool)> {
    let mut v: Vec<(String, bool)> = std::fs::read_dir(dir)
        .map(|rd| rd.flatten().filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            Some((name, e.file_type().is_ok_and(|t| t.is_dir())))
        }).collect())
        .unwrap_or_default();
    v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.to_lowercase().cmp(&b.0.to_lowercase())));
    v
}

fn files(app: &mut App, ui: &mut egui::Ui) {
    let Some(root) = app.session.project.clone() else {
        ui.add_space(20.0);
        ui.vertical_centered(|ui| {
            ui.label(RichText::new(t("Папка проекта не выбрана", "No project folder")).weak());
            if ui.button(t("Открыть папку…", "Open a folder…")).clicked() {
                app.project_input = Some(dirs::home_dir().unwrap_or_default().to_string_lossy().into_owned());
            }
        });
        return;
    };
    ui.horizontal(|ui| {
        ui.label(RichText::new(root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()).strong()).on_hover_text(root.display().to_string());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("📂").on_hover_text(t("Другая папка", "Another folder")).clicked() {
                app.project_input = Some(root.to_string_lossy().into_owned());
            }
            if ui.button("↻").on_hover_text(t("Обновить", "Refresh")).clicked() {
                app.files.clear();
            }
            if ui.button("➕").on_hover_text(t("Новый SQL-файл", "New SQL file")).clicked() {
                app.save_as = Some((String::new(), root.join("new.sql").to_string_lossy().into_owned()));
            }
        });
    });
    app.tree_nav.begin();
    egui::ScrollArea::both().id_salt("files").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        dir(app, ui, &root, 0);
    });
    app.tree_nav.end();
}

fn dir(app: &mut App, ui: &mut egui::Ui, d: &Path, depth: usize) {
    if !app.files.contains_key(d) {
        app.files.insert(d.to_path_buf(), list_dir(d));
    }
    let entries = app.files[d].clone();
    let open_tab = app.tab().path.clone();
    for (name, is_dir) in entries {
        let p: PathBuf = d.join(&name);
        if is_dir {
            let open = app.open_dirs.contains(&p);
            let bg = ui.painter().add(egui::Shape::Noop);
            let row = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let chev = crate::ui::chevron(ui, open);
                let c = ui.visuals().text_color();
                file_icon(ui, crate::icons::Ic::Folder, "📁", c);
                let n = ui.add(egui::Label::new(&name).sense(egui::Sense::click()).selectable(false));
                (chev, n)
            });
            use crate::nav::TreeAct;
            let key = (crate::nav::FILES.to_string(), vec![p.to_string_lossy().into_owned()]);
            let act = app.tree_nav.row(ui, bg, key.clone(), depth, false, open, row.response.rect, app.area == crate::nav::Area::Tree);
            let r = row.inner;
            if r.0.clicked() || r.1.clicked() {
                app.tree_nav.cursor = Some(key);
                app.area = crate::nav::Area::Tree;
            }
            if r.0.clicked() || r.1.clicked() || act == Some(TreeAct::Enter) || (act == Some(TreeAct::Open) && !open) || (act == Some(TreeAct::Close) && open) {
                if open {
                    app.open_dirs.remove(&p);
                } else {
                    app.open_dirs.insert(p.clone());
                }
            }
            if open {
                ui.indent(("d", &p), |ui| dir(app, ui, &p, depth + 1));
            }
        } else {
            let sql = name.to_lowercase().ends_with(".sql");
            let mut text = RichText::new(&name);
            if !sql {
                text = text.weak();
            }
            if open_tab.as_deref() == Some(p.as_path()) {
                text = text.strong();
            }
            let bg = ui.painter().add(egui::Shape::Noop);
            let row = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                ui.add_space(16.0);
                let c = if sql { ui.visuals().text_color() } else { ui.visuals().weak_text_color() };
                file_icon(ui, crate::icons::Ic::File, if sql { "📜" } else { "📄" }, c);
                ui.add(egui::Label::new(text).sense(egui::Sense::click()).selectable(false))
            });
            use crate::nav::TreeAct;
            let key = (crate::nav::FILES.to_string(), vec![p.to_string_lossy().into_owned()]);
            let act = app.tree_nav.row(ui, bg, key.clone(), depth, true, false, row.response.rect, app.area == crate::nav::Area::Tree);
            let r = row.inner;
            if r.clicked() {
                app.tree_nav.cursor = Some(key);
                app.area = crate::nav::Area::Tree;
            }
            if r.clicked() || matches!(act, Some(TreeAct::Enter | TreeAct::Beside)) {
                app.open_file(&p);
            }
            crate::nav::menu(&r, act == Some(TreeAct::Menu), |ui| {
                if ui.button(t("Открыть", "Open")).clicked() {
                    app.open_file(&p);
                    ui.close();
                }
                if ui.button(t("Копировать путь", "Copy path")).clicked() {
                    ui.ctx().copy_text(p.display().to_string());
                    ui.close();
                }
            });
        }
    }
}
