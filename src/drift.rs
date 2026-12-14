//! An object's code open in a tab against what the database has now. It's
//! looked at again while the tab's open (every half a minute, on coming
//! back to it, after a run) and before the object's written. Changed there
//! and not here, the tab follows quietly; changed on both sides, a window
//! shows the difference: the database's taken, or it's put off till the
//! object's written, when the window asks again.

use std::time::{Duration, Instant};

use eframe::egui;
use egui::RichText;

use crate::app::{App, ConnState};
use crate::config::{Origin, Tab};
use crate::db::{Failure, ObjKind, Req, Stmt};
use crate::diff::{self, Line};
use crate::i18n::t;
use crate::script::Program;
use crate::sql::Dialect;
use crate::sql::lex::{self, Tk};

/// Between looks while the tab's simply open.
const EVERY: Duration = Duration::from_secs(30);
/// An answer not waited for longer: before a run, and at all.
const GATE_WAIT: Duration = Duration::from_secs(10);
const LOST: Duration = Duration::from_secs(90);

/// What a tab's runtime keeps of it.
#[derive(Default)]
pub struct State {
    /// To be looked at as soon as it can be.
    pub due: bool,
    last: Option<Instant>,
    asked: Option<Instant>,
    stamp: Option<String>,
    /// What the database has, where both sides changed it.
    pub theirs: Option<Theirs>,
    /// That one's been put off (its mark).
    later: Option<u64>,
    pub open: bool,
    /// A run waiting for the answer.
    gate: Option<Gate>,
    /// The session the object was last run in.
    seat: String,
    view: View,
}

#[cfg(test)]
impl State {
    /// No answer waited for.
    pub fn idle(&self) -> bool {
        self.asked.is_none()
    }
}

pub struct Theirs {
    mark: u64,
    text: [String; 2],
    /// Which parts both changed.
    pub parts: [bool; 2],
}

#[derive(Default)]
struct View {
    body: bool,
    /// What they changed (else theirs against ours).
    was: bool,
    shown: Option<(bool, bool, u64)>,
    left: String,
    right: String,
    lines: Vec<Line>,
    rows: Vec<Result<Line, usize>>,
}

struct Gate {
    what: What,
    conn: String,
    since: Instant,
    /// The answer's in: the window asks.
    asks: bool,
}

enum What {
    Run(Vec<Stmt>),
    Script(Box<Program>, Option<String>),
}

/// The same for a text on any day, in any build.
fn mark(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3))
}

/// Alike but for what isn't the code's: spaces at the ends of lines, the
/// closing signs, a MySQL table's counter.
fn alike(a: &str, b: &str) -> bool {
    let lines = |s: &str| {
        let s = s.trim_start().trim_end_matches(|c: char| c.is_whitespace() || c == '/' || c == ';');
        s.lines().map(|l| no_counter(l.trim_end())).collect::<Vec<_>>()
    };
    a == b || lines(a) == lines(b)
}

fn no_counter(l: &str) -> String {
    match l.find(" AUTO_INCREMENT=").filter(|_| l.starts_with(')')) {
        Some(i) => {
            let rest = l[i + 16..].trim_start_matches(|c: char| c.is_ascii_digit());
            format!("{}{rest}", &l[..i])
        }
        None => l.to_string(),
    }
}

/// The database's text as a tab shows it: the specification (or all), the
/// body.
fn shown(raw: &str, bare: bool, d: Dialect) -> [String; 2] {
    let s = if bare { crate::sql::complete::bare_names(raw, d) } else { raw.to_string() };
    match crate::sql::outline::split_package(&s) {
        Some((a, b)) => [a, b],
        None => [s, String::new()],
    }
}

/// The origin of a tab opened with `raw` (None: nothing to follow — a
/// sequence moves by itself, a job has its designer).
pub fn origin(conn: &str, path: Vec<String>, kind: ObjKind, raw: &str, bare: bool, d: Dialect) -> Option<Origin> {
    if matches!(kind, ObjKind::Sequence | ObjKind::Job) || raw.trim().is_empty() {
        return None;
    }
    Some(Origin { conn: conn.into(), path, kind, mark: mark(raw), base: shown(raw, bare, d), applied: [false; 2] })
}

/// The tab's parts as they're now: the specification (or all), the body.
fn ours(tab: &Tab) -> [String; 2] {
    match tab.parts() {
        Some((a, b)) => [a.to_string(), b.to_string()],
        None => [tab.text.clone(), String::new()],
    }
}

/// Puts a part's text in the tab (a body come or gone with it).
fn put(tab: &mut Tab, part: usize, s: String) {
    if part == 0 {
        match tab.other.as_mut().filter(|_| tab.on_body) {
            Some(o) => *o = s,
            None => tab.text = s,
        }
    } else if s.is_empty() {
        tab.show_part(false);
        tab.other = None;
    } else if tab.on_body && tab.other.is_some() {
        tab.text = s;
    } else {
        tab.other = Some(s);
        tab.on_body = false;
    }
    tab.modified = tab.path.is_some();
}

/// Which part of the tab's object a statement makes, changes or drops.
fn part_of(o: &Origin, split: bool, sql: &str, d: Dialect) -> Option<usize> {
    let toks: Vec<lex::Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).take(40).collect();
    let word = |k: usize| toks.get(k).filter(|t| matches!(t.kind, Tk::Word | Tk::Keyword)).map(|t| t.text(sql).to_lowercase()).unwrap_or_default();
    if !matches!(word(0).as_str(), "create" | "alter" | "drop") {
        return None;
    }
    let mut k = (1..toks.len()).find(|&k| matches!(word(k).as_str(), "package" | "type" | "function" | "procedure" | "view" | "table" | "trigger" | "index" | "dictionary" | "synonym"))? + 1;
    let body = word(k) == "body" && toks.get(k + 1).is_some_and(|t| matches!(t.kind, Tk::Word | Tk::Keyword | Tk::Quoted));
    if body {
        k += 1;
    }
    while matches!(word(k).as_str(), "if" | "not" | "exists" | "concurrently") {
        k += 1;
    }
    while toks.get(k + 1).is_some_and(|t| t.kind == Tk::Dot) {
        k += 2;
    }
    let name = toks.get(k)?.text(sql).trim_matches(['"', '`', '[', ']']).to_lowercase();
    let mut want = o.path.last()?.to_lowercase();
    if matches!(o.kind, ObjKind::Function | ObjKind::Procedure) {
        want.truncate(want.find('(').unwrap_or(want.len()));
    }
    (name == want).then_some((body && split) as usize)
}

fn tab_mut<'a>(app: &'a mut App, id: &str) -> Option<&'a mut Tab> {
    app.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == id)
}

/// A statement of the tab's run over: its object was written by it.
pub fn ran(app: &mut App, tab: &str, conn: &str, seat: &str, sql: &str, failed: Option<&Failure>) {
    // (Compiled with errors: kept by the server all the same.)
    if failed.is_some_and(|f| !f.message.contains("compiled with errors")) {
        return;
    }
    let d = app.dialect_of(Some(conn));
    let Some(tb) = tab_mut(app, tab) else { return };
    let split = tb.other.is_some();
    let Some(o) = tb.origin.as_mut().filter(|o| o.conn == conn) else { return };
    let Some(part) = part_of(o, split, sql, d) else { return };
    o.applied[part] = true;
    app.rt.entry(tab.to_string()).or_default().drift.seat = seat.to_string();
    app.touch();
}

/// A session's transaction is over: what it wrote is there to be seen, or
/// (`back`) never was.
pub fn ended(app: &mut App, conn: &str, seat: &str, back: bool) {
    let mut any = false;
    for tb in app.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()) {
        let Some(o) = tb.origin.as_mut().filter(|o| o.conn == conn && o.applied != [false; 2]) else { continue };
        let Some(rt) = app.rt.get_mut(&tb.id).filter(|r| r.drift.seat == seat) else { continue };
        if back {
            o.applied = [false; 2];
            any = true;
        }
        rt.drift.due = true;
    }
    if any {
        app.touch();
    }
}

/// Written in a transaction still open: nothing to see yet (and the
/// object may be locked by it).
fn in_transaction(app: &App, tab: &Tab) -> bool {
    let Some(o) = tab.origin.as_ref().filter(|o| o.applied != [false; 2]) else { return false };
    let seat = app.rt.get(&tab.id).map(|r| r.drift.seat.as_str()).unwrap_or_default();
    app.live.get(&o.conn).and_then(|l| l.seats.get(seat)).is_some_and(|s| s.pending)
}

fn ask(app: &mut App, tab: &str, open: bool) {
    let Some(tb) = app.find_tab(tab) else { return };
    let Some(o) = tb.origin.clone() else { return };
    let Some(l) = app.live.get(&o.conn) else { return };
    let st = &mut app.rt.entry(tab.to_string()).or_default().drift;
    // (Before a run: read whatever the stamp says.)
    let stamp = if open { None } else { st.stamp.clone() };
    st.asked = Some(Instant::now());
    st.last = Some(Instant::now());
    st.due = false;
    l.meta.send(Req::Check { tab: tab.to_string(), path: o.path, kind: o.kind, stamp, open });
}

/// Each frame: the shown tab's object looked at when it's time, a run that
/// waited too long let go.
pub fn tick(app: &mut App, ctx: &egui::Context) {
    let id = app.tab().id.clone();
    let focused = ctx.input(|i| i.focused);
    let back = app.drift_at != (id.clone(), focused);
    if back {
        app.drift_at = (id.clone(), focused);
    }
    let late: Vec<String> = app.rt.iter().filter(|(_, r)| r.drift.gate.as_ref().is_some_and(|g| !g.asks && g.since.elapsed() > GATE_WAIT)).map(|(k, _)| k.clone()).collect();
    for k in late {
        app.toast(t("База не ответила, менялся ли объект, — выполняю так", "The database didn't say whether the object changed: running anyway"));
        go(app, ctx, &k);
    }
    let tab = app.tab();
    let Some(o) = tab.origin.as_ref() else { return };
    let code = tab.object.as_ref().is_none_or(|x| x.code) && !tab.is_notebook();
    let ready = app.live.get(&o.conn).is_some_and(|l| l.state == ConnState::Ready);
    if !focused || !code || !ready || app.tab_held_elsewhere() || in_transaction(app, tab) {
        return;
    }
    let Some(rt) = app.rt.get_mut(&id) else { return };
    let st = &mut rt.drift;
    if rt.run.is_some() || st.asked.is_some_and(|a| a.elapsed() < LOST) {
        return;
    }
    let old = |d: Duration| st.last.is_none_or(|l| l.elapsed() > d);
    if st.due || old(EVERY) || (back && old(Duration::from_secs(3))) {
        ask(app, &id, false);
    }
}

/// The database's answer.
pub fn checked(app: &mut App, ctx: &egui::Context, tab: &str, path: &[String], stamp: Option<String>, text: Option<Result<String, String>>) {
    let bare = app.settings.format.bare_names;
    let Some(conn) = app.find_tab(tab).and_then(|tb| tb.origin.as_ref()).filter(|o| o.path == path).map(|o| o.conn.clone()) else { return };
    let d = app.dialect_of(Some(&conn));
    let st = &mut app.rt.entry(tab.to_string()).or_default().drift;
    st.asked = None;
    let raw = match text {
        // As it was at the last look.
        None => return,
        // (Gone, locked, no rights: nothing to compare with.)
        Some(Err(_)) => return answered(app, ctx, tab),
        Some(Ok(s)) if s.trim().is_empty() => return answered(app, ctx, tab),
        Some(Ok(s)) => s,
    };
    st.stamp = stamp;
    let now = mark(&raw);
    let theirs = shown(&raw, bare, d);
    let (mut both, mut followed, mut saved) = ([false; 2], false, false);
    let mut title = String::new();
    if let Some(tb) = tab_mut(app, tab) {
        let mine = ours(tb);
        let Some(mut o) = tb.origin.take() else { return };
        for k in 0..2 {
            let wrote = std::mem::take(&mut o.applied[k]);
            saved |= wrote;
            if o.mark == now || alike(&o.base[k], &theirs[k]) {
                continue;
            }
            if wrote || alike(&mine[k], &theirs[k]) {
                // Our own, as the server put it.
            } else if alike(&mine[k], &o.base[k]) {
                put(tb, k, theirs[k].clone());
                followed = true;
            } else {
                both[k] = true;
                continue;
            }
            o.base[k] = theirs[k].clone();
            saved = true;
        }
        if both == [false; 2] && o.mark != now {
            o.mark = now;
            saved = true;
        }
        title = tb.title.clone();
        tb.origin = Some(o);
    }
    if saved {
        app.touch();
    }
    if followed {
        let rt = app.rt.entry(tab.to_string()).or_default();
        rt.server_err = None;
        // (A run waiting holds the old text: not to be put back over it.)
        let stopped = rt.drift.gate.take().is_some();
        app.toast(format!(
            "«{title}»: {}",
            if stopped { t("изменён в базе — код во вкладке обновлён, запуск отменён", "changed in the database: the tab's code is up to date, the run's called off") } else { t("изменён в базе — код во вкладке обновлён", "changed in the database: the tab's code is up to date") }
        ));
    }
    let st = &mut app.rt.entry(tab.to_string()).or_default().drift;
    if both == [false; 2] {
        st.theirs = None;
        st.open = false;
    } else {
        st.view = View { body: !both[0], ..Default::default() };
        st.theirs = Some(Theirs { mark: now, text: theirs, parts: both });
        st.open |= st.later != Some(now);
    }
    answered(app, ctx, tab);
}

/// A run waiting for the answer: on, or the window asks.
fn answered(app: &mut App, ctx: &egui::Context, tab: &str) {
    let Some(st) = app.rt.get_mut(tab).map(|r| &mut r.drift) else { return };
    let clash = st.theirs.is_some();
    let Some(g) = st.gate.as_mut() else { return };
    if clash {
        g.asks = true;
        st.open = true;
    } else {
        go(app, ctx, tab);
    }
}

/// The run that waited, now.
fn go(app: &mut App, ctx: &egui::Context, tab: &str) {
    let Some(g) = app.rt.get_mut(tab).and_then(|r| r.drift.gate.take()) else { return };
    app.drift_sure = true;
    match g.what {
        What::Run(stmts) => app.dispatch_now(ctx, tab.to_string(), stmts, &g.conn),
        What::Script(prog, scope) => app.dispatch_script_now(ctx, tab.to_string(), *prog, scope, &g.conn),
    }
    app.drift_sure = false;
}

/// Whether a run writing `sqls` has to wait till the object's looked at.
fn waits(app: &mut App, tab: &str, sqls: &[&str], conn: &str) -> bool {
    if app.drift_sure {
        return false;
    }
    let d = app.dialect_of(Some(conn));
    let Some(tb) = app.find_tab(tab) else { return false };
    let Some(o) = tb.origin.as_ref().filter(|o| o.conn == conn) else { return false };
    let split = tb.other.is_some();
    sqls.iter().any(|s| part_of(o, split, s, d).is_some()) && !in_transaction(app, tb)
}

fn hold(app: &mut App, tab: &str, what: What, conn: &str) {
    let st = &mut app.rt.entry(tab.to_string()).or_default().drift;
    // (Asked twice: the first one's waiting already.)
    if st.gate.is_none() {
        st.gate = Some(Gate { what, conn: conn.into(), since: Instant::now(), asks: false });
        ask(app, tab, true);
    }
}

/// Statements about to run: handed back to go on with, or kept till the
/// database says whether the object's the same.
pub fn gate_run(app: &mut App, tab: &str, stmts: Vec<Stmt>, conn: &str) -> Option<Vec<Stmt>> {
    if !waits(app, tab, &stmts.iter().map(|s| s.sql.as_str()).collect::<Vec<_>>(), conn) {
        return Some(stmts);
    }
    hold(app, tab, What::Run(stmts), conn);
    None
}

/// …a script.
pub fn gate_script(app: &mut App, tab: &str, mut prog: Program, scope: Option<String>, conn: &str) -> Option<(Program, Option<String>)> {
    let sqls: Vec<String> = prog.sql_mut().into_iter().map(|s| s.sql.clone()).collect();
    if !waits(app, tab, &sqls.iter().map(String::as_str).collect::<Vec<_>>(), conn) {
        return Some((prog, scope));
    }
    hold(app, tab, What::Script(Box::new(prog), scope), conn);
    None
}

/// Beside the lock: the object changed there too (a click: the window).
pub fn mark_button(app: &mut App, ui: &mut egui::Ui) {
    let id = app.tab().id.clone();
    let Some(st) = app.rt.get_mut(&id).map(|r| &mut r.drift) else { return };
    if st.gate.as_ref().is_some_and(|g| !g.asks && g.since.elapsed().as_millis() > 300) {
        ui.add_space(8.0);
        ui.add(egui::Spinner::new().size(14.0));
        ui.label(RichText::new(t("сверяю с базой…", "comparing with the database…")).weak().small());
    }
    if st.theirs.is_some() {
        ui.add_space(8.0);
        let amber = if ui.visuals().dark_mode { egui::Color32::from_rgb(250, 190, 60) } else { egui::Color32::from_rgb(175, 105, 0) };
        let tip = t("Пока вы правили, объект изменили в базе. Щелчок — показать разницу. Перед записью окно спросит ещё раз", "The object was changed in the database while you edited it. Click: the difference. The window asks again before it's written");
        if ui.button(RichText::new(format!("⚠ {}", t("Изменён в базе", "Changed in the database"))).color(amber)).on_hover_text(tip).clicked() {
            st.open = true;
        }
    }
}

enum Act {
    Take,
    Later,
    Write,
}

/// The window: the difference, and what to do about it.
pub fn window(app: &mut App, ctx: &egui::Context) {
    // (The shown tab's; another's waits till it's come back to.)
    let id = app.tab().id.clone();
    if !app.rt.get(&id).is_some_and(|r| r.drift.open && r.drift.theirs.is_some() && r.run.is_none()) {
        return;
    }
    let mine = ours(app.tab());
    let title = app.tab().title.clone();
    let Some(base) = app.tab().origin.as_ref().map(|o| o.base.clone()) else { return };
    let st = &mut app.rt.get_mut(&id).unwrap().drift;
    let th = st.theirs.as_ref().unwrap();
    let writing = st.gate.as_ref().is_some_and(|g| g.asks);
    let v = &mut st.view;
    let key = (v.body, v.was, th.mark);
    if v.shown != Some(key) {
        let k = v.body as usize;
        (v.left, v.right) = if v.was { (base[k].clone(), th.text[k].clone()) } else { (th.text[k].clone(), mine[k].clone()) };
        v.lines = diff::lines(&v.left, &v.right);
        v.rows = diff::folded(&v.lines, 3);
        v.shown = Some(key);
    }
    let mut act = None;
    let r = egui::Modal::new(egui::Id::new("drift")).show(ctx, |ui| {
        let screen = ui.ctx().content_rect();
        let w = (screen.width() - 80.0).clamp(320.0, 1150.0);
        ui.set_width(w);
        ui.heading(if writing { t("Точно записать поверх?", "Write over it?") } else { t("Объект изменили в базе", "The object was changed in the database") });
        let what = if writing {
            t("его изменили в базе, пока вы правили. Запись сотрёт те изменения и оставит ваши.", "it was changed in the database while you edited it. Writing yours wipes those changes out.")
        } else {
            t("пока вы правили код, его изменил кто-то ещё (или другая вкладка). Ваши правки на месте, в базу ничего не записано.", "while you edited the code, someone else (or another tab) changed it. Your edits are kept, nothing's been written.")
        };
        ui.label(format!("«{title}»: {what}"));
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut v.was, false, t("В базе ↔ у меня", "Database ↔ mine"));
            ui.selectable_value(&mut v.was, true, t("Что изменили в базе", "What changed in the database"));
            if th.parts == [true; 2] {
                ui.separator();
                ui.selectable_value(&mut v.body, false, t("Спецификация", "Specification"));
                ui.selectable_value(&mut v.body, true, t("Тело", "Body"));
            }
        });
        ui.add_space(2.0);
        let (l, r) = if v.was { (t("Было", "Before"), t("Стало в базе", "In the database now")) } else { (t("В базе сейчас", "In the database now"), t("У меня", "Mine")) };
        ui.horizontal(|ui| {
            // (Each over its side's code.)
            let x = ui.max_rect().left();
            let half = (ui.available_width() - 10.0) / 2.0;
            ui.add_space(38.0);
            ui.label(RichText::new(l).strong());
            ui.add_space((x + half + 48.0 - ui.cursor().left()).max(8.0));
            ui.label(RichText::new(r).strong());
        });
        crate::diff_ui::counts(ui, &v.lines);
        // (As tall as its lines ask, within the window.)
        let row = ui.spacing().interact_size.y + ui.spacing().item_spacing.y;
        let h = (v.rows.len() as f32 * row + 8.0).clamp(120.0, 520.0).min((screen.height() - 330.0).max(90.0));
        ui.allocate_ui(egui::vec2(w, h), |ui| {
            ui.set_min_height(h);
            let dark = ui.visuals().dark_mode;
            crate::diff_ui::side_by_side(ui, &v.left, &v.right, &v.rows, dark);
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if writing && ui.button(RichText::new(t("Записать моё поверх", "Write mine over it")).strong()).clicked() {
                act = Some(Act::Write);
            }
            if ui.button(format!("⟲ {}", t("Отменить мои правки", "Cancel my changes"))).on_hover_text(t("Во вкладке будет то, что сейчас в базе. Ctrl+Z в редакторе вернёт ваш текст", "The tab takes what the database has now. Ctrl+Z in the editor brings your text back")).clicked() {
                act = Some(Act::Take);
            }
            let later = if writing { t("Пока не записывать", "Not now") } else { t("Отложить до записи", "Put off till I write it") };
            if ui.button(later).on_hover_text(t("Правьте дальше: перед записью в базу окно спросит ещё раз", "Go on editing: the window asks again before it's written")).clicked() {
                act = Some(Act::Later);
            }
        });
    });
    if act.is_none() && r.should_close() {
        act = Some(Act::Later);
    }
    let Some(act) = act else { return };
    st.open = false;
    // (The click took the keys away from the code.)
    app.rt.get_mut(&id).unwrap().ed.refocus();
    let st = &mut app.rt.get_mut(&id).unwrap().drift;
    let th = st.theirs.as_ref().unwrap();
    match act {
        Act::Later => {
            st.later = Some(th.mark);
            st.gate = None;
        }
        Act::Write => {
            st.later = Some(th.mark);
            go(app, ctx, &id);
        }
        Act::Take => {
            st.gate = None;
            let th = st.theirs.take().unwrap();
            let tb = app.tab_mut();
            for k in (0..2).filter(|k| th.parts[*k]) {
                crate::editor::replacing(ctx, &id, k == 1, &mine[k]);
                put(tb, k, th.text[k].clone());
            }
            if let Some(o) = tb.origin.as_mut() {
                o.base = th.text;
                o.mark = th.mark;
            }
            let rt = app.rt.entry(id).or_default();
            rt.server_err = None;
            app.touch();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_objects_own_statements() {
        let o = |kind, path: &[&str]| Origin { conn: "c".into(), path: path.iter().map(|s| s.to_string()).collect(), kind, mark: 0, base: Default::default(), applied: [false; 2] };
        let pkg = o(ObjKind::Package, &["SHOP", "packages", "SHOP_PKG"]);
        let ora = |s: &str| part_of(&pkg, true, s, Dialect::Oracle);
        assert_eq!(ora("CREATE OR REPLACE EDITIONABLE PACKAGE \"SHOP\".\"SHOP_PKG\" as end;"), Some(0));
        assert_eq!(ora("create or replace package body shop_pkg as end;"), Some(1));
        assert_eq!(ora("create or replace package body shop.other_pkg as end;"), None);
        assert_eq!(ora("select * from shop_pkg"), None);
        assert_eq!(part_of(&pkg, false, "create package body shop_pkg as end;", Dialect::Oracle), Some(0));
        let f = o(ObjKind::Function, &["shop", "functions", "vat"]);
        assert_eq!(part_of(&f, false, "CREATE DEFINER=`zapros`@`localhost` FUNCTION `vat`(x int) returns int return 1", Dialect::MySql), Some(0));
        assert_eq!(part_of(&f, false, "drop function if exists shop.vat", Dialect::MySql), Some(0));
        let v = o(ObjKind::View, &["shop", "views", "v"]);
        assert_eq!(part_of(&v, false, "CREATE ALGORITHM=UNDEFINED DEFINER=`z`@`%` SQL SECURITY DEFINER VIEW `shop`.`v` AS select 1", Dialect::MySql), Some(0));
        let g = o(ObjKind::Function, &["public", "functions", "calc(x integer)"]);
        assert_eq!(part_of(&g, false, "create or replace function public.calc(x int) returns int", Dialect::Postgres), Some(0));
    }

    #[test]
    fn counters_and_tails_are_no_change() {
        assert!(alike("CREATE TABLE `t` (\n  `id` int\n) ENGINE=InnoDB AUTO_INCREMENT=7 DEFAULT CHARSET=utf8mb4;\n", "CREATE TABLE `t` (\n  `id` int\n) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;"));
        assert!(alike("begin\n  x;  \nend;\n/\n", "begin\n  x;\nend;"));
        assert!(!alike("select 1", "select 2"));
        assert!(!alike("a\n  b", "a\nb"));
    }

    #[test]
    fn parts_put_back() {
        let mut tb = Tab { text: "S".into(), ..Default::default() };
        put(&mut tb, 1, "B".into());
        assert_eq!(tb.parts(), Some(("S", "B")));
        tb.show_part(true);
        put(&mut tb, 0, "S2".into());
        put(&mut tb, 1, "B2".into());
        assert_eq!((tb.parts(), tb.on_body), (Some(("S2", "B2")), true));
        put(&mut tb, 1, String::new());
        assert_eq!((tb.text.as_str(), tb.other.as_deref(), tb.on_body), ("S2", None, false));
    }
}
