//! The card beside the table or column the pointer rests on: its type,
//! keys, comment, how big it is. What's known from the hints shows at
//! once (without a connection too), the rest once the server's told.

use std::ops::Range;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, RichText};

use crate::db::{Constraint, Relation};
use crate::i18n::{is_ru, t};
use crate::sql::complete::Db;
use crate::sql::hover::Name;

/// The pointer rests this long first.
const WAIT: Duration = Duration::from_millis(450);
/// A table's columns shown.
const COLS: usize = 14;

/// The word under the pointer and what it is, worked out once.
#[derive(Default)]
pub struct Hover {
    /// (The text's layout key, the word, since when it's under the pointer.)
    word: Option<(u64, Range<usize>, Instant)>,
    /// (With how many tables were known then: they may come later.)
    name: Option<(usize, Option<Name>)>,
    /// Typed, the pointer left where it was: nothing till it moves.
    still: bool,
}

impl Hover {
    pub fn clear(&mut self) {
        self.word = None;
        self.name = None;
    }

    pub fn typed(&mut self) {
        self.clear();
        self.still = true;
    }

    pub fn moved(&mut self) {
        self.still = false;
    }

    /// What's to be shown of `word` now (None: nothing, or not yet).
    pub fn of(&mut self, ctx: &egui::Context, key: u64, word: Range<usize>, rels: usize, tell: impl FnOnce() -> Option<Name>) -> Option<&Name> {
        if self.still {
            return None;
        }
        if !self.word.as_ref().is_some_and(|(k, w, _)| *k == key && *w == word) {
            // (From one card to the next name: no waiting again.)
            let warm = matches!(self.name, Some((_, Some(_))));
            let now = Instant::now();
            self.word = Some((key, word, if warm { now.checked_sub(WAIT / 2).unwrap_or(now) } else { now }));
            self.name = None;
        }
        let since = self.word.as_ref()?.2.elapsed();
        if since < WAIT {
            ctx.request_repaint_after(WAIT - since);
            return None;
        }
        if self.name.as_ref().is_none_or(|(n, _)| *n != rels) {
            self.name = Some((rels, tell()));
        }
        self.name.as_ref()?.1.as_ref()
    }
}

fn wanted_id() -> egui::Id {
    egui::Id::new("want-about")
}

/// Tables whose cards want the server's word, for the app to ask.
pub fn take_wanted(ctx: &egui::Context) -> Vec<(String, String)> {
    ctx.data_mut(|d| d.remove_temp::<Vec<(String, String)>>(wanted_id())).unwrap_or_default()
}

/// A number with its thousands apart: 1 234 567.
pub fn grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push('\u{a0}');
        }
        out.push(c);
    }
    out
}

/// `n` with its word: "1 строка", "3 строки", "5 строк" / "1 row", "5 rows".
pub fn counted(n: u64, ru: [&str; 3], en: &str) -> String {
    let g = grouped(n);
    if !is_ru() {
        return format!("{g} {en}{}", if n == 1 { "" } else { "s" });
    }
    let w = match (n % 100, n % 10) {
        (11..=14, _) => ru[2],
        (_, 1) => ru[0],
        (_, 2..=4) => ru[1],
        _ => ru[2],
    };
    format!("{g} {w}")
}

pub fn rows_text(n: u64) -> String {
    counted(n, ["строка", "строки", "строк"], "row")
}

fn size(b: u64) -> String {
    let (mut v, mut u) = (b as f64, 0);
    while v >= 1024.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    let names = if is_ru() { ["Б", "КБ", "МБ", "ГБ", "ТБ"] } else { ["B", "KB", "MB", "GB", "TB"] };
    if u == 0 || v >= 100.0 { format!("{v:.0} {}", names[u]) } else { format!("{v:.1} {}", names[u]) }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

fn keys_of<'a>(rel: &'a Relation, keys: &'a [Constraint]) -> impl Iterator<Item = &'a Constraint> {
    keys.iter().filter(|k| same(&k.table, &rel.name) && same(&k.schema, &rel.schema))
}

/// Where a key leads: "customers.id" (its schema when it's another).
fn leads(k: &Constraint, col: Option<&str>) -> String {
    let s = if same(&k.ref_schema, &k.schema) || k.ref_schema.is_empty() { String::new() } else { format!("{}.", k.ref_schema) };
    let cols = match col.and_then(|c| k.cols.iter().position(|x| same(x, c))).and_then(|i| k.ref_cols.get(i)) {
        Some(c) => c.clone(),
        None => k.ref_cols.join(", "),
    };
    format!("{s}{}.{cols}", k.ref_table)
}

fn cut(s: &str, n: usize) -> String {
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > n { s.chars().take(n - 1).chain(['…']).collect() } else { s }
}

fn tag(ui: &mut egui::Ui, text: &str, c: Color32) {
    egui::Frame::NONE.fill(c.gamma_multiply(0.22)).corner_radius(4).inner_margin(egui::Margin::symmetric(4, 0)).show(ui, |ui| ui.label(RichText::new(text).small().strong().color(c)));
}

pub fn show(ui: &mut egui::Ui, name: &Name, db: Db) {
    let dark = ui.visuals().dark_mode;
    let gold = if dark { Color32::from_rgb(235, 190, 80) } else { Color32::from_rgb(150, 100, 0) };
    let blue = if dark { Color32::from_rgb(120, 170, 255) } else { Color32::from_rgb(40, 90, 200) };
    let weak = ui.visuals().weak_text_color();
    let (rel, made) = match name {
        Name::Table { rel, made } | Name::Column { rel, made, .. } => (rel, *made),
        Name::Var(v) => return var(ui, v, blue, weak),
    };
    let about = if made { None } else { db.about.get(&(rel.schema.to_lowercase(), rel.name.to_lowercase())) };
    if !made {
        // (Asked each time: the app keeps it a while.)
        ui.ctx().data_mut(|d| {
            let v = d.get_temp_mut_or_default::<Vec<(String, String)>>(wanted_id());
            if v.is_empty() {
                v.push((rel.schema.clone(), rel.name.clone()));
            }
        });
    }
    let full = if rel.schema.is_empty() { rel.name.clone() } else { format!("{}.{}", rel.schema, rel.name) };
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().interact_size.y = 0.0;
    ui.set_max_width(460.0);
    match name {
        Name::Column { col, ty, .. } => {
            let told = about.and_then(|a| a.cols.iter().find(|c| same(&c.name, col)));
            let ty = told.map_or(ty.as_str(), |c| c.ty.as_str());
            ui.horizontal(|ui| {
                ui.label(RichText::new(col).strong().monospace());
                ui.label(RichText::new(cut(ty, 60)).monospace().color(blue));
            });
            let keys: Vec<&Constraint> = if made { Vec::new() } else { keys_of(rel, db.keys).filter(|k| k.cols.iter().any(|c| same(c, col))).collect() };
            if told.is_some() || !keys.is_empty() {
                ui.horizontal_wrapped(|ui| {
                    if keys.iter().any(|k| !k.is_fk()) {
                        tag(ui, "PK", gold);
                    }
                    if let Some(c) = told {
                        ui.label(RichText::new(if c.nullable { "NULL" } else { "NOT NULL" }).small().color(weak));
                        if !c.default.is_empty() {
                            ui.label(RichText::new(format!("DEFAULT {}", cut(&c.default, 60))).small().color(weak));
                        }
                    }
                });
            }
            for k in keys.iter().filter(|k| k.is_fk()) {
                ui.horizontal(|ui| {
                    tag(ui, "FK", blue);
                    ui.label(RichText::new(format!("→ {}", leads(k, Some(col)))).monospace());
                });
            }
            if let Some(c) = told.filter(|c| !c.comment.is_empty()) {
                ui.label(cut(&c.comment, 400));
            }
            // (Only those hints have asked for already.)
            if let Some(v) = db.values.get(&crate::sql::complete::values_key(&rel.schema, &rel.name, col)).filter(|v| !v.is_empty() && !made) {
                let list: Vec<String> = v.iter().take(5).map(|(v, _)| cut(v, 24)).collect();
                ui.label(RichText::new(format!("{} {}", t("значения:", "values:"), list.join(" · "))).small().color(weak));
            }
            let from = if made { format!("{} {}", t("из запроса", "from the query"), rel.name) } else { full };
            ui.label(RichText::new(from).small().color(weak));
        }
        Name::Var(_) => {}
        Name::Table { .. } => {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&full).strong().monospace());
                let kind = match about {
                    _ if made => t("из этого запроса", "made in this query"),
                    Some(a) if a.view => t("представление", "view"),
                    Some(a) if !a.cols.is_empty() => t("таблица", "table"),
                    _ => "",
                };
                ui.label(RichText::new(kind).small().color(weak));
            });
            if let Some(a) = about {
                let mut facts = Vec::new();
                if let Some(n) = a.rows {
                    facts.push(format!("{}{}", if a.exact { "" } else { "≈ " }, rows_text(n)));
                }
                if let Some(b) = a.bytes.filter(|_| !a.view) {
                    facts.push(size(b));
                }
                if a.parts > 0 {
                    facts.push(counted(a.parts as u64, ["партиция", "партиции", "партиций"], "partition"));
                }
                if !facts.is_empty() {
                    ui.horizontal(|ui| {
                        ui.label(facts.join(" · "));
                        if !a.when.is_empty() {
                            ui.label(RichText::new(format!("{} {}", t("статистика от", "statistics of"), a.when)).small().color(weak));
                        }
                    });
                }
                if !a.comment.is_empty() {
                    ui.label(cut(&a.comment, 400));
                }
            }
            let keys: Vec<&Constraint> = if made { Vec::new() } else { keys_of(rel, db.keys).collect() };
            ui.add_space(3.0);
            let room = ui.spacing().item_spacing.x * 2.0;
            egui::Grid::new("card-cols").num_columns(3).spacing([room.max(14.0), 2.0]).show(ui, |ui| {
                for (c, ty) in rel.cols.iter().take(COLS) {
                    let c = crate::sql::unquote_any(c);
                    ui.label(RichText::new(c).monospace());
                    ui.label(RichText::new(cut(ty, 32)).monospace().color(weak));
                    ui.horizontal(|ui| {
                        let mine = || keys.iter().filter(|k| k.cols.iter().any(|x| same(x, c)));
                        if mine().any(|k| !k.is_fk()) {
                            tag(ui, "PK", gold);
                        }
                        if let Some(k) = mine().find(|k| k.is_fk()) {
                            tag(ui, "FK", blue);
                            ui.label(RichText::new(format!("→ {}", leads(k, Some(c)))).small().color(weak));
                        }
                    });
                    ui.end_row();
                }
            });
            if rel.cols.len() > COLS {
                let n = (rel.cols.len() - COLS) as u64;
                ui.label(RichText::new(format!("{} {}", t("и ещё", "and"), if is_ru() { counted(n, ["колонка", "колонки", "колонок"], "") } else { format!("{n} more") })).small().color(weak));
            }
        }
    }
}

/// A procedure's own name: what it's declared as, where.
fn var(ui: &mut egui::Ui, v: &crate::sql::vars::Var, blue: Color32, weak: Color32) {
    use crate::sql::vars::Sort;
    ui.spacing_mut().item_spacing.y = 4.0;
    ui.spacing_mut().interact_size.y = 0.0;
    ui.set_max_width(460.0);
    ui.horizontal(|ui| {
        ui.label(RichText::new(&v.name).strong().monospace());
        if matches!(v.sort, Sort::Variable | Sort::Constant | Sort::Param(_) | Sort::Routine) && !v.ty.is_empty() {
            ui.label(RichText::new(cut(&v.ty, 60)).monospace().color(blue));
        }
        ui.label(RichText::new(v.what()).small().color(weak));
    });
    if let Some(real) = &v.real {
        ui.label(RichText::new(format!("= {}", cut(real, 60))).monospace().color(blue));
    }
    let shown = match v.sort {
        Sort::Cursor => Some(t("запрос:", "query:")),
        Sort::Record => Some(t("по:", "over:")),
        Sort::Counter => Some(t("от и до:", "range:")),
        Sort::Type => Some(t("это", "is")),
        _ => None,
    };
    if let Some(w) = shown.filter(|_| !v.ty.is_empty()) {
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(w).small().color(weak));
            ui.label(RichText::new(cut(&v.ty, 200)).monospace());
        });
    }
    if v.not_null || v.default.is_some() {
        ui.horizontal_wrapped(|ui| {
            if v.not_null {
                ui.label(RichText::new("NOT NULL").small().color(weak));
            }
            if let Some(d) = &v.default {
                ui.label(RichText::new(format!(":= {}", cut(d, 60))).small().color(weak));
            }
        });
    }
    if let Some(row) = &v.row {
        ui.add_space(3.0);
        let room = ui.spacing().item_spacing.x * 2.0;
        egui::Grid::new("card-var-cols").num_columns(2).spacing([room.max(14.0), 2.0]).show(ui, |ui| {
            for (c, ty) in row.cols.iter().take(COLS) {
                ui.label(RichText::new(crate::sql::unquote_any(c)).monospace());
                ui.label(RichText::new(cut(ty, 32)).monospace().color(weak));
                ui.end_row();
            }
        });
        if row.cols.len() > COLS {
            let n = (row.cols.len() - COLS) as u64;
            ui.label(RichText::new(format!("{} {}", t("и ещё", "and"), if is_ru() { counted(n, ["поле", "поля", "полей"], "") } else { format!("{n} more") })).small().color(weak));
        }
    }
    if let Some(n) = &v.note {
        ui.label(cut(n, 400));
    }
    let mut at = format!("{} {}", t("объявлено в строке", "declared on line"), v.line);
    if let Some(o) = &v.owner {
        at = format!("{at} · {} {o}", t("в", "in"));
    }
    ui.label(RichText::new(at).small().color(weak));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(1234567), "1\u{a0}234\u{a0}567");
        assert_eq!(grouped(999), "999");
    }
}
