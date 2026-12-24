//! Snippets in the settings: the program's and one's own, changed, hidden,
//! given to others in a file and taken from theirs; the window a snippet's
//! written in.

use egui::RichText;

use crate::app::App;
use crate::config::Settings;
use crate::i18n::t;
use crate::snippets::{BUILTINS, Snippet};
use crate::sql::Dialect;

/// The databases a snippet may be for (none: all).
const KINDS: [Dialect; 5] = [Dialect::Postgres, Dialect::MySql, Dialect::ClickHouse, Dialect::Oracle, Dialect::Sqlite];

/// A snippet being written.
pub struct SnipEdit {
    /// One's own it changes (None: a new one).
    pub own: Option<usize>,
    /// The program's it's in place of.
    pub base: Option<String>,
    pub key: String,
    pub about: String,
    pub body: String,
    pub dialects: Vec<Dialect>,
}

impl SnipEdit {
    /// A new one of this text, for this database's code.
    pub fn new(body: String, d: Dialect) -> Self {
        SnipEdit { own: None, base: None, key: String::new(), about: String::new(), body, dialects: if d == Dialect::Generic { Vec::new() } else { vec![d] } }
    }
}

fn bases(ds: &[Dialect]) -> String {
    if ds.is_empty() { t("все базы", "any database").to_string() } else { ds.iter().map(|d| d.name()).collect::<Vec<_>>().join(", ") }
}

/// What's wrong with it (None: it may be kept).
fn wrong(s: &Settings, e: &SnipEdit) -> Option<&'static str> {
    let key = e.key.trim();
    if key.is_empty() {
        return Some(t("Нужно сокращение — слово, по которому сниппет найдётся в подсказках", "It needs a word: the one it's found by in the hints"));
    }
    if key.chars().any(|c| !(c.is_alphanumeric() || c == '_' || c == '-')) {
        return Some(t("В сокращении — только буквы, цифры, «_» и «-»", "Only letters, digits, \"_\" and \"-\" in the word"));
    }
    if e.body.trim().is_empty() {
        return Some(t("Нужен текст сниппета", "It needs a text"));
    }
    let meet = |a: &[Dialect], b: &[Dialect]| a.is_empty() || b.is_empty() || a.iter().any(|x| b.contains(x));
    let twice = s.snippets.own.iter().enumerate().any(|(k, o)| Some(k) != e.own && o.key == key && meet(&o.dialects, &e.dialects));
    twice.then_some(t("Такое сокращение уже есть у вашего сниппета для этих баз", "One of your snippets has this word for these databases already"))
}

/// The settings' page.
pub fn page(ui: &mut egui::Ui, s: &mut Settings, dir: &std::path::Path) -> Option<SnipEdit> {
    let mut open: Option<SnipEdit> = None;
    ui.label(RichText::new(t(
        "Сниппет — слово, которое разворачивается в код: наберите его в редакторе и выберите в подсказках, или нажмите Ctrl+J — список всех. После вставки Tab переводит по полям, Shift+Tab — назад; одинаковые поля меняются вместе.",
        "A snippet is a word that unfolds into code: type it in the editor and take it from the hints, or press Ctrl+J for the list of all. Once it's in, Tab goes through its fields, Shift+Tab back; fields of the same number change together.",
    ))
    .weak());
    ui.add_space(6.0);
    let qid = egui::Id::new("snip-settings-q");
    let mut q: String = ui.ctx().data(|d| d.get_temp(qid)).unwrap_or_default();
    ui.horizontal(|ui| {
        if ui.add(crate::ui::tinted(format!("➕ {}", t("Новый сниппет", "New snippet")), crate::ui::GREEN)).clicked() {
            open = Some(SnipEdit::new(String::new(), Dialect::Generic));
        }
        ui.add(egui::TextEdit::singleline(&mut q).hint_text(t("найти", "find")).desired_width(200.0));
    });
    ui.ctx().data_mut(|d| d.insert_temp(qid, q.clone()));
    // In a file: one's own to give to others; theirs taken in.
    let pid = egui::Id::new("snip-settings-path");
    let sid = egui::Id::new("snip-settings-said");
    let mut path: String = ui.ctx().data(|d| d.get_temp(pid)).unwrap_or_else(|| dir.join("zapros-snippets.json").to_string_lossy().into_owned());
    let mut said: Option<(bool, String)> = ui.ctx().data(|d| d.get_temp(sid));
    ui.horizontal(|ui| {
        ui.label(t("Файл", "File"));
        ui.add(egui::TextEdit::singleline(&mut path).desired_width(360.0));
        if ui.add_enabled(!s.snippets.own.is_empty(), egui::Button::new(t("Выгрузить свои", "Save mine"))).on_hover_text(t("Ваши и изменённые сниппеты — в этот файл", "Your own and changed snippets to this file")).clicked() {
            said = Some(match std::fs::write(&path, crate::snippets::to_json(&s.snippets.own)) {
                Ok(()) => (true, format!("{}: {}", t("Выгружено", "Saved"), s.snippets.own.len())),
                Err(e) => (false, e.to_string()),
            });
        }
        if ui.button(t("Загрузить", "Load")).on_hover_text(t("Сниппеты из файла — к вашим; с тем же словом для тех же баз заменяются", "Snippets from the file join yours; one of the same word for the same databases is replaced")).clicked() {
            said = Some(match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|x| crate::snippets::from_json(&x)) {
                Ok(list) => {
                    let (added, replaced) = crate::snippets::take_in(&mut s.snippets, list);
                    (true, format!("{}: {added}, {}: {replaced}", t("Добавлено", "Added"), t("заменено", "replaced")))
                }
                Err(e) => (false, e),
            });
        }
    });
    if let Some((ok, msg)) = &said {
        ui.label(if *ok { RichText::new(msg).color(crate::ui::GREEN) } else { RichText::new(msg).color(egui::Color32::from_rgb(230, 80, 80)) });
    }
    ui.ctx().data_mut(|d| {
        d.insert_temp(pid, path);
        d.insert_temp(sid, said);
    });
    let q = q.trim().to_lowercase();
    let fits = |key: &str, about: &str| q.is_empty() || key.to_lowercase().contains(&q) || about.to_lowercase().contains(&q);
    ui.add_space(4.0);
    // (Each row: the word, what it is, its databases, whose; what can be done.)
    let mut drop: Option<usize> = None;
    let mut hide: Option<(String, bool)> = None;
    let p = &s.snippets;
    egui::Grid::new("snip-list").num_columns(5).striped(true).spacing([14.0, 4.0]).show(ui, |ui| {
        for h in [t("Слово", "Word"), t("Что это", "What it is"), t("Базы", "Databases"), "", ""] {
            ui.label(RichText::new(h).strong());
        }
        ui.end_row();
        for (k, o) in p.own.iter().enumerate().filter(|(_, o)| fits(&o.key, &o.about)) {
            ui.label(RichText::new(&o.key).monospace().strong()).on_hover_text(RichText::new(&o.body).monospace());
            ui.label(&o.about);
            ui.label(bases(&o.dialects));
            ui.label(RichText::new(if o.base.is_some() { t("изменён", "changed") } else { t("свой", "own") }).weak());
            ui.horizontal(|ui| {
                if ui.small_button(t("Изменить", "Edit")).clicked() {
                    open = Some(SnipEdit { own: Some(k), base: o.base.clone(), key: o.key.clone(), about: o.about.clone(), body: o.body.clone(), dialects: o.dialects.clone() });
                }
                let gone = if o.base.is_some() { t("Вернуть исходный", "Back to the program's") } else { t("Удалить", "Delete") };
                if ui.small_button(gone).clicked() {
                    drop = Some(k);
                }
            });
            ui.end_row();
        }
        for b in BUILTINS.iter().filter(|b| fits(b.key, b.about()) && !p.own.iter().any(|o| o.base.as_deref() == Some(b.id))) {
            let hidden = p.hidden.iter().any(|h| h == b.id);
            let dim = |r: RichText| if hidden { r.weak() } else { r };
            ui.label(dim(RichText::new(b.key).monospace())).on_hover_text(RichText::new(b.body).monospace());
            ui.label(dim(RichText::new(b.about())));
            ui.label(dim(RichText::new(bases(b.dialects))));
            ui.label(RichText::new(if hidden { t("встроенный, скрыт", "the program's, hidden") } else { t("встроенный", "the program's") }).weak());
            ui.horizontal(|ui| {
                if ui.small_button(t("Изменить", "Edit")).clicked() {
                    open = Some(SnipEdit { own: None, base: Some(b.id.into()), key: b.key.into(), about: b.about().into(), body: b.body.into(), dialects: b.dialects.to_vec() });
                }
                if ui.small_button(if hidden { t("Показывать", "Show") } else { t("Скрыть", "Hide") }).clicked() {
                    hide = Some((b.id.to_string(), !hidden));
                }
            });
            ui.end_row();
        }
    });
    if let Some(k) = drop {
        s.snippets.own.remove(k);
    }
    match hide {
        Some((id, true)) => s.snippets.hidden.push(id),
        Some((id, false)) => s.snippets.hidden.retain(|h| *h != id),
        None => {}
    }
    ui.add_space(6.0);
    ui.label(RichText::new(syntax()).weak().small());
    open
}

fn syntax() -> &'static str {
    t(
        "Поля: $1, ${1:имя} — по порядку номеров; одинаковый номер в нескольких местах набирается сразу во всех. $0 — где останется курсор. Подставляются сами: $SELECTION — выделенный текст (сниппет его обернёт), $DATE, $TIME, $USER — пользователь подключения. Знак $ перед чем-то другим остаётся как есть (DO $$ … $$); \\$ — знак всегда.",
        "Fields: $1, ${1:name}, by their numbers; the same number in several places is typed in all at once. $0: where the caret stays. Put in by themselves: $SELECTION (the picked text, which the snippet wraps), $DATE, $TIME, $USER (the connection's user). A $ before anything else stays as it is (DO $$ … $$); \\$ is a $ always.",
    )
}

/// The window a snippet's written in.
pub fn edit_window(app: &mut App, ctx: &egui::Context) {
    let Some(mut e) = app.snip_edit.take() else { return };
    let mut open = true;
    let mut save = false;
    let mut cancel = false;
    let bad = wrong(&app.settings, &e);
    let d = e.dialects.first().copied().unwrap_or(Dialect::Generic);
    let settings = app.settings.clone();
    let title = if e.own.is_some() || e.base.is_some() { t("Сниппет", "Snippet") } else { t("Новый сниппет", "New snippet") };
    egui::Window::new(title).id(egui::Id::new("snip-edit")).open(&mut open).collapsible(false).resizable(true).default_width(640.0).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        egui::Grid::new("snip-edit-grid").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label(t("Слово", "Word"));
            ui.add(egui::TextEdit::singleline(&mut e.key).hint_text("sel").desired_width(160.0).font(egui::TextStyle::Monospace));
            ui.end_row();
            ui.label(t("Что это", "What it is"));
            ui.add(egui::TextEdit::singleline(&mut e.about).hint_text(t("видно рядом в подсказках", "shown beside it in the hints")).desired_width(f32::INFINITY));
            ui.end_row();
            ui.label(t("Базы", "Databases"));
            ui.horizontal_wrapped(|ui| {
                let mut all = e.dialects.is_empty();
                if ui.checkbox(&mut all, t("все", "all")).changed() && all {
                    e.dialects.clear();
                }
                for k in KINDS {
                    let mut on = e.dialects.contains(&k);
                    if ui.checkbox(&mut on, k.name()).changed() {
                        if on {
                            e.dialects.push(k);
                        } else {
                            e.dialects.retain(|x| *x != k);
                        }
                    }
                }
            });
            ui.end_row();
        });
        ui.add_space(4.0);
        let dark = ui.visuals().dark_mode;
        let mono_bold = ui.ctx().fonts(|f| f.families().iter().any(|fam| *fam == egui::FontFamily::Name("mono-bold".into())));
        let mut layouter = |ui: &egui::Ui, s: &dyn egui::TextBuffer, _w: f32| {
            let cx = crate::editor::Ctx { dialect: d, settings: &settings, dark, issues: &[], server_err: None, rels: &[], lent: &[], routines: &[], db: crate::sql::complete::NO_DB, rows: 1, other: None, read_only: false, outer_wheel: false, under: None };
            let job = crate::editor::layout(s.as_str(), &cx, None, settings.font_size * 0.92, mono_bold);
            ui.fonts_mut(|f| f.layout_job(job))
        };
        egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
            ui.add(egui::TextEdit::multiline(&mut e.body).id_salt("snip-edit-body").code_editor().desired_rows(10).desired_width(f32::INFINITY).layouter(&mut layouter));
        });
        ui.label(RichText::new(syntax()).weak().small());
        ui.add_space(4.0);
        if let Some(b) = bad {
            ui.label(RichText::new(b).color(egui::Color32::from_rgb(230, 150, 60)));
        }
        ui.horizontal(|ui| {
            if ui.add_enabled(bad.is_none(), crate::ui::tinted(format!("✔ {}", t("Сохранить", "Save")), crate::ui::GREEN)).clicked() {
                save = true;
            }
            if ui.button(t("Отмена", "Cancel")).clicked() {
                cancel = true;
            }
        });
    });
    if save {
        let s = Snippet { key: e.key.trim().to_string(), about: e.about.trim().to_string(), body: e.body.clone(), dialects: e.dialects.clone(), base: e.base.clone() };
        let p = &mut app.settings.snippets;
        match e.own {
            Some(k) if k < p.own.len() => p.own[k] = s,
            _ => p.own.push(s),
        }
        app.save_settings();
        app.toast(t("Сниппет сохранён", "Snippet saved"));
        return;
    }
    if open && !cancel && !crate::nav::esc(ctx) {
        app.snip_edit = Some(e);
    }
}
