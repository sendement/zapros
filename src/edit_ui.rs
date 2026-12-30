//! Changing a result's rows, the window's side: the lock and the buttons
//! by it, the cell being typed in, the little table of new rows, what's
//! asked before changes are lost, and the commit's way there and back.

use std::time::Instant;

use egui::{Color32, RichText};

use crate::app::{App, LogKind, LogLine, ResultView, now};
use crate::db::{Req, Stmt};
use crate::edit::{self, About, Edit, New, Place, Typing};
use crate::i18n::t;

/// A changed cell, a deleted row (over their background).
pub fn changed_bg(dark: bool) -> Color32 {
    if dark { Color32::from_rgba_unmultiplied(230, 160, 40, 46) } else { Color32::from_rgba_unmultiplied(240, 170, 30, 70) }
}

pub fn gone_bg(dark: bool) -> Color32 {
    if dark { Color32::from_rgba_unmultiplied(220, 60, 60, 46) } else { Color32::from_rgba_unmultiplied(230, 70, 70, 50) }
}

/// What the buttons (and keys) ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Lock,
    Add,
    /// The focused row (or the picked ones) deleted, or brought back.
    Delete,
    Commit,
    Discard,
    Stop,
}

/// What goes on once the changes are let go.
pub enum Then {
    Lock(String, usize),
    /// Written to a database with no way back.
    Apply(String, usize),
    Run { tab: String, stmts: Vec<Stmt>, conn: String },
    Script { key: String, prog: Box<crate::script::Program>, scope: Option<String>, conn: String },
    Close { wi: usize, ids: Vec<String> },
    CloseWs { id: String, ids: Vec<String> },
    Quit,
}

/// The lock and its buttons, in the result's bar.
pub fn bar(ui: &mut egui::Ui, v: &ResultView, transactions: bool, in_tx: bool) -> Option<Act> {
    let mut act = None;
    let e = v.edit.as_deref();
    let fit = e.and_then(|e| e.fit.as_ref());
    let sent = e.is_some_and(|e| e.sent.is_some());
    let open = e.is_some_and(Edit::open);
    let shut = t("Сначала откройте замочек", "Take the lock off first");
    let n = e.map_or(0, |e| e.drafts.count());
    let can_add = open && fit.is_some_and(|f| f.insert);
    let tip = t("Добавить строку: она появится в таблице новых строк внизу   Insert\nСкопированную строку можно вставить в неё: Ctrl+V", "Add a row: it appears in the table of new rows below   Insert\nA copied row can be pasted into it: Ctrl+V");
    let why = fit.filter(|f| !f.insert).map_or(shut.to_string(), |f| f.notes.join("\n"));
    if ui.add_enabled(can_add, crate::ui::tinted("➕".into(), crate::ui::GREEN)).on_hover_text(tip).on_disabled_hover_text(why).clicked() {
        act = Some(Act::Add);
    }
    let on_new = e.is_some_and(|e| e.at_new.is_some());
    let can_del = open && (on_new || fit.is_some_and(|f| f.delete) && (v.sel.is_some() || !v.rows_picked.is_empty()));
    let why = fit.filter(|f| !f.delete).map_or(if open { t("Выберите строку", "Pick a row") } else { shut }.to_string(), |f| f.notes.join("\n"));
    if ui.add_enabled(can_del, crate::ui::tinted("➖".into(), crate::ui::RED)).on_hover_text(t("Удалить строку с фокусом (или все выделенные); ещё раз — вернуть", "Delete the focused row (or every picked one); again: bring it back")).on_disabled_hover_text(why).clicked() {
        act = Some(Act::Delete);
    }
    let (glyph, color, tip) = match e {
        None => ("🔒", Color32::GRAY, t("Таблица закрыта от изменений. Щелчок — проверить права и открыть", "The table's locked against changes. Click: check the rights and unlock").to_string()),
        Some(e) if e.fit.is_none() => ("🔒", Color32::GRAY, t("Проверяю права на таблицу…", "Checking the rights on the table…").to_string()),
        Some(_) => {
            let mut s = t("Таблицу можно менять: двойной щелчок, F2 или просто печать — правка ячейки, Delete — NULL, Ctrl+Z — отменить правку.\nВ базу ничего не уйдёт до «Commit». Щелчок — закрыть замочек", "The table can be changed: double click, F2 or just typing edits a cell, Delete makes it NULL, Ctrl+Z undoes.\nNothing goes to the database before Commit. Click: lock it again").to_string();
            for n in fit.iter().flat_map(|f| &f.notes) {
                s += &format!("\n⚠ {n}");
            }
            ("🔓", crate::ui::GREEN, s)
        }
    };
    let checking = e.is_some_and(|e| e.fit.is_none());
    if ui.add_enabled(!sent && !checking, crate::ui::tinted(glyph.into(), color)).on_hover_text(&tip).on_disabled_hover_text(&tip).clicked() {
        act = Some(Act::Lock);
    }
    if checking {
        ui.add(egui::Spinner::new().size(14.0));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    }
    let Some(e) = e else { return act };
    if let Some(since) = e.sent {
        ui.add(egui::Spinner::new().size(14.0));
        crate::app::stopwatch_label(ui, since, true);
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        if ui.add(crate::ui::tinted(format!("■ {}", t("Стоп", "Stop")), crate::ui::RED)).clicked() {
            act = Some(Act::Stop);
        }
    } else if n > 0 {
        let (a, b, c) = e.drafts.counts();
        let name = if transactions { "Commit" } else { t("Применить", "Apply") };
        let warm = Color32::from_rgb(230, 160, 40);
        let r = ui.add(crate::ui::tinted(format!("✔ {name} ({n})"), crate::ui::GREEN).fill(warm.gamma_multiply(0.35)).stroke(egui::Stroke::new(1.0, warm)));
        let r = r.on_hover_ui(|ui| {
            ui.label(format!("{}: {a} · {}: {c} · {}: {b}", t("изменено", "changed"), t("добавлено", "added"), t("удалено", "deleted")));
            ui.label(if transactions { t("Записать всё одной транзакцией: либо все правки, либо ни одной", "Write it all in one transaction: every change or none") } else { t("База без транзакций: правки применятся сразу, отката нет", "The database has no transactions: the changes apply at once, with no way back") });
            if in_tx {
                ui.label(RichText::new(t("В сессии уже есть незафиксированные изменения — commit зафиксирует и их", "The session already holds uncommitted changes: the commit takes them too")).color(warm));
            }
            if let Some(f) = fit {
                let ops = f.ops(&v.table.rows, &e.drafts);
                let text: Vec<String> = ops.iter().take(8).map(|o| crate::app::head(&o.1.sql, 200)).collect();
                ui.label(RichText::new(text.join("\n")).monospace().small());
                if ops.len() > 8 {
                    ui.label(format!("… +{}", ops.len() - 8));
                }
            }
        });
        if r.clicked() {
            act = Some(Act::Commit);
        }
        if ui.button("⟲").on_hover_text(t("Отбросить все правки (Ctrl+Z вернёт)", "Drop every change (Ctrl+Z brings them back)")).clicked() {
            act = Some(Act::Discard);
        }
    }
    act
}

/// The rows the delete button is about.
fn focused_rows(v: &ResultView) -> Vec<usize> {
    if !v.rows_picked.is_empty() {
        return v.rows_picked.iter().copied().collect();
    }
    if v.cells.len() > 1 {
        let s: std::collections::BTreeSet<usize> = v.cells.iter().map(|c| c.0).collect();
        return s.into_iter().collect();
    }
    v.sel.iter().map(|s| s.0).collect()
}

/// Rows marked as deleted; all marked already: brought back.
pub fn toggle_gone(v: &mut ResultView) {
    let rows = focused_rows(v);
    let Some(e) = v.edit.as_deref_mut().filter(|e| e.open()) else { return };
    e.typing = None;
    if let Some((k, c)) = e.at_new {
        e.keep();
        if k < e.drafts.new.len() {
            e.drafts.new.remove(k);
        }
        e.at_new = (!e.drafts.new.is_empty()).then(|| (k.min(e.drafts.new.len() - 1), c));
        return;
    }
    if rows.is_empty() || !e.fit.as_ref().is_some_and(|f| f.delete) {
        return;
    }
    e.keep();
    if rows.iter().all(|r| e.drafts.gone.contains(r)) {
        rows.iter().for_each(|r| {
            e.drafts.gone.remove(r);
        });
    } else {
        e.drafts.gone.extend(rows);
    }
}

/// A new empty row, the focus in it; what it can't have is said.
pub fn add_row(v: &mut ResultView) -> Option<String> {
    let cols = v.table.cols.len();
    let view = v.cols.clone();
    let e = v.edit.as_deref_mut().filter(|e| e.open() && e.fit.as_ref().is_some_and(|f| f.insert))?;
    e.keep();
    e.typing = None;
    let k = e.add_row(cols);
    // (At the first column worth filling.)
    let c = view.iter().position(|&c| e.can(c, true) && !e.col(c).is_some_and(|x| x.auto)).unwrap_or(0);
    e.at_new = Some((k, c));
    v.reveal = true;
    let lost = e.missing();
    (!lost.is_empty()).then(|| format!("{}: {}", t("В выборке нет обязательных колонок — без них строку не добавить", "The result lacks columns the table must have: without them the row can't be added"), lost.join(", ")))
}

/// Rows copied into new ones.
pub fn duplicate(v: &mut ResultView, rows: &[usize]) {
    let cols = v.table.cols.len();
    let view = v.cols.clone();
    let grid: Vec<Vec<Option<String>>> = rows.iter().map(|&r| view.iter().map(|&c| shown(v, r, c)).collect()).collect();
    let Some(e) = v.edit.as_deref_mut().filter(|e| e.open() && e.fit.as_ref().is_some_and(|f| f.insert)) else { return };
    e.keep();
    let k = e.add_row(cols);
    e.put_new(k, 0, &view, &grid, true);
    e.at_new = Some((k, 0));
    v.reveal = true;
}

/// A cell's value with the change made to it.
pub fn shown(v: &ResultView, r: usize, c: usize) -> Option<String> {
    match v.edit.as_ref().and_then(|e| e.drafts.cells.get(&(r, c))) {
        Some(x) => x.clone(),
        None => v.table.rows.get(r).and_then(|row| row.get(c)).cloned().flatten(),
    }
}

/// Typing begins in a cell (`text`: in place of what's there). Err: why not.
pub fn start(v: &mut ResultView, at: Place, text: Option<String>, window: bool) -> Result<(), String> {
    let was = match at {
        Place::Old(r, c) => shown(v, r, c).unwrap_or_default(),
        Place::New(k, c) => match v.edit.as_ref().and_then(|e| e.drafts.new.get(k)).and_then(|r| r.get(c)) {
            Some(New::Text(s)) => s.clone(),
            _ => String::new(),
        },
    };
    let Some(e) = v.edit.as_deref_mut().filter(|e| e.fit.is_some()) else {
        return Err(t("Таблица закрыта от изменений — откройте замочек над ней", "The table's locked against changes: take off the lock above it").into());
    };
    if e.sent.is_some() {
        return Ok(());
    }
    let (c, new) = match at {
        Place::Old(r, c) => {
            if e.drafts.gone.contains(&r) {
                return Err(t("Строка помечена на удаление", "The row's marked for deletion").into());
            }
            (c, false)
        }
        Place::New(_, c) => (c, true),
    };
    if !e.can(c, new) {
        return Err(e.why_not(c, new));
    }
    if e.col(c).is_some_and(|x| edit::bytes_col(&x.ty)) {
        return Err(t("Двоичные данные меняются в окне содержимого (двойной щелчок по ячейке)", "Bytes are changed in the contents' window (double click the cell)").into());
    }
    if !new && edit::stand_in(&was) {
        return Err(t("Значение показано не целиком — здесь его не изменить", "The value isn't shown whole: it can't be changed here").into());
    }
    let window = window || text.is_none() && (was.contains('\n') || was.chars().count() > 300);
    e.typing = Some(Typing { at, text: text.unwrap_or_else(|| was.clone()), was, window, first: true });
    Ok(())
}

/// What's typed goes into the changes.
pub fn take(v: &mut ResultView) {
    let Some(ty) = v.edit.as_deref_mut().and_then(|e| e.typing.take()) else { return };
    if ty.text == ty.was {
        return;
    }
    set_text(v, ty.at, &ty.text);
}

/// A cell given a text.
pub fn set_text(v: &mut ResultView, at: Place, text: &str) {
    let c = match at {
        Place::Old(_, c) | Place::New(_, c) => c,
    };
    let Some(val) = v.edit.as_deref().map(|e| e.read(c, text)) else { return };
    set(v, at, val);
}

/// A cell given a value (None: NULL).
pub fn set(v: &mut ResultView, at: Place, val: Option<String>) {
    let Some(e) = v.edit.as_deref_mut().filter(|e| e.open()) else { return };
    match at {
        Place::Old(r, c) if e.can(c, false) && !e.drafts.gone.contains(&r) => {
            let Some(orig) = v.table.rows.get(r).and_then(|row| row.get(c)) else { return };
            e.keep();
            e.set_old(r, c, orig, val);
        }
        Place::New(k, c) if e.can(c, true) && k < e.drafts.new.len() => {
            e.keep();
            e.drafts.new[k][c] = val.map_or(New::Null, New::Text);
        }
        _ => {}
    }
}

/// The clipboard pasted at the focus.
pub fn paste(v: &mut ResultView, text: &str, clip: Option<&Clip>) {
    let (grid, raw) = match clip.filter(|c| c.text == text) {
        Some(c) => (c.rows.clone(), true),
        None => (edit::grid(text), false),
    };
    let view = v.cols.clone();
    let order = v.order.clone();
    let Some(e) = v.edit.as_deref_mut().filter(|e| e.open()) else { return };
    if let Some((k, at)) = e.at_new {
        e.keep();
        e.put_new(k, at, &view, &grid, raw);
        return;
    }
    let one = grid.len() == 1 && grid[0].len() == 1;
    let put = |e: &mut Edit, r: usize, c: usize, val: &Option<String>| {
        if !e.can(c, false) || e.drafts.gone.contains(&r) {
            return;
        }
        let Some(orig) = v.table.rows.get(r).and_then(|row| row.get(c)) else { return };
        if val.as_deref().is_some_and(edit::stand_in) {
            return;
        }
        let val = match val {
            Some(s) if !raw => e.read(c, s),
            x => x.clone(),
        };
        e.set_old(r, c, orig, val);
    };
    if one && v.cells.len() > 1 {
        e.keep();
        for &(r, c) in &v.cells {
            put(e, r, c, &grid[0][0]);
        }
        return;
    }
    // From the first of the picked cells, the row's start for picked rows.
    let from = match (v.rows_picked.is_empty(), v.cells.len() > 1, v.sel) {
        (false, _, _) => order.iter().position(|r| v.rows_picked.contains(r)).map(|r| (r, 0)),
        (true, true, _) => Some((order.iter().position(|r| v.cells.iter().any(|x| x.0 == *r)).unwrap_or(0), view.iter().position(|c| v.cells.iter().any(|x| x.1 == *c)).unwrap_or(0))),
        (true, false, Some((r, c))) => order.iter().position(|x| *x == r).zip(view.iter().position(|x| *x == c)),
        _ => None,
    };
    let Some((r0, c0)) = from else { return };
    let c0 = if view.len() > 1 && grid.iter().all(|r| r.len() == view.len()) { 0 } else { c0 };
    e.keep();
    for (n, row) in grid.iter().enumerate() {
        for (m, val) in row.iter().enumerate() {
            if let (Some(&r), Some(&c)) = (order.get(r0 + n), view.get(c0 + m)) {
                put(e, r, c, val);
            }
        }
    }
}

/// What was copied here last, with its NULLs (a text has none).
#[derive(Clone, Debug, Default)]
pub struct Clip {
    pub text: String,
    pub rows: Vec<Vec<Option<String>>>,
}

pub fn clip_id() -> egui::Id {
    egui::Id::new("result-clip")
}

/// Cells copied as text, and kept as they are for pasting here.
pub fn copy(ctx: &egui::Context, rows: Vec<Vec<Option<String>>>) {
    let one = rows.len() == 1 && rows[0].len() == 1;
    let text = if one { rows[0][0].clone().unwrap_or_default() } else { rows.iter().map(|r| r.iter().map(crate::results::tsv_cell).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n") };
    ctx.data_mut(|d| d.insert_temp(clip_id(), std::sync::Arc::new(Clip { text: text.clone(), rows })));
    ctx.copy_text(text);
}

/// Where the focus goes after typing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Go {
    Stay,
    Down,
    Right,
    Left,
}

/// The box a cell's typed in; back: typing's over (Some: taken, and where
/// to; None: dropped).
pub fn type_box(ui: &mut egui::Ui, cell: egui::Rect, clip: egui::Rect, ty: &mut Typing) -> Option<Option<Go>> {
    use egui::{Key, Modifiers as M};
    let id = egui::Id::new("cell-typing");
    let ctx = ui.ctx().clone();
    let mut end = None;
    if ty.first {
        // (Typed before the box had the keys.)
        ctx.input_mut(|i| {
            i.events.retain(|e| match e {
                egui::Event::Text(s) if !ty.window => {
                    ty.text.push_str(s);
                    false
                }
                _ => true,
            })
        });
    }
    // (From the first frame on: a letter and Tab at once end it too.)
    ctx.input_mut(|i| {
        if i.consume_key(M::NONE, Key::Escape) {
            end = Some(None);
        } else if i.consume_key(M::NONE, Key::Enter) {
            end = Some(Some(Go::Down));
        } else if i.consume_key(M::SHIFT, Key::Tab) {
            end = Some(Some(Go::Left));
        } else if i.consume_key(M::NONE, Key::Tab) {
            end = Some(Some(Go::Right));
        }
    });
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(cell).layout(egui::Layout::left_to_right(egui::Align::Center)));
    child.set_clip_rect(cell.intersect(clip));
    child.painter().rect_filled(cell, 0.0, child.visuals().extreme_bg_color);
    let w = cell.width() - 8.0;
    let mut out = egui::TextEdit::singleline(&mut ty.text)
        .id(id)
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::symmetric(4, 1))
        .font(egui::TextStyle::Monospace)
        .desired_width(w)
        .event_filter(egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true })
        .show(&mut child);
    if ty.first && end.is_none() {
        ty.first = false;
        out.response.request_focus();
        let n = egui::text::CCursor::new(ty.text.chars().count());
        out.state.cursor.set_char_range(Some(egui::text::CCursorRange::one(n)));
        out.state.store(&ctx, id);
    } else if end.is_none() && !out.response.has_focus() {
        end = Some(Some(Go::Stay));
    }
    if end.is_some() {
        out.response.surrender_focus();
    }
    end
}

/// A cell's text in a window of its own; as `type_box`.
pub fn type_window(ctx: &egui::Context, name: &str, ty: &mut Typing) -> Option<Option<Go>> {
    let mut end = None;
    egui::Modal::new(egui::Id::new("cell-window")).show(ctx, |ui| {
        ui.set_width(640.0);
        ui.heading(name);
        egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
            let r = ui.add(egui::TextEdit::multiline(&mut ty.text).id_salt("cell-window-text").font(egui::TextStyle::Monospace).desired_rows(12).desired_width(f32::INFINITY));
            if ty.first {
                ty.first = false;
                r.request_focus();
            }
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.button(RichText::new(t("Готово", "Done")).strong()).on_hover_text("Ctrl+Enter").clicked() || ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
                end = Some(Some(Go::Stay));
            }
            if ui.button(t("Отмена", "Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                end = Some(None);
            }
        });
    });
    end
}

impl App {
    fn view_of(&mut self, key: &str, i: usize) -> Option<&mut ResultView> {
        self.rt.get_mut(key)?.results.get_mut(i)
    }

    fn view_by_edit(&mut self, id: u64) -> Option<(String, usize)> {
        self.rt.iter().find_map(|(k, r)| r.results.iter().position(|v| v.edit.as_ref().is_some_and(|e| e.id == id)).map(|i| (k.clone(), i)))
    }

    /// Changes not sent yet under `key` (a tab, a cell).
    pub fn drafts_of(&self, key: &str) -> usize {
        self.rt.get(key).map_or(0, |r| r.results.iter().filter_map(|v| v.edit.as_ref()).map(|e| e.drafts.count()).sum())
    }

    /// As `drafts_of`, for a tab with its notebook's cells.
    pub fn drafts_in_tab(&self, tab: &str) -> usize {
        let prefix = format!("{tab}#");
        self.rt.keys().filter(|k| *k == tab || k.starts_with(&prefix)).map(|k| self.drafts_of(k)).sum()
    }

    pub fn drafts_all(&self) -> usize {
        self.rt.keys().map(|k| self.drafts_of(k)).sum()
    }

    pub fn drop_drafts(&mut self, which: impl Fn(&str) -> bool) {
        for (_, r) in self.rt.iter_mut().filter(|(k, _)| which(k)) {
            for v in &mut r.results {
                v.edit = None;
            }
        }
    }

    /// The window's own Commit / Roll back, when the results in focus have
    /// changes waiting: they're sent, or dropped. False: none there.
    pub fn finish_drafts(&mut self, commit: bool) -> bool {
        let key = crate::nav::results_key(self);
        let n = self.rt.get(&key).map_or(0, |r| r.results.len());
        let with: Vec<usize> = (0..n).filter(|&i| self.rt[&key].results[i].edit.as_ref().is_some_and(|e| e.sent.is_none() && (e.drafts.count() > 0 || e.typing.is_some()))).collect();
        for &i in &with {
            self.edit_act(&key, i, if commit { Act::Commit } else { Act::Discard });
        }
        // (Dropped with each statement committed on its own: nothing to
        // roll back besides.)
        let own = |i: usize| self.rt[&key].results[i].edit.as_ref().is_some_and(|e| self.live.get(&e.conn).and_then(|l| l.seats.get(&e.seat)).is_none_or(|s| s.auto));
        !with.is_empty() && (commit || with.iter().all(|&i| own(i)))
    }

    pub fn edit_act(&mut self, key: &str, i: usize, act: Act) {
        let Some(v) = self.view_of(key, i) else { return };
        match act {
            Act::Lock => match &v.edit {
                None => self.unlock(key, i),
                Some(e) if e.sent.is_some() => {}
                Some(e) if e.drafts.count() > 0 => self.edit_ask.push(Then::Lock(key.into(), i)),
                Some(_) => v.edit = None,
            },
            Act::Add => {
                take(v);
                if let Some(m) = add_row(v) {
                    self.toast(m);
                }
            }
            Act::Delete => {
                take(v);
                toggle_gone(v);
            }
            Act::Discard => {
                if let Some(e) = v.edit.as_deref_mut().filter(|e| e.open()) {
                    e.typing = None;
                    e.keep();
                    e.drafts = Default::default();
                    e.at_new = None;
                }
            }
            Act::Commit => {
                take(v);
                let tx = v.edit.as_ref().map(|e| e.conn.clone()).is_some_and(|c| self.has_tx(&c));
                if tx { self.send_drafts(key, i) } else { self.edit_ask.push(Then::Apply(key.into(), i)) }
            }
            Act::Stop => {
                let Some((c, s)) = v.edit.as_ref().map(|e| (e.conn.clone(), e.seat.clone())) else { return };
                if let Some(s) = self.live.get(&c).and_then(|l| l.seats.get(&s)) {
                    s.worker.cancel();
                }
            }
        }
    }

    /// The lock asked off: told at once when the result can't be changed;
    /// the rest (rights, keys) the server's asked.
    fn unlock(&mut self, key: &str, i: usize) {
        let Some(v) = self.view_of(key, i) else { return };
        let (sql, from) = (v.sql.clone(), v.from.clone());
        let Some((conn, seat)) = from else {
            self.toast(t("Это сохранённый вывод — выполните запрос, чтобы менять строки", "It's a saved output: run the statement to change its rows"));
            return;
        };
        let Some(spec) = self.spec(&conn) else { return };
        if spec.read_only {
            self.toast(format!("🔒 {}", t("Подключение настроено только для чтения", "The connection is set up as read-only")));
            return;
        }
        let d = self.dialect_of(Some(&conn));
        let p = match edit::plain(&sql, d) {
            Ok(p) => p,
            Err(m) => {
                self.toast(format!("🔒 {m}"));
                return;
            }
        };
        let ctx = self.ctx.clone();
        if !self.ensure_live(&ctx, &conn, None) {
            return;
        }
        self.next_edit += 1;
        let id = self.next_edit;
        // Asked in the result's own session, as it sees the name — but for
        // one that's busy, or holds rows still to load (they'd be lost).
        let own = !self.seat_busy(&conn, &seat) && !self.seat_cursor(&conn, &seat);
        let req = Req::EditTarget { id, schema: p.schema, table: p.table };
        if own {
            if let Some(s) = self.ensure_seat(&conn, &seat) {
                s.worker.send(req);
            }
        } else if let Some(l) = self.live.get(&conn) {
            l.meta.send(req);
        }
        if let Some(v) = self.view_of(key, i) {
            v.edit = Some(Box::new(Edit::new(id, conn, seat)));
        }
    }

    /// The server's answer for a lock.
    pub fn took_target(&mut self, id: u64, target: Result<edit::Target, String>) {
        let Some((key, i)) = self.view_by_edit(id) else { return };
        let v = &self.rt[&key].results[i];
        let conn = v.edit.as_ref().map(|e| e.conn.clone()).unwrap_or_default();
        let d = self.dialect_of(Some(&conn));
        let Some(kind) = self.spec(&conn).map(|s| s.kind) else { return };
        let fit = target.and_then(|tg| edit::fit(kind, &edit::plain(&v.sql, d)?, &v.table.cols, tg));
        let Some(v) = self.view_of(&key, i) else { return };
        match fit {
            Ok(f) => {
                let notes = f.notes.join("\n");
                if let Some(e) = v.edit.as_deref_mut() {
                    e.fit = Some(f);
                }
                if !notes.is_empty() {
                    self.toast(format!("🔓 {notes}"));
                }
            }
            Err(m) => {
                v.edit = None;
                self.toast(format!("🔒 {}: {m}", t("Менять нельзя", "Can't be changed")));
            }
        }
    }

    /// The changes sent, to be written and committed together.
    fn send_drafts(&mut self, key: &str, i: usize) {
        let Some(v) = self.view_of(key, i) else { return };
        let d = v.sql.clone();
        let Some(e) = v.edit.as_deref_mut().filter(|e| e.open() && e.drafts.count() > 0) else { return };
        if let Some((at, m)) = e.check() {
            e.error = Some((Some(at), m));
            return;
        }
        let Some(f) = &e.fit else { return };
        let (plan, ops): (Vec<About>, Vec<edit::Op>) = f.ops(&v.table.rows, &e.drafts).into_iter().unzip();
        let found = f.target.schema.clone();
        let (id, conn, seat) = (e.id, e.conn.clone(), e.seat.clone());
        let dial = self.dialect_of(Some(&conn));
        let Ok(p) = edit::plain(&d, dial) else { return };
        let ctx = self.ctx.clone();
        if !self.ensure_live(&ctx, &conn, None) {
            return;
        }
        let Some(s) = self.ensure_seat(&conn, &seat) else { return };
        s.worker.send(Req::Edit { id, ops, first: (p.schema, p.table, found) });
        if let Some(e) = self.view_of(key, i).and_then(|v| v.edit.as_deref_mut()) {
            e.plan = plan;
            e.sent = Some(Instant::now());
            e.error = None;
        }
    }

    /// The commit's end: the rows shown as they're now, or what failed.
    #[allow(clippy::type_complexity)]
    pub fn edited(&mut self, id: u64, result: Result<Vec<Option<Vec<Option<String>>>>, (Option<usize>, String)>) {
        let Some((key, i)) = self.view_by_edit(id) else {
            // (Its table's gone from the screen meanwhile.)
            self.toast(match result {
                Ok(_) => t("Правки таблицы записаны", "The table's changes are written").to_string(),
                Err((_, m)) => format!("{}: {m}", t("Правки таблицы не записаны", "The table's changes weren't written")),
            });
            return;
        };
        let conn = self.rt[&key].results[i].edit.as_ref().map(|e| e.conn.clone()).unwrap_or_default();
        let dialect = self.dialect_of(Some(&conn));
        let (rels, keys) = self.live.get(&conn).map(|l| (l.rels.clone(), l.keys.clone())).unwrap_or_default();
        let Some(rt) = self.rt.get_mut(&key) else { return };
        let v = &mut rt.results[i];
        let Some(mut e) = v.edit.take() else { return };
        e.sent = None;
        let plan = std::mem::take(&mut e.plan);
        let said = match result {
            Ok(back) => {
                let sqls: Vec<String> = e.fit.as_ref().map(|f| f.ops(&v.table.rows, &e.drafts).into_iter().map(|o| o.1.sql).collect()).unwrap_or_default();
                let (a, b, c) = e.drafts.counts();
                let places: Vec<usize> = e.fit.as_ref().map(|f| f.back_cols().into_iter().map(|c| c.0).collect()).unwrap_or_default();
                for (about, fresh) in plan.iter().zip(back) {
                    let mut row = match *about {
                        About::Gone(_) => continue,
                        About::Changed(r) => {
                            let mut row = v.table.rows[r].clone();
                            for (&(_, c), val) in e.drafts.cells.range((r, 0)..(r + 1, 0)) {
                                row[c] = val.clone();
                            }
                            row
                        }
                        About::Added(k) => e.drafts.new[k].iter().map(|x| if let New::Text(s) = x { Some(s.clone()) } else { None }).collect(),
                    };
                    for (&at, val) in places.iter().zip(fresh.into_iter().flatten()) {
                        row[at] = val;
                    }
                    match *about {
                        About::Changed(r) => v.table.rows[r] = row,
                        _ => v.table.rows.push(row),
                    }
                }
                if !e.drafts.gone.is_empty() {
                    let mut k = 0;
                    v.table.rows.retain(|_| {
                        k += 1;
                        !e.drafts.gone.contains(&(k - 1))
                    });
                    v.sel = None;
                    v.anchor = None;
                }
                v.rows_picked.clear();
                v.cells.clear();
                e.drafts = Default::default();
                e.undo.clear();
                e.at_new = None;
                e.error = None;
                crate::results::reorder(v);
                let m = format!("{}: {} {a}, {} {c}, {} {b}", t("Правки записаны", "The changes are written"), t("изменено", "changed"), t("добавлено", "added"), t("удалено", "deleted"));
                let mut text = format!("{m}\n{}", sqls.iter().take(20).map(|s| crate::app::head(s, 300)).collect::<Vec<_>>().join("\n"));
                if sqls.len() > 20 {
                    text += &format!("\n… +{}", sqls.len() - 20);
                }
                rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Ok, text, at: None });
                m
            }
            Err((k, m)) => {
                let at = k.and_then(|k| plan.get(k).copied());
                let sql = k.and_then(|k| e.fit.as_ref().and_then(|f| f.ops(&v.table.rows, &e.drafts).into_iter().nth(k))).map(|o| o.1.sql).unwrap_or_default();
                let plain = crate::db::errors::understand(&m, None, &sql, &rels, &keys, dialect).0;
                let said = match &plain.hint {
                    Some(h) => format!("{}\n{h}", plain.sentence()),
                    None => plain.sentence(),
                };
                rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Error, text: format!("{}: {m}\n{sql}", t("Правки не записаны", "The changes weren't written")), at: None });
                // The row it's about, in sight.
                let v = &mut rt.results[i];
                match at {
                    Some(About::Gone(r) | About::Changed(r)) => {
                        let c = e.drafts.cells.range((r, 0)..(r + 1, 0)).next().map_or(v.cols.first().copied().unwrap_or(0), |x| x.0.1);
                        v.sel = Some((r, c));
                        e.at_new = None;
                        v.reveal = true;
                    }
                    Some(About::Added(k)) => {
                        e.at_new = Some((k, 0));
                        v.reveal = true;
                    }
                    None => {}
                }
                e.error = Some((at, said.clone()));
                format!("{}: {said}", t("Правки не записаны", "The changes weren't written"))
            }
        };
        rt.results[i].edit = Some(e);
        self.toast(said);
    }
}

/// Changes about to be lost (or written for good): asked.
pub fn ask(app: &mut App, ctx: &egui::Context) {
    let Some(a) = app.edit_ask.pop() else { return };
    let n = match &a {
        Then::Lock(k, _) | Then::Apply(k, _) => app.drafts_of(k),
        Then::Run { tab, .. } => app.drafts_of(tab),
        Then::Script { key, .. } => app.drafts_of(key),
        Then::Close { ids, .. } | Then::CloseWs { ids, .. } => ids.iter().map(|i| app.drafts_in_tab(i)).sum(),
        Then::Quit => app.drafts_all(),
    };
    let apply = matches!(a, Then::Apply(..));
    let mut done = None;
    egui::Modal::new(egui::Id::new("edit-ask")).show(ctx, |ui| {
        ui.set_width(480.0);
        ui.heading(if apply { t("Применить правки?", "Apply the changes?") } else { t("Правки таблицы не записаны", "The table's changes aren't written") });
        ui.label(if apply {
            format!("{}: {n}. {}", t("Строк", "Rows"), t("База без транзакций: правки применятся сразу, откатить их нельзя.", "The database has no transactions: they apply at once and can't be rolled back."))
        } else {
            let what = match &a {
                Then::Run { .. } | Then::Script { .. } => t("Новый запуск заменит таблицу, и они пропадут.", "The new run replaces the table and they'd be lost."),
                _ => t("Если продолжить, они пропадут.", "They'd be lost if you go on."),
            };
            format!("{}: {n}. {what}", t("Строк с правками", "Rows with changes"))
        });
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let go = if apply { t("Применить", "Apply") } else { t("Отбросить правки", "Drop the changes") };
            if ui.button(RichText::new(go).strong()).clicked() {
                done = Some(true);
            }
            if ui.button(t("Отмена", "Cancel")).clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                done = Some(false);
            }
        });
    });
    match done {
        None => app.edit_ask.push(a),
        Some(false) => {}
        Some(true) => match a {
            Then::Lock(k, i) => {
                if let Some(v) = app.view_of(&k, i) {
                    v.edit = None;
                }
            }
            Then::Apply(k, i) => app.send_drafts(&k, i),
            Then::Run { tab, stmts, conn } => {
                app.drop_drafts(|k| k == tab);
                app.dispatch_now(ctx, tab, stmts, &conn);
            }
            Then::Script { key, prog, scope, conn } => {
                app.drop_drafts(|k| k == key);
                app.dispatch_script_now(ctx, key, *prog, scope, &conn);
            }
            Then::Close { wi, ids } => {
                app.drop_drafts(|k| ids.iter().any(|i| k == i || k.starts_with(&format!("{i}#"))));
                app.ask_close_tabs(wi, ids);
            }
            Then::CloseWs { id, ids } => {
                app.drop_drafts(|k| ids.iter().any(|i| k == i || k.starts_with(&format!("{i}#"))));
                app.ask_close_ws(&id);
            }
            Then::Quit => {
                app.drop_drafts(|_| true);
                app.quit_after_runs(ctx);
            }
        },
    }
}

