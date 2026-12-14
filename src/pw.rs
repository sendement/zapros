//! A connection's password running out: told in good time, and changed
//! from here — an expired one too, where the server lets that be done at
//! the login (Oracle, MySQL).

use std::sync::{Arc, Mutex};

use egui::{Color32, RichText};

use crate::app::App;
use crate::db::{Kind, Spec};
use crate::i18n::t;

/// What the server says of the password in use.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Info {
    /// Seconds till it runs out (gone already: below 0). None: never, or
    /// not told (`known`).
    pub left: Option<i64>,
    pub known: bool,
    /// The user may set a new term along with the password.
    pub term: bool,
}

/// How long the new one lasts (where the user may say so).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Term {
    #[default]
    Keep,
    Days(u32),
    Never,
}

/// The password a connection's workers log in with, one for all of them:
/// changed, the next login of any takes the new one (an old one tried
/// over and over could lock the account).
#[derive(Default)]
pub struct Pass(Mutex<Held>);

#[derive(Default)]
struct Held {
    /// Typed in ("": it's in the secret store).
    given: String,
    /// As the store gave it.
    stored: Option<String>,
}

impl Pass {
    pub fn new(given: String) -> Arc<Pass> {
        Arc::new(Pass(Mutex::new(Held { given, stored: None })))
    }

    /// What was typed in ("": the saved one's used).
    pub fn given(&self) -> String {
        self.0.lock().unwrap().given.clone()
    }

    /// The password to log in with. May wait on the secret store.
    pub fn read(&self, spec: &Spec) -> String {
        {
            let h = self.0.lock().unwrap();
            if !h.given.is_empty() || !spec.save_password || spec.kind == Kind::Sqlite {
                return h.given.clone();
            }
            if let Some(s) = &h.stored {
                return s.clone();
            }
        }
        let s = crate::secrets::get(&spec.id).unwrap_or_default();
        self.0.lock().unwrap().stored = Some(s.clone());
        s
    }

    /// The login was refused: whether the store holds another one by now
    /// (changed in another window).
    pub fn reread(&self, spec: &Spec) -> bool {
        if !spec.save_password || !self.given().is_empty() {
            return false;
        }
        let s = crate::secrets::get(&spec.id).unwrap_or_default();
        let mut h = self.0.lock().unwrap();
        let other = !s.is_empty() && h.stored.as_deref() != Some(s.as_str());
        if other {
            h.stored = Some(s);
        }
        other
    }

    fn renewed(&self, new: &str, saved: bool) {
        let mut h = self.0.lock().unwrap();
        if !h.given.is_empty() || !saved {
            h.given = new.to_string();
        }
        h.stored = Some(new.to_string());
    }

    fn swap(&self, old: &str, new: &str) {
        let mut h = self.0.lock().unwrap();
        if h.given == old {
            h.given = new.to_string();
        }
        if h.stored.as_deref() == Some(old) {
            h.stored = Some(new.to_string());
        }
    }
}

/// A login refused only as the password ran out: it can be changed then
/// and there.
pub fn expired(m: &str) -> bool {
    m.contains("ORA-28001") || m.contains("ERROR 1862") || m.contains("Your password has expired")
}

/// Whether two connections log in as the same user of the same server.
fn same_user(a: &Spec, b: &Spec) -> bool {
    let host = |s: &Spec| match s.host.trim().to_lowercase().as_str() {
        "" | "127.0.0.1" => "localhost".to_string(),
        h => h.to_string(),
    };
    let port = |s: &Spec| if s.port == 0 { s.kind.default_port() } else { s.port };
    // (Oracle: each service may be a database of its own; its names'
    // case doesn't matter.)
    let ora = a.kind == Kind::Oracle;
    a.kind == b.kind
        && a.kind != Kind::Sqlite
        && host(a) == host(b)
        && port(a) == port(b)
        && if ora { a.user.trim().eq_ignore_ascii_case(b.user.trim()) && a.database.trim().eq_ignore_ascii_case(b.database.trim()) } else { a.user.trim() == b.user.trim() }
}

/// The signs a made-up password may have: not quotes, a backslash, a space,
/// `@` `/` `:` (they cut "user/password@host" apart), `&` `;` `|` `<` `>`
/// (SQL*Plus's and shells' own), `?` ("=?" in a ClickHouse header is
/// taken for encoded text).
pub const SIGNS: &[u8] = b"!#$%*+-.=^_~";

/// One that goes by the usual rules: 20 characters, starting with a
/// letter, with capitals, small letters, digits and three different signs.
pub fn made_up() -> String {
    const SETS: [&[u8]; 4] = [b"ABCDEFGHJKLMNPQRSTUVWXYZ", b"abcdefghijkmnpqrstuvwxyz", b"23456789", SIGNS];
    let all: Vec<u8> = SETS[..3].concat();
    // (Even among `n`: bytes past the last whole round are thrown away.)
    let pick = |n: usize| loop {
        let mut b = [0u8; 1];
        getrandom::fill(&mut b).expect("random bytes");
        if (b[0] as usize) < 256 / n * n {
            return b[0] as usize % n;
        }
    };
    let letters: Vec<u8> = SETS[..2].concat();
    let mut v = vec![letters[pick(letters.len())]];
    let mut rest: Vec<u8> = SETS.iter().map(|s| s[pick(s.len())]).collect();
    while rest.len() < 6 {
        let c = SIGNS[pick(SIGNS.len())];
        if !rest.contains(&c) {
            rest.push(c);
        }
    }
    while rest.len() < 19 {
        rest.push(all[pick(all.len())]);
    }
    for i in (1..rest.len()).rev() {
        rest.swap(i, pick(i + 1));
    }
    v.extend(rest);
    String::from_utf8(v).unwrap()
}

/// "5 дней", "1 час": whole days, below two of them hours.
fn span(secs: i64) -> String {
    let (n, forms, en) = if secs >= 2 * 86400 { (secs / 86400, ["день", "дня", "дней"], "day") } else { ((secs / 3600).max(1), ["час", "часа", "часов"], "hour") };
    if crate::i18n::is_ru() {
        let f = match (n % 10, n % 100) {
            (_, 11..=14) => 2,
            (1, _) => 0,
            (2..=4, _) => 1,
            _ => 2,
        };
        format!("{n} {}", forms[f])
    } else {
        format!("{n} {en}{}", if n == 1 { "" } else { "s" })
    }
}

/// When it runs out, in words (`left`: seconds till then).
fn when(left: i64) -> String {
    if left <= 0 {
        return t("срок истёк", "has run out").into();
    }
    let at = chrono::Local::now() + chrono::Duration::seconds(left);
    format!("{} {} ({})", t("истекает через", "runs out in"), span(left), at.format(t("%d.%m.%Y %H:%M", "%Y-%m-%d %H:%M")))
}

/// The change's window.
pub struct Change {
    conn: String,
    old: String,
    new: String,
    again: String,
    show: bool,
    term: Term,
    /// The server lets nobody in with the old one: connected once changed.
    expired: bool,
    error: Option<String>,
    job: Option<Job>,
    /// Just opened: the keys go to its first field.
    first: bool,
    /// Changed, with something to know of it.
    done: Option<String>,
}

type Job = Arc<Mutex<Option<Result<Done, String>>>>;

#[derive(Debug, Default, PartialEq)]
struct Done {
    /// Other connections of the same user, theirs changed too.
    others: Vec<String>,
    /// What went wrong after the change itself.
    warn: Option<String>,
}

/// A connection a change touches: its password in use, when it's open.
type Touched = (Spec, Option<Arc<Pass>>);

/// Changes it on the server, then everywhere it's kept.
fn change(own: &Touched, others: &[Touched], old: &str, new: &str, term: Term) -> Result<Done, String> {
    let spec = &own.0;
    let old = if !old.is_empty() {
        old.to_string()
    } else {
        match &own.1 {
            Some(p) => p.read(spec),
            None => crate::secrets::get(&spec.id).unwrap_or_default(),
        }
    };
    if let Err(f) = crate::db::renew(spec, &old, new, term) {
        // The link broke halfway: which of the two is it now?
        if !f.lost || crate::db::open(spec, new).is_err() {
            return Err(f.message);
        }
    }
    let mut done = Done::default();
    let mut warn = Vec::new();
    if let Some(p) = &own.1 {
        p.renewed(new, spec.save_password);
    }
    if spec.save_password && let Err(e) = crate::secrets::set(&spec.id, new) {
        warn.push(format!("{}: {e}", t("Новый пароль не удалось сохранить, запишите его", "The new password couldn't be saved, write it down")));
    }
    for (s, p) in others {
        if let Some(p) = p {
            p.swap(&old, new);
        }
        if s.save_password && crate::secrets::get(&s.id).as_deref() == Some(old.as_str()) && crate::secrets::set(&s.id, new).is_ok() {
            done.others.push(s.title());
        }
    }
    if let Err(f) = crate::db::open(spec, new) {
        warn.push(format!("{}: {}", t("Пароль изменён, но войти с новым не вышло", "The password is changed, but logging in with it failed"), f.message));
    }
    done.warn = (!warn.is_empty()).then(|| warn.join("\n"));
    Ok(done)
}

impl App {
    /// The window for a connection's password (`expired`: the login was
    /// refused for it).
    pub fn change_password(&mut self, conn: &str, expired: bool) {
        self.pw_change = Some(Change { conn: conn.into(), old: String::new(), new: String::new(), again: String::new(), show: false, term: Term::Keep, expired, error: None, job: None, first: true, done: None });
    }

    /// Seconds till a connection's password runs out, when it's known to.
    fn pw_left(&self, conn: &str) -> Option<i64> {
        self.live.get(conn)?.pw_until.map(|u| u - chrono::Utc::now().timestamp())
    }

    /// As `pw_left`, once it's time to tell (by the settings).
    pub fn pw_soon(&self, conn: &str) -> Option<String> {
        let days = self.settings.password_days as i64;
        self.pw_left(conn).filter(|&l| days > 0 && l <= days * 86400).map(when)
    }
}

/// A line over the sheet for a password about to run out (put off: till
/// tomorrow).
pub fn strip(app: &mut App, ui: &mut egui::Ui) {
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let Some((id, title, text)) = app
        .conns
        .list
        .iter()
        .filter(|s| app.session.pw_later.get(&s.id) != Some(&today))
        .find_map(|s| Some((s.id.clone(), s.title(), app.pw_soon(&s.id)?)))
    else {
        return;
    };
    let dark = ui.visuals().dark_mode;
    let (bg, line) = if dark { (Color32::from_rgb(64, 48, 18), Color32::from_rgb(150, 110, 40)) } else { (Color32::from_rgb(255, 240, 208), Color32::from_rgb(220, 170, 80)) };
    let (mut go, mut later) = (false, false);
    egui::Frame::new().fill(bg).stroke(egui::Stroke::new(1.0, line)).corner_radius(6.0).inner_margin(egui::Margin::symmetric(8, 3)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.allocate_ui_with_layout(egui::vec2(ui.available_width(), ui.spacing().interact_size.y), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            later = ui.button(t("Завтра", "Tomorrow")).on_hover_text(t("Напомнить завтра", "Remind me tomorrow")).clicked();
            go = ui.button(t("Сменить…", "Change…")).clicked();
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(format!("⚠ {title}: {} {text}", t("пароль", "the password"))).truncate());
            });
        });
    });
    ui.add_space(3.0);
    if go {
        app.change_password(&id, false);
    }
    if later {
        // (The same user's other connections: the same password.)
        if let Some(spec) = app.spec(&id).cloned() {
            let all: Vec<String> = app.conns.list.iter().filter(|s| same_user(s, &spec)).map(|s| s.id.clone()).collect();
            app.session.pw_later.extend(all.into_iter().map(|i| (i, today.clone())));
        }
        app.touch();
    }
}

/// What's wrong with a new password before the server's asked.
fn fault(c: &Change, kind: Kind) -> Option<&'static str> {
    if c.new.is_empty() {
        return Some("");
    }
    if kind == Kind::Oracle && c.new.contains('"') {
        return Some(t("Oracle не принимает в пароле двойные кавычки", "Oracle takes no double quotes in a password"));
    }
    if c.new == c.old {
        return Some(t("Новый пароль совпадает с текущим", "The new password is the current one"));
    }
    if c.new != c.again {
        return Some(if c.again.is_empty() { "" } else { t("Пароли не совпадают", "The passwords differ") });
    }
    None
}

pub fn window(app: &mut App, ctx: &egui::Context) {
    let Some(mut c) = app.pw_change.take() else { return };
    let Some(spec) = app.spec(&c.conn).cloned() else { return };
    // The server's answer.
    let answer = c.job.as_ref().and_then(|j| j.lock().unwrap().take());
    if let Some(r) = answer {
        c.job = None;
        match r {
            Err(e) => c.error = Some(e),
            Ok(d) => {
                if !app.live.contains_key(&c.conn) {
                    app.start_live(ctx, spec.clone(), if spec.save_password && d.warn.is_none() { String::new() } else { c.new.clone() });
                }
                let all: Vec<String> = app.conns.list.iter().filter(|s| same_user(s, &spec)).map(|s| s.id.clone()).collect();
                for id in all {
                    if let Some(l) = app.live.get(&id) {
                        l.meta.send(crate::db::Req::Password);
                    }
                    app.session.pw_later.remove(&id);
                }
                app.touch();
                let mut text = format!("{}: {}", spec.title(), t("пароль изменён", "the password is changed"));
                if !d.others.is_empty() {
                    text += &format!(". {}: {}", t("Обновлён и в подключениях того же пользователя", "Updated in the same user's connections too"), d.others.join(", "));
                }
                match d.warn {
                    Some(w) => c.done = Some(format!("{text}\n{w}")),
                    None => {
                        app.toast(text);
                        return;
                    }
                }
            }
        }
    }
    let left = app.pw_left(&c.conn);
    let info = app.live.get(&c.conn).map(|l| l.pw);
    let has_old = spec.save_password || app.live.get(&c.conn).is_some_and(|l| !l.pass.given().is_empty());
    let busy = c.job.is_some();
    let mut open = true;
    let red = Color32::from_rgb(230, 80, 80);
    egui::Modal::new(egui::Id::new("change-password")).show(ctx, |ui| {
        ui.set_width(440.0);
        ui.heading(format!("{} {}", t("Смена пароля:", "Change the password:"), spec.title()));
        ui.label(RichText::new(format!("{} · {} @ {}", spec.kind.name(), spec.user, spec.host)).weak());
        if let Some(d) = &c.done {
            ui.add_space(6.0);
            ui.label(d.as_str());
            ui.add_space(6.0);
            if ui.button(t("Закрыть", "Close")).clicked() || crate::nav::esc(ctx) {
                open = false;
            }
            return;
        }
        if c.expired {
            ui.colored_label(red, t("Срок пароля истёк: сервер пустит только с новым.", "The password has run out: the server only lets in with a new one."));
        } else if let Some(l) = left {
            ui.label(format!("{} {}", t("Текущий", "The current one"), when(l)));
        } else if info.is_some_and(|i| !i.known) {
            ui.label(RichText::new(t("Срок текущего сервер этому пользователю не показывает.", "The server doesn't show this user when the current one runs out.")).weak());
        }
        if spec.kind == Kind::Postgres && left.is_some() && !info.is_some_and(|i| i.term) {
            ui.label(RichText::new(t("В PostgreSQL срок продлевает только администратор: новый пароль его не сдвинет.", "In PostgreSQL only an administrator moves the term: a new password doesn't.")).color(Color32::from_rgb(215, 150, 50)));
        }
        ui.add_space(6.0);
        let mut enter = false;
        ui.add_enabled_ui(!busy, |ui| {
            egui::Grid::new("pw-grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                let mut field = |ui: &mut egui::Ui, label: &str, id: &str, s: &mut String, hint: &str| {
                    ui.label(label);
                    let r = ui.add(egui::TextEdit::singleline(s).id(egui::Id::new(id)).password(!c.show).hint_text(hint).desired_width(270.0));
                    enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                    ui.end_row();
                };
                field(ui, t("Текущий", "Current"), "pw-old", &mut c.old, if has_old { t("известен, можно не вводить", "known, may be left empty") } else { "" });
                field(ui, t("Новый", "New"), "pw-new", &mut c.new, "");
                field(ui, t("Ещё раз", "Once more"), "pw-again", &mut c.again, "");
                if info.is_some_and(|i| i.term) {
                    ui.label(t("Срок", "Term"));
                    let name = |x: Term| match x {
                        Term::Keep => t("оставить как есть", "as it is").to_string(),
                        Term::Days(n) => span(n as i64 * 86400),
                        Term::Never => t("без срока", "no end").into(),
                    };
                    egui::ComboBox::from_id_salt("pw-term").selected_text(name(c.term)).show_ui(ui, |ui| {
                        for x in [Term::Keep, Term::Days(90), Term::Days(180), Term::Days(365), Term::Never] {
                            ui.selectable_value(&mut c.term, x, name(x));
                        }
                    });
                    ui.end_row();
                }
                ui.label("");
                ui.horizontal(|ui| {
                    ui.checkbox(&mut c.show, t("Показать", "Show"));
                    if ui.button(t("Придумать", "Make one up")).on_hover_text(t("20 знаков: буквы, цифры и три спецсимвола (%, #, ! и другие)", "20 characters: letters, digits and three signs (%, #, ! and others)")).clicked() {
                        c.new = made_up();
                        c.again = c.new.clone();
                        c.show = true;
                    }
                    if c.show && !c.new.is_empty() && ui.button("🗐").on_hover_text(t("Копировать новый пароль", "Copy the new password")).clicked() {
                        ui.ctx().copy_text(c.new.clone());
                    }
                });
                ui.end_row();
            });
        });
        if std::mem::take(&mut c.first) {
            ui.memory_mut(|m| m.request_focus(egui::Id::new(if has_old { "pw-new" } else { "pw-old" })));
        }
        let fault = fault(&c, spec.kind).or_else(|| (!has_old && c.old.is_empty()).then_some(""));
        if let Some(f) = fault.filter(|f| !f.is_empty()) {
            ui.colored_label(red, f);
        }
        if let Some(e) = &c.error {
            ui.colored_label(red, crate::app::head(e, 600));
        }
        if spec.save_password {
            ui.label(RichText::new(t("Сохранённый пароль обновится сам.", "The saved password is updated by itself.")).small().weak());
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.add_enabled(!busy && fault.is_none(), egui::Button::new(RichText::new(t("Сменить", "Change")).strong())).clicked() || enter && !busy && fault.is_none() {
                let touch = |s: &Spec| (s.clone(), app.live.get(&s.id).map(|l| l.pass.clone()));
                let own = touch(&spec);
                let others: Vec<Touched> = app.conns.list.iter().filter(|s| s.id != spec.id && same_user(s, &spec)).map(touch).collect();
                let job = Job::default();
                let (j, old, new, term, ctx) = (job.clone(), c.old.clone(), c.new.clone(), c.term, ctx.clone());
                std::thread::spawn(move || {
                    let r = change(&own, &others, &old, &new, term);
                    *j.lock().unwrap() = Some(r);
                    ctx.request_repaint();
                });
                c.job = Some(job);
                c.error = None;
            }
            // (Not shut halfway: what the server says must be seen.)
            if ui.add_enabled(!busy, egui::Button::new(t("Отмена", "Cancel"))).clicked() || !busy && crate::nav::esc(ctx) {
                open = false;
            }
            if busy {
                ui.spinner();
                ui.label(t("меняю…", "changing…"));
            }
        });
    });
    if open {
        app.pw_change = Some(c);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn made_up_ones_pass_the_usual_rules() {
        for _ in 0..200 {
            let p = made_up();
            assert_eq!(p.len(), 20);
            assert!(p.starts_with(|c: char| c.is_ascii_alphabetic()), "{p}");
            assert!(p.contains(|c: char| c.is_ascii_uppercase()) && p.contains(|c: char| c.is_ascii_lowercase()) && p.contains(|c: char| c.is_ascii_digit()) && p.bytes().filter(|b| SIGNS.contains(b)).count() == 3, "{p}");
        }
        assert_ne!(made_up(), made_up());
    }

    #[test]
    fn the_same_user_in_other_connections() {
        let pg = Spec { kind: Kind::Postgres, host: "db".into(), port: 0, user: "ann".into(), database: "a".into(), ..Default::default() };
        assert!(same_user(&pg, &Spec { port: 5432, host: "DB".into(), database: "b".into(), ..pg.clone() }));
        assert!(!same_user(&pg, &Spec { user: "Ann".into(), ..pg.clone() }));
        assert!(!same_user(&pg, &Spec { host: "db2".into(), ..pg.clone() }));
        let ora = Spec { kind: Kind::Oracle, port: 1521, ..pg.clone() };
        assert!(same_user(&ora, &Spec { user: "ANN".into(), database: "A".into(), ..ora.clone() }));
        assert!(!same_user(&ora, &Spec { database: "b".into(), ..ora.clone() }));
        let lite = Spec { kind: Kind::Sqlite, ..pg };
        assert!(!same_user(&lite, &lite));
    }

    #[test]
    fn a_held_password_changes() {
        let sp = Spec { save_password: false, ..Default::default() };
        let p = Pass::new("old".into());
        p.swap("other", "x");
        assert_eq!(p.read(&sp), "old");
        p.swap("old", "new");
        assert_eq!(p.read(&sp), "new");
        p.renewed("newer", false);
        assert_eq!(p.read(&sp), "newer");
        // Not typed in: what's shown as known stays the store's.
        let p = Pass::new(String::new());
        p.renewed("new", true);
        assert_eq!((p.given().as_str(), p.read(&Spec { save_password: true, ..sp }).as_str()), ("", "new"));
    }
}
