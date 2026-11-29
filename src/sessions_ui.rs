//! The side panel's sessions: per connection, each session with what it's
//! doing and who runs in it.

use egui::{Color32, RichText};

use crate::app::{App, ConnState};
use crate::i18n::t;
use crate::seats::User;

const AMBER: Color32 = Color32::from_rgb(230, 160, 40);
const GREEN: Color32 = Color32::from_rgb(70, 190, 90);

/// What a click in the list asks for.
enum Do {
    Go(User),
    Here(String, Option<String>),
    New(String),
    Tx(String, String, crate::db::TxOp),
    Stop(String, String),
    Restart(String, String),
    Rename(String, String),
}

/// A session's state in a few words, and its dot.
fn state(app: &App, conn: &str, sid: &str) -> (String, Color32, Option<std::time::Instant>) {
    let live = app.live.get(conn);
    let seat = live.and_then(|l| l.seats.get(sid));
    let runs = app.seat_runs(conn, sid);
    // (The one going: the others wait their turn behind it.)
    let since = runs.iter().filter_map(|k| app.rt.get(k).and_then(|r| r.run.as_ref())).map(|r| r.since).min();
    let pending = seat.is_some_and(|s| s.pending);
    let mut words = Vec::new();
    if let Some(n) = runs.len().checked_sub(1) {
        words.push(t("выполняется", "running").to_string());
        if n > 0 {
            words.push(format!("{} {n}", t("в очереди", "queued")));
        }
    }
    if pending {
        words.push(t("не зафиксировано", "uncommitted").into());
    } else if seat.is_some_and(|s| !s.auto) {
        words.push(t("ручная фиксация", "manual commit").into());
    }
    let failed = sid.is_empty() && live.is_some_and(|l| matches!(l.state, ConnState::Failed(_)));
    let up = if sid.is_empty() { live.is_some_and(|l| l.state == ConnState::Ready) } else { seat.is_some_and(|s| s.up) };
    if words.is_empty() {
        words.push(if failed { t("нет связи", "not connected") } else if up { t("свободна", "idle") } else { t("не открыта", "not open") }.into());
    }
    let v = app.ctx.global_style().visuals.clone();
    let dot = if pending { AMBER } else if failed { Color32::from_rgb(230, 80, 80) } else if up { GREEN } else { v.weak_text_color() };
    (words.join(" · "), dot, since)
}

pub fn list(app: &mut App, ui: &mut egui::Ui) {
    let rename_id = egui::Id::new("db-session-rename");
    let mut rename: Option<(String, String, u8)> = ui.ctx().data(|d| d.get_temp(rename_id)).flatten();
    let current = app.current_seat();
    let tab_id = app.tab().id.clone();
    let tab_conn = app.tab_conn(app.ws(), app.tab());
    // The connections in use, the current tab's and those with sessions of
    // their own.
    let conns: Vec<crate::db::Spec> = app.conns.list.iter().filter(|s| app.live.contains_key(&s.id) || tab_conn.as_deref() == Some(&s.id) || app.session.db_sessions.iter().any(|d| d.conn == s.id)).cloned().collect();
    let mut todo = None;
    egui::ScrollArea::vertical().id_salt("sessions").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.spacing_mut().interact_size.y = 20.0;
        if conns.is_empty() {
            ui.add_space(12.0);
            ui.label(RichText::new(t("Сессий пока нет: они появятся с первым подключением.", "No sessions yet: they come with the first connection.")).weak());
        }
        for spec in &conns {
            let conn = spec.id.as_str();
            ui.horizontal(|ui| {
                if let Some(c) = spec.color {
                    ui.colored_label(crate::editor::rgb(c), "▌");
                }
                ui.add(egui::Label::new(RichText::new(spec.title()).strong()).truncate());
                ui.label(RichText::new(spec.kind.name()).small().weak());
            });
            let users = app.seat_users(conn);
            // The common one first, then as they were made.
            let mut order = vec![String::new()];
            order.extend(app.session.db_sessions.iter().filter(|d| d.conn == conn).map(|d| d.id.clone()));
            for sid in &order {
                let (words, dot, since) = state(app, conn, sid);
                let mine = current.as_ref().is_some_and(|(c, s)| c == conn && s == sid);
                let busy = since.is_some();
                let seat = app.live.get(conn).and_then(|l| l.seats.get(sid));
                let pending = seat.is_some_and(|s| s.pending);
                let auto = seat.map(|s| s.auto);
                if let Some((rid, text, fresh)) = rename.as_mut().filter(|r| &r.0 == sid) {
                    let r = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
                    // (A few frames: the click that made it lets go meanwhile.)
                    if *fresh > 0 {
                        if !r.has_focus() {
                            r.request_focus();
                        }
                        *fresh -= 1;
                    }
                    if r.lost_focus() && *fresh == 0 {
                        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && !text.trim().is_empty() {
                            todo = Some(Do::Rename(rid.clone(), text.trim().to_string()));
                        }
                        rename = None;
                    }
                    continue;
                }
                let row = ui
                    .horizontal(|ui| {
                        ui.add_space(4.0);
                        if busy {
                            ui.add(egui::Spinner::new().size(12.0));
                        } else {
                            let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                            ui.painter().circle_filled(r.center(), 4.0, dot);
                        }
                        let name = app.seat_name(sid);
                        let r = ui.add(egui::Button::selectable(mine, RichText::new(&name).strong()).frame_when_inactive(false));
                        if let Some(s) = since {
                            crate::app::stopwatch_label(ui, s, true);
                            if ui.add(egui::Button::new(RichText::new("■").color(crate::ui::RED)).small()).on_hover_text(t("Остановить всё в этой сессии", "Stop everything in this session")).clicked() {
                                todo = Some(Do::Stop(conn.into(), sid.clone()));
                            }
                        }
                        if pending {
                            if ui.add_enabled(!busy, egui::Button::new(RichText::new("✔").color(crate::ui::GREEN)).small()).on_hover_text(t("Зафиксировать", "Commit")).clicked() {
                                todo = Some(Do::Tx(conn.into(), sid.clone(), crate::db::TxOp::Commit));
                            }
                            if ui.add_enabled(!busy, egui::Button::new(RichText::new("⟲").color(crate::ui::RED)).small()).on_hover_text(t("Откатить", "Roll back")).clicked() {
                                todo = Some(Do::Tx(conn.into(), sid.clone(), crate::db::TxOp::Rollback));
                            }
                        }
                        r
                    })
                    .inner;
                row.context_menu(|ui| {
                    if tab_conn.as_deref() == Some(conn) && ui.button(t("Сюда текущую вкладку", "Move the current tab here")).clicked() {
                        todo = Some(Do::Here(tab_id.clone(), Some(sid.clone())));
                        ui.close();
                    }
                    if app.has_tx(conn) && app.live.contains_key(conn) {
                        let mut on = auto.unwrap_or_else(|| crate::seats::starts_auto(spec));
                        if ui.add_enabled(!busy, egui::Checkbox::new(&mut on, t("Автокоммит", "Auto-commit"))).changed() {
                            todo = Some(Do::Tx(conn.into(), sid.clone(), crate::db::TxOp::Auto(on)));
                            ui.close();
                        }
                    }
                    if ui.add_enabled(app.live.get(conn).is_some_and(|l| l.seats.contains_key(sid)) && !pending, egui::Button::new(t("Открыть заново", "Restart the session"))).on_hover_text(t("Временные таблицы, настройки и переменные сессии пропадут, что в ней выполняется — оборвётся", "Its temporary tables, settings and variables are gone; what runs in it ends")).on_disabled_hover_text(t("Сначала зафиксируйте или откатите изменения", "Commit or roll back first")).clicked() {
                        todo = Some(Do::Restart(conn.into(), sid.clone()));
                        ui.close();
                    }
                    if !sid.is_empty() && ui.button(t("Переименовать", "Rename")).clicked() {
                        rename = Some((sid.clone(), app.seat_name(sid), 3));
                        ui.close();
                    }
                });
                if !sid.is_empty() && row.double_clicked() {
                    rename = Some((sid.clone(), app.seat_name(sid), 3));
                }
                row.on_hover_text(format!("{words}\n{}", t("Правый щелчок — действия", "Right click: actions")));
                ui.horizontal(|ui| {
                    ui.add_space(26.0);
                    ui.add(egui::Label::new(RichText::new(&words).small().weak()).truncate());
                });
                for u in users.get(sid).map(Vec::as_slice).unwrap_or_default() {
                    ui.horizontal(|ui| {
                        // Under its session's name, the running one's
                        // spinner in the margin.
                        ui.add_space(22.0);
                        let (r, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
                        if u.running {
                            ui.put(r, egui::Spinner::new().size(10.0));
                        }
                        let here = u.tab == tab_id && u.cell.as_ref().is_none_or(|c| app.rt.get(&u.tab).and_then(|r| r.cell_focus.as_ref()) == Some(c));
                        let text = RichText::new(&u.label);
                        let r = ui.add(egui::Button::selectable(here, text).frame_when_inactive(false).truncate()).on_hover_text(&u.label);
                        if r.clicked() {
                            todo = Some(Do::Go(u.clone()));
                        }
                    });
                }
            }
            if tab_conn.as_deref() == Some(conn) {
                ui.horizontal(|ui| {
                    ui.add_space(4.0);
                    if ui.add(egui::Button::new(RichText::new(format!("➕ {}", t("Новая сессия этой вкладке", "A new session for this tab"))).small()).frame_when_inactive(false)).clicked() {
                        todo = Some(Do::New(conn.into()));
                    }
                });
            }
            ui.add_space(8.0);
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(rename_id, rename));
    let Some(todo) = todo else { return };
    match todo {
        Do::Go(u) => go(app, &u),
        Do::Here(tab, sid) => app.set_tab_seat(&tab, sid),
        Do::New(conn) => {
            let id = app.new_db_session(&conn);
            app.set_tab_seat(&tab_id, Some(id));
        }
        Do::Tx(conn, sid, op) => app.tx_seat(&conn, &sid, op),
        Do::Stop(conn, sid) => {
            for k in app.seat_runs(&conn, &sid) {
                app.cancel_key(&k);
            }
        }
        Do::Restart(conn, sid) => app.restart_seat(&conn, &sid),
        Do::Rename(id, name) => app.rename_db_session(&id, &name),
    }
}

/// Shows a session's user: its workspace and tab, its cell.
fn go(app: &mut App, u: &User) {
    let Some(ti) = app.session.workspaces.get(u.ws).and_then(|w| w.tabs.iter().position(|tb| tb.id == u.tab)) else { return };
    app.session.active = u.ws;
    app.session.workspaces[u.ws].active = ti;
    if let Some(c) = &u.cell {
        if let Some(cell) = app.session.workspaces[u.ws].tabs[ti].notebook.as_mut().and_then(|n| n.cells.iter_mut().find(|x| &x.id == c)) {
            cell.collapsed = false;
        }
        app.rt.entry(u.tab.clone()).or_default().cell_focus = Some(c.clone());
        app.rt.entry(App::cell_key(&u.tab, c)).or_default().ed.focus = true;
    }
    app.touch();
}
