//! Results under the editor: a tab per statement that gave rows, and the
//! messages (what ran, how long, errors, NOTICEs / DBMS_OUTPUT). Tables
//! only lay out the rows on screen, sort by a header click, filter by text,
//! copy a cell / row / all, save as CSV.

use egui::{Align, Color32, Layout, RichText};
use egui::emath::GuiRounding as _;
use egui_extras::{Column, TableBuilder};

use crate::app::{App, LogKind, Pane, ResultView};
use crate::edit::{New, Place};
use crate::i18n::t;

pub fn tsv_cell(v: &Option<String>) -> String {
    v.as_deref().unwrap_or("").replace(['\t', '\n'], " ")
}

pub fn as_tsv(v: &ResultView) -> String {
    let mut s = v.cols.iter().map(|&c| v.table.cols[c].name.clone()).collect::<Vec<_>>().join("\t");
    for &r in &v.order {
        s.push('\n');
        s += &v.cols.iter().map(|&c| tsv_cell(&v.table.rows[r][c])).collect::<Vec<_>>().join("\t");
    }
    s
}

/// Two values of a column, NULLs last.
fn cmp_vals(x: Option<&str>, y: Option<&str>, numeric: bool) -> std::cmp::Ordering {
    use std::cmp::Ordering::*;
    match (x, y) {
        (None, None) => Equal,
        (None, _) => Greater,
        (_, None) => Less,
        (Some(x), Some(y)) if numeric => x.parse::<f64>().unwrap_or(f64::NAN).partial_cmp(&y.parse::<f64>().unwrap_or(f64::NAN)).unwrap_or(x.cmp(y)),
        (Some(x), Some(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
    }
}

/// A column's values ticked in its header's filter: only those shown, or
/// those hidden.
#[derive(Clone, Debug, PartialEq)]
pub struct ColFilter {
    pub only: bool,
    pub vals: std::collections::BTreeSet<String>,
    /// NULL ticked.
    pub null: bool,
}

impl Default for ColFilter {
    fn default() -> Self {
        ColFilter { only: true, vals: Default::default(), null: false }
    }
}

impl ColFilter {
    pub fn active(&self) -> bool {
        !self.vals.is_empty() || self.null
    }

    pub fn ticked(&self, v: Option<&str>) -> bool {
        match v {
            Some(s) => self.vals.contains(s),
            None => self.null,
        }
    }

    /// The row's value let through.
    pub fn lets(&self, v: Option<&str>) -> bool {
        !self.active() || self.ticked(v) == self.only
    }
}

/// A column's values, each with how many rows hold it, in the column's
/// order (NULL first).
pub fn distinct(rows: &[Vec<Option<String>>], c: usize, numeric: bool) -> Vec<(Option<String>, usize)> {
    let mut m: std::collections::HashMap<Option<&str>, usize> = std::collections::HashMap::new();
    for r in rows {
        *m.entry(r.get(c).and_then(|x| x.as_deref())).or_default() += 1;
    }
    let mut out: Vec<(Option<String>, usize)> = m.into_iter().map(|(k, n)| (k.map(str::to_string), n)).collect();
    out.sort_by(|a, b| match (&a.0, &b.0) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, _) => std::cmp::Ordering::Less,
        (_, None) => std::cmp::Ordering::Greater,
        (x, y) => cmp_vals(x.as_deref(), y.as_deref(), numeric),
    });
    out
}

/// Rows shown: filtered by text and the columns' values, sorted by the
/// columns asked, in turn.
pub fn reorder(v: &mut ResultView) {
    let f = v.filter.to_lowercase();
    let rows = &v.table.rows;
    let cf: Vec<(usize, &ColFilter)> = v.col_filter.iter().filter(|(_, x)| x.active()).map(|(c, x)| (*c, x)).collect();
    let mut order: Vec<usize> = (0..rows.len())
        .filter(|&r| cf.iter().all(|(c, x)| x.lets(rows[r].get(*c).and_then(|v| v.as_deref()))))
        .filter(|&r| f.is_empty() || rows[r].iter().any(|c| c.as_deref().is_some_and(|s| s.to_lowercase().contains(&f))))
        .collect();
    if !v.sort.is_empty() {
        let keys: Vec<(usize, bool, bool)> = v.sort.iter().map(|&(c, asc)| (c, asc, v.table.cols.get(c).is_some_and(|c| c.numeric))).collect();
        order.sort_by(|&a, &b| {
            for &(c, asc, numeric) in &keys {
                let (x, y) = (rows[a].get(c).and_then(|v| v.as_deref()), rows[b].get(c).and_then(|v| v.as_deref()));
                // NULLs last, either way.
                let o = match (x, y) {
                    (Some(_), Some(_)) if !asc => cmp_vals(x, y, numeric).reverse(),
                    _ => cmp_vals(x, y, numeric),
                };
                if o.is_ne() {
                    return o;
                }
            }
            a.cmp(&b)
        });
    }
    v.order = order;
    v.totals_stale = true;
}

/// A column's total, worked out when asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agg {
    Count,
    Sum,
    Min,
    Max,
    Avg,
}

impl Agg {
    pub const ALL: [Agg; 5] = [Agg::Sum, Agg::Min, Agg::Max, Agg::Avg, Agg::Count];

    pub fn name(self) -> &'static str {
        match self {
            Agg::Count => t("Количество", "Count"),
            Agg::Sum => t("Сумма", "Sum"),
            Agg::Min => t("Минимум", "Min"),
            Agg::Max => t("Максимум", "Max"),
            Agg::Avg => t("Среднее", "Average"),
        }
    }

    /// Short, for the totals row.
    pub fn mark(self) -> &'static str {
        match self {
            Agg::Count => "n",
            Agg::Sum => "Σ",
            Agg::Min => "min",
            Agg::Max => "max",
            Agg::Avg => "avg",
        }
    }
}

/// One total of a column over the rows shown (numbers as numbers; text
/// gets min / max / count; NULLs don't count).
pub fn total(v: &ResultView, c: usize, agg: Agg) -> String {
    let vals: Vec<&str> = v.order.iter().filter_map(|&r| v.table.rows.get(r).and_then(|row| row.get(c)).and_then(|x| x.as_deref())).collect();
    let nums: Vec<f64> = vals.iter().filter_map(|s| s.trim().parse::<f64>().ok()).collect();
    let numeric = !nums.is_empty() && nums.len() == vals.len();
    let fmt = |x: f64| crate::db::fmt_float((x * 1e9).round() / 1e9);
    match agg {
        Agg::Count => vals.len().to_string(),
        _ if vals.is_empty() => "NULL".into(),
        Agg::Sum if numeric => fmt(nums.iter().sum()),
        Agg::Avg if numeric => fmt(nums.iter().sum::<f64>() / nums.len() as f64),
        Agg::Min if numeric => fmt(nums.iter().cloned().fold(f64::INFINITY, f64::min)),
        Agg::Max if numeric => fmt(nums.iter().cloned().fold(f64::NEG_INFINITY, f64::max)),
        Agg::Min => vals.iter().min().unwrap().to_string(),
        Agg::Max => vals.iter().max().unwrap().to_string(),
        Agg::Sum | Agg::Avg => t("не числа", "not numbers").into(),
    }
}

/// A total asked for a column.
pub fn set_total(v: &mut ResultView, c: usize, a: Agg) {
    let val = total(v, c, a);
    v.totals.insert(c, (a, val));
}

/// Where results are saved by default.
fn save_dir(app: &App) -> std::path::PathBuf {
    app.session.project.clone().or_else(dirs::download_dir).or_else(dirs::home_dir).unwrap_or_default()
}

/// An error's code as a small button that copies it.
fn code_chip(ui: &mut egui::Ui, code: &str, id: egui::Id) {
    let now = ui.input(|i| i.time);
    let copied: Option<f64> = ui.data(|d| d.get_temp(id));
    let fresh = copied.is_some_and(|c| now - c < 1.5);
    let tint = ui.visuals().weak_text_color();
    let text = RichText::new(code).monospace().small();
    let b = if fresh {
        egui::Button::new(RichText::new(format!("✓ {}", t("скопировано", "copied"))).small().color(Color32::from_rgb(80, 180, 90)))
    } else if let Some(img) = crate::icons::image(crate::icons::Ic::Copy, 12.0, tint) {
        egui::Button::image_and_text(img, text)
    } else {
        egui::Button::new(RichText::new(format!("{code}  🗐")).monospace().small())
    };
    let r = ui.add(b.fill(ui.visuals().faint_bg_color).corner_radius(4.0)).on_hover_text(t("Код ошибки — щелчок копирует", "The error's code: click to copy"));
    if r.clicked() {
        ui.ctx().copy_text(code.to_string());
        ui.data_mut(|d| d.insert_temp(id, now));
    }
    if fresh {
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
    }
}

fn log_lines(ui: &mut egui::Ui, lines: &[crate::app::LogLine], goto: &mut Option<usize>, mono: bool) {
    for (n, l) in lines.iter().enumerate() {
        if let Some(err) = &l.err {
            error_line(ui, l, err, n, goto);
            continue;
        }
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(&l.when).small().weak().monospace());
            let (icon, color) = match l.kind {
                LogKind::Run => ("▶", ui.visuals().weak_text_color()),
                LogKind::Ok => ("✔", Color32::from_rgb(80, 180, 90)),
                LogKind::Note => ("ℹ", ui.visuals().text_color()),
                LogKind::Error => ("⛔", Color32::from_rgb(230, 80, 80)),
            };
            let text = if mono { RichText::new(&l.text).monospace() } else { RichText::new(format!("{icon} {}", l.text)).color(color) };
            let text = if l.kind == LogKind::Run { text.monospace() } else { text };
            let r = ui.add(egui::Label::new(text).sense(if l.at.is_some() { egui::Sense::click() } else { egui::Sense::hover() }));
            if let Some(at) = l.at {
                if r.on_hover_text(t("Щелчок — к месту в скрипте", "Click: go there in the script")).clicked() {
                    *goto = Some(at);
                }
            }
        });
    }
}

/// A database's error: in plain words (a click goes to its place), its
/// code to copy, a guess at what was meant, and the server's whole text
/// unfolded on demand.
fn error_line(ui: &mut egui::Ui, l: &crate::app::LogLine, err: &crate::app::ErrInfo, n: usize, goto: &mut Option<usize>) {
    let red = Color32::from_rgb(230, 80, 80);
    let id = ui.id().with(("err", n, &l.when));
    let mut open: bool = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(&l.when).small().weak().monospace());
        let r = ui.add(egui::Label::new(RichText::new(format!("⛔ {}", l.text)).color(red).strong()).sense(if l.at.is_some() { egui::Sense::click() } else { egui::Sense::hover() }));
        r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, format!("error: {}", l.text)));
        if let Some(at) = l.at {
            if r.on_hover_text(t("Щелчок — к месту ошибки в коде", "Click: go to the error in the code")).clicked() {
                *goto = Some(at);
            }
        }
        if let Some(code) = &err.code {
            code_chip(ui, code, id.with("copied"));
        }
        if ui.add(egui::Button::new(RichText::new(format!("💬 {}", t("Разобрать с ИИ", "Ask the AI"))).small().underline().color(crate::ui::BLUE)).frame(false)).on_hover_text(t("Отдать ошибку модели: она прочтёт вкладку и предложит исправление", "Give the error to the model: it reads the tab and suggests a fix")).clicked() {
            crate::ai_ui::ask_later(ui.ctx(), crate::ai_ui::Ask::Error(format!("{}\n{}", l.text, err.raw)));
        }
        let more = if open { t("Скрыть лог", "Hide the log") } else { t("Весь лог…", "Full log…") };
        if ui.add(egui::Button::new(RichText::new(more).small().underline().color(crate::ui::BLUE)).frame(false)).on_hover_text(t("Полный текст ошибки от сервера", "The server's whole error text")).clicked() {
            open = !open;
        }
    });
    if let Some(h) = &err.hint {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(ui.spacing().indent * 2.5);
            ui.label(RichText::new(format!("↳ {h}")).color(ui.visuals().text_color()));
        });
    }
    if open {
        egui::Frame::new().fill(ui.visuals().extreme_bg_color).corner_radius(6.0).inner_margin(8.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(t("Ответ сервера", "The server's answer")).small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(crate::ui::tinted(format!("🗐 {}", t("Копировать всё", "Copy all")), crate::ui::BLUE)).clicked() {
                        ui.ctx().copy_text(err.raw.clone());
                    }
                });
            });
            ui.add(egui::Label::new(RichText::new(&err.raw).monospace().small()).selectable(true).wrap_mode(egui::TextWrapMode::Wrap));
        });
    }
    ui.data_mut(|d| d.insert_temp(id, open));
}

pub fn panel(app: &mut App, ui: &mut egui::Ui) {
    let tab_id = app.tab().id.clone();
    panel_for(app, ui, &tab_id);
}

/// The results of a tab, or of a notebook's cell (`key`).
pub fn panel_for(app: &mut App, ui: &mut egui::Ui, key: &str) {
    let tab_id = key.to_string();
    // The keys are the results' (and these are where they go).
    let ctx = ui.ctx().clone();
    let kbd = app.area == crate::nav::Area::Results && !crate::nav::window_open(app) && crate::nav::results_key(app) == tab_id && ctx.memory(|m| m.focused().is_none()) && !egui::Popup::is_any_open(&ctx);
    let menu_now = kbd && ctx.data_mut(|d| d.remove_temp::<bool>(egui::Id::new("results-menu"))).is_some();
    let mut rt = app.rt.remove(&tab_id).unwrap_or_default();
    // Alt+← / Alt+→: the result sets, the messages, the output in turn.
    if kbd {
        let panes: Vec<Pane> = (0..rt.results.len()).map(Pane::Result).chain([Pane::Messages, Pane::Output]).collect();
        let at = panes.iter().position(|p| *p == rt.shown).unwrap_or(0);
        let n = panes.len();
        ctx.input_mut(|i| {
            if i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowRight) {
                rt.shown = panes[(at + 1) % n];
            } else if i.consume_key(egui::Modifiers::ALT, egui::Key::ArrowLeft) {
                rt.shown = panes[(at + n - 1) % n];
            }
        });
    }
    if let Pane::Result(i) = rt.shown {
        if i >= rt.results.len() {
            rt.shown = Pane::Messages;
        }
    }
    // What the buttons ask (done once `rt` is back in the app).
    let mut more: Option<(usize, bool)> = None;
    let mut stop: Option<usize> = None;
    let mut export: Option<usize> = None;
    let mut act: Option<(usize, crate::edit_ui::Act)> = None;
    let mut say: Option<String> = None;
    ui.horizontal(|ui| {
        egui::ScrollArea::horizontal().id_salt("res-tabs").max_width((ui.available_width() - 120.0).max(80.0)).show(ui, |ui| {
            ui.horizontal(|ui| {
                for (i, r) in rt.results.iter().enumerate() {
                    let label = format!("▦ {} ({}{})", r.title, r.table.rows.len(), if r.table.more { "+" } else { "" });
                    if ui.selectable_label(rt.shown == Pane::Result(i), label).on_hover_text(crate::app::head(&r.sql, 400)).clicked() {
                        rt.shown = Pane::Result(i);
                    }
                }
                let errs = rt.log.iter().filter(|l| l.kind == LogKind::Error).count();
                let label = if errs > 0 { RichText::new(format!("✉ {} ⛔{errs}", t("Сообщения", "Messages"))).color(Color32::from_rgb(230, 90, 90)) } else { RichText::new(format!("✉ {}", t("Сообщения", "Messages"))) };
                if ui.selectable_label(rt.shown == Pane::Messages, label).clicked() {
                    rt.shown = Pane::Messages;
                }
                let n = rt.output.len();
                let label = if n > 0 { format!("🖹 {} ({n})", t("Вывод", "Output")) } else { format!("🖹 {}", t("Вывод", "Output")) };
                if ui.selectable_label(rt.shown == Pane::Output, label).on_hover_text(t("Что напечатал сервер (DBMS_OUTPUT, RAISE NOTICE…) и скрипт (@print)", "What the server printed (DBMS_OUTPUT, RAISE NOTICE…) and the script (@print)")).clicked() {
                    rt.shown = Pane::Output;
                }
                // A script's: where it's got to.
                if let Some(p) = rt.run.as_ref().and_then(|r| r.progress.as_ref()) {
                    ui.separator();
                    ui.label(RichText::new(format!("⟳ {p}")).monospace().color(ui.visuals().selection.stroke.color));
                }
            });
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| match rt.shown {
            Pane::Messages if !rt.log.is_empty() => {
                if ui.button(t("Очистить", "Clear")).clicked() {
                    rt.log.clear();
                }
            }
            Pane::Output if !rt.output.is_empty() => {
                if ui.button(t("Очистить", "Clear")).clicked() {
                    rt.output.clear();
                }
                if ui.button("🗐").on_hover_text(t("Копировать весь вывод", "Copy all the output")).clicked() {
                    ui.ctx().copy_text(rt.output.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join("\n"));
                }
            }
            _ => {}
        });
    });
    // A plan: read once its rows are in (shown as a tree at first).
    if let Pane::Result(i) = rt.shown {
        let v = &mut rt.results[i];
        if crate::plan::is_plan_sql(&v.sql) && v.plan.as_ref().is_none_or(|(n, _)| *n != v.table.rows.len()) {
            let first = v.plan.is_none();
            let p = crate::plan::parse(&v.table).map(std::sync::Arc::new);
            if first && p.is_some() {
                v.plan_mode = Some(crate::plan::Mode::Tree);
            }
            v.plan = Some((v.table.rows.len(), p));
        }
    }
    // A result's own bar: loading, export, copy, filter.
    if let Pane::Result(i) = rt.shown {
        let v = &mut rt.results[i];
        let plan = v.plan.as_ref().and_then(|(_, p)| p.clone());
        // (Wrapped: in a narrow cell it goes on a second line rather than
        // pushing the cell past the view.)
        ui.horizontal_wrapped(|ui| {
            let open = v.cursor.is_some();
            let idle = open && v.loading.is_none();
            let closed_tip = t("Курсор закрыт — чтобы получить остальные строки, выполните запрос снова", "The cursor's closed: run the statement again for the rest");
            let batch = app.batch(v.cursor.as_ref().map_or("", |c| c.1.as_str()));
            let r = ui.add_enabled(idle, crate::ui::tinted(format!("⏬ {} {batch}", t("Ещё", "More")), crate::ui::GREEN)).on_hover_text(t("Догрузить следующую порцию строк", "Load the next batch of rows"));
            let r = if v.table.more && !open { r.on_disabled_hover_text(closed_tip) } else { r };
            if r.clicked() {
                more = Some((i, false));
            }
            if ui.add_enabled(idle, crate::ui::tinted(format!("⏬ {}", t("Все", "All")), crate::ui::TEAL)).on_hover_text(t("Догрузить все оставшиеся строки", "Load every row left")).clicked() {
                more = Some((i, true));
            }
            if ui.add_enabled(open, crate::ui::tinted(format!("■ {}", t("Стоп", "Stop")), crate::ui::RED)).on_hover_text(t("Остановить загрузку и закрыть курсор (загруженное остаётся)", "Stop loading and close the cursor (what's loaded stays)")).clicked() {
                stop = Some(i);
            }
            ui.separator();
            // A plan: as a tree, a diagram, its heaviest steps, or the table.
            if plan.is_some() {
                use crate::plan::Mode;
                use crate::plan::Icon;
                for (m, icon, label, tip) in [
                    (Mode::Tree, Icon::Tree, t("Дерево", "Tree"), t("Шаги плана деревом: доля стоимости, строки, время; щелчок — детали шага", "The plan's steps as a tree: share of the cost, rows, time; a click shows a step's details")),
                    (Mode::Diagram, Icon::Diagram, t("Схема", "Diagram"), t("Шаги блоками: снизу то, что читается, наверху результат; толщина связи — сколько строк идёт", "Steps as boxes: what's read below, the result on top; a link's width is how many rows go along")),
                    (Mode::Heavy, Icon::Heavy, t("Тяжёлое", "Heaviest"), t("Самые дорогие шаги первыми и то, на что стоит посмотреть", "The costliest steps first, and what's worth a look")),
                ] {
                    if crate::plan::icon_label(ui, v.plan_mode == Some(m) && !v.chart.on, icon, label).on_hover_text(tip).clicked() {
                        v.plan_mode = Some(m);
                        v.chart.on = false;
                    }
                }
            }
            // The table or a chart of it.
            if ui.selectable_label(!v.chart.on && (plan.is_none() || v.plan_mode.is_none()), format!("▦ {}", t("Таблица", "Table"))).clicked() {
                v.chart.on = false;
                v.plan_mode = None;
            }
            if plan.is_none() && ui.selectable_label(v.chart.on, format!("📈 {}", t("График", "Chart"))).on_hover_text(t("Показать результат графиком: столбец по оси X, значения других — точками по Y", "Show the result as a chart: one column along X, the others' values as points over it")).clicked() {
                v.chart.on = true;
            }
            if plan.is_some() && v.plan_mode == Some(crate::plan::Mode::Tree) {
                ui.checkbox(&mut v.plan_details, t("все детали", "all details"));
            }
            ui.separator();
            if ui.add(crate::ui::tinted(format!("💾 {}", t("Экспорт…", "Export…")), crate::ui::BLUE)).on_hover_text(t("Сохранить в файл: CSV, TSV, JSON, INSERT, Markdown, HTML, XLSX — целиком или частями", "Save to a file: CSV, TSV, JSON, INSERT, Markdown, HTML, XLSX — whole or in parts")).clicked() {
                export = Some(i);
            }
            if ui.button("🗐").on_hover_text(t("Копировать всё (TSV, для таблиц)", "Copy all (TSV, for spreadsheets)")).clicked() {
                ui.ctx().copy_text(as_tsv(v));
            }
            ui.separator();
            if let Some(img) = crate::icons::image(crate::icons::Ic::Filter, 15.0, ui.visuals().weak_text_color()) {
                ui.add(img);
            }
            let fr = ui.add(egui::TextEdit::singleline(&mut v.filter).hint_text(t("фильтр…", "filter…")).desired_width(140.0));
            if fr.changed() {
                reorder(v);
            }
            if !v.col_filter.is_empty() {
                let names: Vec<&str> = v.col_filter.keys().filter_map(|&c| v.table.cols.get(c).map(|x| x.name.as_str())).collect();
                let tip = format!("{}: {}", t("Отфильтрованы по значениям", "Filtered by their values"), names.join(", "));
                let text = format!("{} ✕", v.col_filter.len());
                let b = match crate::icons::image(crate::icons::Ic::Filter, 13.0, ui.visuals().hyperlink_color) {
                    Some(img) => egui::Button::image_and_text(img, text),
                    None => egui::Button::new(text),
                };
                let tip = format!("{tip}\n{}", t("Щелчок — снять фильтры колонок", "Click: clear the column filters"));
                if ui.add(b).on_hover_text(tip).clicked() {
                    v.col_filter.clear();
                    reorder(v);
                }
            }
            // The lock on the rows, with a new row and a row's end by it.
            if plan.is_none() {
                let conn = v.from.as_ref().map(|f| f.0.clone()).unwrap_or_default();
                let in_tx = v.from.as_ref().and_then(|(c, s)| app.live.get(c)?.seats.get(s)).is_some_and(|s| !s.auto && s.pending);
                ui.separator();
                if let Some(a) = crate::edit_ui::bar(ui, v, app.has_tx(&conn), in_tx) {
                    act = Some((i, a));
                }
                ui.separator();
            }
            if let Some(n) = v.exporting {
                ui.label(RichText::new(format!("💾 → {} {}", n, t("строк в файл", "rows to the file"))).small());
            }
            if v.loading.is_some() {
                ui.add(egui::Spinner::new().size(14.0));
                if let Some(since) = v.loading_since {
                    crate::app::stopwatch_label(ui, since, true);
                }
            }
            let state = if open {
                format!(" · {}", t("есть ещё", "more on the server"))
            } else if v.table.more {
                format!(" · {}", t("загружены не все", "not all loaded"))
            } else {
                String::new()
            };
            ui.label(RichText::new(format!("{} / {} {}{state} · {}", v.order.len(), v.table.rows.len(), t("строк", "rows"), crate::app::fmt_took(v.took))).small().weak());
        });
    }
    ui.add_space(6.0);
    let mut goto = None;
    let plan_of = |rt: &crate::app::TabRt, i: usize| rt.results[i].plan.as_ref().and_then(|(_, p)| p.clone()).filter(|_| rt.results[i].plan_mode.is_some() && !rt.results[i].chart.on);
    match rt.shown {
        Pane::Result(i) if rt.results[i].chart.on => crate::chart::show(ui, &format!("{tab_id}/{i}"), &mut rt.results[i]),
        Pane::Result(i) if plan_of(&rt, i).is_some() => {
            let p = plan_of(&rt, i).unwrap();
            let id = format!("{tab_id}/{i}");
            crate::plan::summary(ui, &p);
            ui.add_space(4.0);
            match rt.results[i].plan_mode.unwrap() {
                crate::plan::Mode::Tree => crate::plan::tree(ui, &id, &p, rt.results[i].plan_details),
                crate::plan::Mode::Diagram => crate::plan::diagram(ui, &id, &p),
                crate::plan::Mode::Heavy => crate::plan::heavy(ui, &id, &p),
            }
        }
        Pane::Result(i) => {
            let k = Keys { on: kbd, menu: menu_now, ..Default::default() };
            let mut k = table(ui, &tab_id, i, &mut rt.results[i], k);
            say = k.say.take();
            if k.add {
                act = Some((i, crate::edit_ui::Act::Add));
            }
            if k.clicked || k.add {
                // (A notebook: its cell's the one in focus, too.)
                if let Some((tab, cell)) = tab_id.split_once('#') {
                    app.rt.entry(tab.to_string()).or_default().cell_focus = Some(cell.to_string());
                }
                app.area = crate::nav::Area::Results;
            }
            if k.more && rt.results[i].cursor.is_some() && rt.results[i].loading.is_none() {
                more = Some((i, false));
            }
            if k.moved {
                let v = &rt.results[i];
                rt.col_orders.insert(v.shape(), v.cols.clone());
            }
        }
        Pane::Messages => {
            egui::ScrollArea::vertical().id_salt(("log", &tab_id)).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                if rt.log.is_empty() {
                    ui.label(RichText::new(t("Ctrl+Enter — выполнить запрос под курсором, Ctrl+Shift+Enter — весь скрипт", "Ctrl+Enter: run the statement at the cursor, Ctrl+Shift+Enter: the whole script")).weak());
                }
                log_lines(ui, &rt.log, &mut goto, false);
            });
        }
        Pane::Output => {
            egui::ScrollArea::vertical().id_salt(("output", &tab_id)).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                if rt.output.is_empty() {
                    ui.label(RichText::new(t("Здесь появится то, что печатает сервер: DBMS_OUTPUT.PUT_LINE, RAISE NOTICE…", "What the server prints shows here: DBMS_OUTPUT.PUT_LINE, RAISE NOTICE…")).weak());
                }
                log_lines(ui, &rt.output, &mut goto, true);
            });
        }
    }
    if let Some(g) = goto {
        rt.ed.goto = Some(g);
    }
    app.rt.insert(tab_id.clone(), rt);
    if let Some((i, a)) = act {
        if let Some((tab, cell)) = tab_id.split_once('#') {
            app.rt.entry(tab.to_string()).or_default().cell_focus = Some(cell.to_string());
        }
        app.area = crate::nav::Area::Results;
        app.edit_act(&tab_id, i, a);
    }
    if let Some(m) = say {
        app.toast(m);
    }
    if let Some(i) = export {
        export_of(app, &tab_id, i);
    }
    if let Some((i, all)) = more {
        app.fetch_more(&tab_id, i, all);
    }
    if let Some(i) = stop {
        app.fetch_stop(&tab_id, i);
    }
}

/// The save window for a result (CSV by default, beside the last saved).
pub fn export_of(app: &mut App, key: &str, i: usize) {
    let Some(v) = app.rt.get(key).and_then(|r| r.results.get(i)) else { return };
    let (sql, open) = (v.sql.clone(), v.cursor.is_some());
    let format = crate::export::Format::Csv;
    let own_name = format!("result-{}", chrono::Local::now().format("%Y%m%d-%H%M%S"));
    let name = format!("{own_name}.{}", format.ext());
    app.export = Some((key.to_string(), i, crate::export::Export { format, path: save_dir(app).join(name), own_name, unnamed: false, header: true, sep: ',', split: 0, num: Default::default(), table: crate::export::table_of(&sql), load_all: open }));
}

/// The save-a-result window (once a frame, from the app: a notebook's
/// cells each draw a results panel).
pub fn export_window(app: &mut App, ctx: &egui::Context) {
    use crate::export::Format;
    let Some((tab, i, mut e)) = app.export.take() else { return };
    let Some(v) = app.rt.get(&tab).and_then(|r| r.results.get(i)) else { return };
    let (open, rows) = (v.cursor.is_some(), v.order.len());
    let mut keep = true;
    let mut go = false;
    egui::Window::new(t("Экспорт результата", "Export the result")).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
        egui::Grid::new("export-grid").num_columns(2).spacing([12.0, 8.0]).show(ui, |ui| {
            ui.label(t("Формат", "Format"));
            let was = e.format;
            egui::ComboBox::from_id_salt("export-format").width(crate::dialogs::FIELD_W).selected_text(e.format.name()).show_ui(ui, |ui| {
                for f in Format::ALL {
                    ui.selectable_value(&mut e.format, f, f.name());
                }
            });
            if e.format != was {
                e.path.set_extension(e.format.ext());
            }
            ui.end_row();
            // The folder and the name apart (the extension follows the format).
            ui.label(t("Папка", "Folder"));
            let mut dir = e.path.parent().map(|d| d.display().to_string()).unwrap_or_default();
            // (No name given: the field's empty, the usual name dimmed in it.)
            let mut stem = if e.unnamed { String::new() } else { e.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default() };
            let mut edited = ui.add(egui::TextEdit::singleline(&mut dir).desired_width(crate::dialogs::FIELD_W)).changed();
            ui.end_row();
            ui.label(t("Имя файла", "File name"));
            ui.horizontal(|ui| {
                let ext = format!(".{}", e.format.ext());
                let w = ui.fonts_mut(|f| f.layout_no_wrap(ext.clone(), egui::TextStyle::Body.resolve(ui.style()), egui::Color32::WHITE).size().x);
                edited |= ui.add(egui::TextEdit::singleline(&mut stem).id_salt("export-name").hint_text(e.own_name.as_str()).desired_width(crate::dialogs::FIELD_W - w - ui.spacing().item_spacing.x)).changed();
                ui.label(RichText::new(ext).weak());
            });
            if edited {
                e.unnamed = stem.trim().is_empty();
                let stem = if e.unnamed { e.own_name.clone() } else { stem.replace('/', "_") };
                e.path = std::path::PathBuf::from(dir).join(format!("{stem}.{}", e.format.ext()));
            }
            ui.end_row();
            if matches!(e.format, Format::Csv | Format::Tsv | Format::Xlsx) {
                ui.label(t("Заголовок", "Header"));
                ui.checkbox(&mut e.header, t("первой строкой — имена колонок", "column names as the first row"));
                ui.end_row();
            }
            if e.format == Format::Csv {
                ui.label(t("Разделитель", "Separator"));
                ui.horizontal(|ui| {
                    for (c, name) in [(',', ","), (';', ";"), ('|', "|"), ('\t', "Tab")] {
                        ui.selectable_value(&mut e.sep, c, name);
                    }
                });
                ui.end_row();
            }
            if e.format == Format::Insert {
                ui.label(t("Таблица", "Table"));
                ui.add(egui::TextEdit::singleline(&mut e.table).desired_width(crate::dialogs::FIELD_W));
                ui.end_row();
            }
            ui.label(t("Разбить", "Split"));
            ui.horizontal(|ui| {
                let mut on = e.split > 0;
                if ui.checkbox(&mut on, t("по строк в файле:", "rows per file:")).changed() {
                    e.split = if on { 100_000 } else { 0 };
                }
                if on {
                    ui.add(egui::DragValue::new(&mut e.split).range(1..=100_000_000).speed(100.0));
                }
            });
            ui.end_row();
            if e.split > 0 {
                ui.label(t("Нумерация", "Numbering"));
                let stem = e.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "result".into());
                let ext = e.format.ext();
                let show = |n: crate::export::Numbering| format!("{}.{ext}, {}.{ext}…", n.name(&stem, 1), n.name(&stem, 2));
                egui::ComboBox::from_id_salt("export-num").width(crate::dialogs::FIELD_W).selected_text(show(e.num)).truncate().show_ui(ui, |ui| {
                    for n in crate::export::Numbering::ALL {
                        ui.selectable_value(&mut e.num, n, show(n));
                    }
                });
                ui.end_row();
            }
            if open {
                ui.label(t("Строки", "Rows"));
                ui.checkbox(&mut e.load_all, t("все строки с сервера — пишутся прямо в файл, не в таблицу", "every row from the server — written straight to the file, not into the table"));
                ui.end_row();
            }
        });
        let total = if open && e.load_all { t("все строки", "every row").to_string() } else { format!("{rows} {}", t("строк", "rows")) };
        let files = if e.split > 0 && !(open && e.load_all) { format!(" · {} {}", crate::export::paths(&e, rows).len(), t("файл(ов)", "file(s)")) } else { String::new() };
        ui.label(RichText::new(format!("{} {total}{files}", t("Будет сохранено:", "To save:"))).weak().small());
        ui.separator();
        ui.horizontal(|ui| {
            if ui.add(crate::ui::tinted(format!("💾 {}", t("Сохранить", "Save")), crate::ui::GREEN)).clicked() {
                go = true;
            }
            if ui.button(t("Отмена", "Cancel")).clicked() {
                keep = false;
            }
        });
    });
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        keep = false;
    }
    if go {
        // The rows shown first, as shown; then (all asked for) the server's
        // rest straight into the file, a batch at a time, not into the table.
        let v = &app.rt[&tab].results[i];
        let mut sink = crate::export::Sink::of(e.clone(), v);
        let pushed = sink.push(v.order.iter().filter_map(|&r| v.table.rows.get(r)));
        match pushed {
            Err(err) => app.toast(format!("{}: {err}", t("Не сохранить", "Can't save"))),
            Ok(()) if open && e.load_all => {
                app.drain_to(&tab, i, sink);
                app.toast(t("Выгружаю остальные строки прямо в файл — в таблицу они не грузятся", "Writing the rest of the rows straight to the file, not into the table"));
            }
            Ok(()) => match sink.finish() {
                Ok(m) => app.toast(m),
                Err(err) => app.toast(format!("{}: {err}", t("Не сохранить", "Can't save"))),
            },
        }
    } else if keep {
        app.export = Some((tab, i, e));
    }
}

/// The table of a result. True when its columns were moved (the order is
/// kept for the next runs with the same columns).
/// The keys in a result's table: whether it has them (`on`), its cell's
/// menu asked for; back: a cell clicked, more rows wanted (↓ past the
/// last), its columns moved.
#[derive(Default, Clone)]
struct Keys {
    on: bool,
    menu: bool,
    clicked: bool,
    more: bool,
    moved: bool,
    /// A new row asked for (Insert).
    add: bool,
    /// Something to tell (why a cell can't be changed).
    say: Option<String>,
}

/// What a cell's menu (or a key) asks of the changes.
enum Do {
    Start(Place, Option<String>, bool),
    Set(Place, Option<String>),
    Unset(usize, usize),
    Revert(usize, usize),
    Gone,
    Duplicate(Vec<usize>),
    Paste(String),
    AskPaste,
    Undo,
}

/// A click on a cell: it alone; Ctrl adds / drops it; Shift takes every
/// cell between the last one clicked and it.
pub fn pick_cell(v: &mut ResultView, at: (usize, usize), m: egui::Modifiers) {
    let ctrl = m.command || m.ctrl;
    if m.shift && v.sel.is_some() {
        pick_to(v, at, ctrl);
    } else if ctrl {
        if v.cells.is_empty() {
            v.cells.extend(v.sel);
        }
        if v.cells.len() > 1 && v.cells.remove(&at) {
            v.sel = v.cells.iter().next_back().copied();
        } else {
            v.cells.insert(at);
            v.sel = Some(at);
        }
        v.anchor = Some(at);
        if v.cells.len() < 2 {
            v.cells.clear();
        }
    } else {
        v.cells.clear();
        v.sel = Some(at);
        v.anchor = Some(at);
    }
    v.picked.clear();
    v.rows_picked.clear();
    v.total_sel = None;
}

/// Every cell between the run's start and `to`, as shown (`add`: those
/// picked already stay).
fn pick_to(v: &mut ResultView, to: (usize, usize), add: bool) {
    let from = v.anchor.or(v.sel).unwrap_or(to);
    let row = |r: usize| v.order.iter().position(|&x| x == r);
    let col = |c: usize| v.cols.iter().position(|&x| x == c);
    let (Some(r0), Some(r1), Some(c0), Some(c1)) = (row(from.0), row(to.0), col(from.1), col(to.1)) else {
        v.anchor = Some(to);
        v.sel = Some(to);
        v.cells.clear();
        return;
    };
    if !add {
        v.cells.clear();
    }
    for &r in &v.order[r0.min(r1)..=r0.max(r1)] {
        for &c in &v.cols[c0.min(c1)..=c0.max(c1)] {
            v.cells.insert((r, c));
        }
    }
    v.anchor = Some(from);
    v.sel = Some(to);
    if v.cells.len() < 2 {
        v.cells.clear();
    }
}

/// The picked cells as a grid: the rows and columns they're in, those
/// between them that aren't picked empty.
fn picked_grid(v: &ResultView) -> (Vec<usize>, Vec<Vec<Option<String>>>) {
    let cols: Vec<usize> = v.cols.iter().copied().filter(|c| v.cells.iter().any(|x| x.1 == *c)).collect();
    let in_rows: std::collections::BTreeSet<usize> = v.cells.iter().map(|x| x.0).collect();
    let grid = v.order.iter().filter(|r| in_rows.contains(r)).map(|&r| cols.iter().map(|&c| if v.cells.contains(&(r, c)) { crate::edit_ui::shown(v, r, c) } else { Some(String::new()) }).collect()).collect();
    (cols, grid)
}

/// The picked cells in a line: how many, and what their numbers make.
fn picked_figures(v: &ResultView) -> String {
    let mut s = format!("{}: {}", t("Выделено ячеек", "Cells picked"), v.cells.len());
    if v.cells.len() <= 50_000 {
        let nums: Vec<f64> = v.cells.iter().filter(|x| v.table.cols.get(x.1).is_some_and(|c| c.numeric)).filter_map(|&(r, c)| crate::edit_ui::shown(v, r, c)?.trim().parse().ok()).collect();
        if nums.len() > 1 {
            let f = |x: f64| crate::db::fmt_float((x * 1e9).round() / 1e9);
            let sum: f64 = nums.iter().sum();
            s += &format!(" · Σ {} · avg {} · min {} · max {}", f(sum), f(sum / nums.len() as f64), f(nums.iter().cloned().fold(f64::INFINITY, f64::min)), f(nums.iter().cloned().fold(f64::NEG_INFINITY, f64::max)));
        }
    }
    s
}

fn table(ui: &mut egui::Ui, tab: &str, i: usize, v: &mut ResultView, k: Keys) -> Keys {
    // The cells in the tables' font (the headers in the interface's).
    ui.scope(|ui| {
        if let Some(tf) = ui.style().text_styles.get(&egui::TextStyle::Name("table".into())).cloned() {
            ui.style_mut().text_styles.insert(egui::TextStyle::Monospace, tf);
        }
        table_in(ui, tab, i, v, k)
    })
    .inner
}

fn table_in(ui: &mut egui::Ui, tab: &str, i: usize, v: &mut ResultView, mut keys: Keys) -> Keys {
    let ctx = ui.ctx().clone();
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let char_w = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
    if v.table.cols.is_empty() {
        ui.label(t("Нет колонок", "No columns"));
        return keys;
    }
    if v.cols.len() != v.table.cols.len() {
        v.cols = (0..v.table.cols.len()).collect();
    }
    // Totals asked for, worked out again only when the rows changed.
    if v.totals_stale {
        v.totals_stale = false;
        let asked: Vec<(usize, Agg)> = v.totals.iter().map(|(&c, (a, _))| (c, *a)).collect();
        for (c, a) in asked {
            let val = total(v, c, a);
            v.totals.insert(c, (a, val));
        }
    }
    // The keys: ↑ ↓ ← → Home End (Ctrl: the table's ends), PgUp PgDn move
    // the chosen cell; ↓ past the last row asks for more.
    let mut kb_row: Option<usize> = None;
    let mut todo: Vec<Do> = Vec::new();
    let typing = v.edit.as_ref().is_some_and(|e| e.typing.is_some());
    let open = v.edit.as_ref().is_some_and(|e| e.open());
    let mut want_col: Option<usize> = None;
    if std::mem::take(&mut v.reveal) {
        match v.edit.as_ref().and_then(|e| e.at_new) {
            Some((_, c)) => want_col = v.cols.get(c).copied(),
            None => kb_row = v.sel.and_then(|s| v.order.iter().position(|r| *r == s.0)),
        }
    }
    if keys.on && open && !typing {
        edit_keys(&ctx, v, &mut keys, &mut todo);
        new_row_keys(&ctx, v, &mut want_col);
    }
    let in_new = v.edit.as_ref().is_some_and(|e| e.at_new.is_some());
    if keys.on && !typing && !in_new && !v.order.is_empty() && !v.cols.is_empty() {
        let (nr, nc) = (v.order.len(), v.cols.len());
        let at = v.sel.and_then(|(r, c)| Some((v.order.iter().position(|x| *x == r)?, v.cols.iter().position(|x| *x == c)?)));
        let (mut r, mut c) = at.unwrap_or((0, 0));
        let page = ((ui.available_height() / 22.0) as usize).saturating_sub(3).max(1);
        let mut moved = at.is_none() && v.sel.is_some();
        let shift = ctx.input(|i| i.modifiers.shift && !i.key_pressed(egui::Key::Tab));
        let mut below = false;
        ctx.input_mut(|i| {
            use egui::{Key, Modifiers as M};
            let mut k = |m: M, key: Key| {
                let hit = i.consume_key(m, key);
                moved |= hit;
                hit
            };
            if k(M::NONE, Key::ArrowDown) {
                if r + 1 < nr {
                    r += 1;
                } else {
                    keys.more = true;
                    below = true;
                }
            } else if k(M::NONE, Key::ArrowUp) {
                r = r.saturating_sub(1);
            } else if k(M::NONE, Key::ArrowRight) || k(M::NONE, Key::Tab) {
                c = (c + 1).min(nc - 1);
            } else if k(M::NONE, Key::ArrowLeft) || k(M::SHIFT, Key::Tab) {
                c = c.saturating_sub(1);
            } else if k(M::COMMAND, Key::Home) {
                (r, c) = (0, 0);
            } else if k(M::COMMAND, Key::End) {
                r = nr - 1;
            } else if k(M::NONE, Key::Home) {
                c = 0;
            } else if k(M::NONE, Key::End) {
                c = nc - 1;
            } else if k(M::NONE, Key::PageDown) {
                r = (r + page).min(nr - 1);
            } else if k(M::NONE, Key::PageUp) {
                r = r.saturating_sub(page);
            }
        });
        let new_rows = v.edit.as_ref().is_some_and(|e| !e.drafts.new.is_empty());
        if below && new_rows && !shift {
            // Past the last row: into the new ones.
            if let Some(e) = v.edit.as_deref_mut() {
                e.at_new = Some((0, c));
            }
        } else if moved || (v.sel.is_none() && v.total_sel.is_none()) {
            let to = (v.order[r], v.cols[c]);
            let m = if shift && v.sel.is_some() { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
            pick_cell(v, to, m);
            kb_row = Some(r);
        }
    }
    // The chosen cell, whole.
    // (The line's there with nothing chosen too: the table mustn't move
    // under the mouse between a double click's two.)
    ui.horizontal(|ui| {
        ui.set_min_height(ui.spacing().interact_size.y);
        let cell = v.sel.filter(|&(r, c)| v.table.rows.get(r).is_some_and(|row| c < row.len()));
        if v.cells.len() > 1 {
            ui.label(RichText::new(picked_figures(v)).small().strong());
            if ui.button("🗐").on_hover_text(t("Копировать выделенное", "Copy what's picked")).clicked() {
                crate::edit_ui::copy(&ctx, picked_grid(v).1);
            }
        } else if let Some((e, (k, c))) = v.edit.as_ref().and_then(|e| Some((e, e.at_new?))).filter(|(e, (k, c))| *k < e.drafts.new.len() && *c < v.cols.len()) {
            let c = v.cols[c];
            ui.label(RichText::new(format!("{} +{} · {}:", t("Новая строка", "New row"), k + 1, v.table.cols[c].name)).small().strong());
            let s = match &e.drafts.new[k][c] {
                New::Text(s) => crate::app::head(s, 240),
                New::Null => "NULL".into(),
                New::Unset => t("не задано", "not given").into(),
            };
            ui.label(RichText::new(s).small().monospace());
        } else if let Some((c, (a, val))) = v.total_sel.filter(|_| cell.is_none() && v.cells.is_empty()).and_then(|c| Some((c, v.totals.get(&c)?.clone()))).filter(|(c, _)| *c < v.table.cols.len()) {
            ui.label(RichText::new(format!("Σ {} · {}:", a.name(), v.table.cols[c].name)).small().strong());
            ui.label(RichText::new(crate::app::head(&val, 240)).small().monospace());
            if ui.button("🗐").on_hover_text(t("Копировать значение", "Copy value")).clicked() {
                ctx.copy_text(val);
            }
        } else if let Some((r, c, l, s)) = cell.and_then(|(r, c)| {
            let s = crate::edit_ui::shown(v, r, c)?;
            let l = crate::blob::label(&s, &v.table.cols[c].ty).filter(|_| crate::blob::binary_type(&v.table.cols[c].ty) || s.starts_with("0x") || s.starts_with("\\x"))?;
            Some((r, c, l, s))
        }) {
            ui.label(RichText::new(format!("{}:", v.table.cols[c].name)).small().strong());
            ui.label(RichText::new(l).small().monospace());
            if ui.button(t("Посмотреть", "Look")).on_hover_text(t("Содержимое: картинка, текст или байты; сохранить в файл, открыть в программе", "The contents: a picture, text or bytes; save to a file, open in its program")).clicked() {
                crate::blob::ask(&ctx, crate::blob::Want { title: format!("{}_{}", v.table.cols[c].name, r + 1), val: Some(s), ty: v.table.cols[c].ty.clone(), cell: Some(crate::blob::Cell { key: tab.to_string(), i, r, c }), text: false });
            }
        } else if let Some((r, c)) = cell {
            ui.label(RichText::new(format!("{}:", v.table.cols[c].name)).small().strong());
            let s = crate::edit_ui::shown(v, r, c).unwrap_or_else(|| "NULL".into());
            let one = crate::app::head(&s, 240);
            ui.label(RichText::new(one).small().monospace());
            if ui.button("🗐").on_hover_text(t("Копировать значение", "Copy value")).clicked() {
                ctx.copy_text(s);
            }
        } else {
            ui.label(RichText::new(t("Щелчок — ячейка, Ctrl — ещё одна, Shift — все до неё", "Click: a cell, Ctrl: one more, Shift: all up to it")).small().weak());
        }
    });
    if let Some((_, m)) = v.edit.as_ref().and_then(|e| e.error.as_ref()) {
        ui.add(egui::Label::new(RichText::new(format!("⛔ {m}")).color(Color32::from_rgb(230, 90, 90))).wrap());
    }
    let widths: Vec<f32> = v
        .cols
        .iter()
        .map(|&c| {
            let col = &v.table.cols[c];
            let longest = v.table.rows.iter().take(100).map(|r| r.get(c).and_then(|x| x.as_deref()).map_or(4, |s| s.chars().count().min(60))).max().unwrap_or(4).max(col.name.chars().count() + 4);
            (longest as f32 * char_w + 16.0).clamp(48.0, 420.0)
        })
        .collect();
    // The numbers' column: narrow, in the small font.
    let small = egui::TextStyle::Small.resolve(ui.style());
    let small_w = ui.fonts_mut(|f| f.glyph_width(&small, '0'));
    let num_w = (v.table.rows.len().to_string().len() as f32 * small_w + 8.0).max(18.0);
    // What the clicks ask, done after the table's drawn.
    let mut sort_click: Option<(usize, bool)> = None;
    // From the opened sort square: column, ▲ / ▼ (None: drop it), Shift.
    let mut sort_pick: Option<(usize, Option<bool>, bool)> = None;
    let mut pick: Option<(usize, egui::Modifiers)> = None;
    let mut sort_set: Option<Vec<(usize, bool)>> = None;
    let mut agg_set: Option<(Vec<usize>, Agg)> = None;
    let mut move_to: Option<(Vec<usize>, Dest)> = None;
    let sel = v.sel.filter(|_| !in_new);
    let cells = v.cells.clone();
    let mut click: Option<((usize, usize), egui::Modifiers)> = None;
    // A drag over the cells: from which one, to which.
    let drag_id = ui.id().with(("cell-drag", tab, i));
    let drag_from = ctx.data(|d| d.get_temp::<(usize, usize)>(drag_id)).filter(|_| ctx.input(|i| i.pointer.primary_down() && !i.any_touches()));
    let mut drag_to: Option<(usize, usize)> = None;
    let mut edit = v.edit.take();
    let mut copy: Option<String> = None;
    let mut filter_to: Option<String> = None;
    // Grey picks: a picked column only shades what's under it (the stripes
    // show through); a picked row one grey; the chosen cell a deeper one.
    let dark = ui.visuals().dark_mode;
    let sel_fill = if dark { egui::Color32::from_rgb(84, 84, 92) } else { egui::Color32::from_rgb(192, 192, 200) };
    let sel_bg = if dark { egui::Color32::from_rgb(135, 135, 145) } else { egui::Color32::from_rgb(140, 140, 150) };
    // Over the cells see-through, so the rows' stripes stay seen.
    let cell_fill = if dark { egui::Color32::from_rgba_unmultiplied(200, 200, 225, 80) } else { egui::Color32::from_rgba_unmultiplied(40, 40, 80, 66) };
    // Several cells picked: those besides the focused one.
    let many_fill = if dark { egui::Color32::from_rgba_unmultiplied(100, 125, 205, 110) } else { egui::Color32::from_rgba_unmultiplied(60, 100, 220, 56) };
    // The focused cell's frame: a soft one, a little clearer with the keys.
    let (frame_on, frame_off) = if dark { (egui::Color32::from_rgb(140, 146, 164), egui::Color32::from_rgb(112, 112, 122)) } else { (egui::Color32::from_rgb(126, 134, 156), egui::Color32::from_rgb(158, 158, 168)) };
    let mut copy_rows: Option<Vec<usize>> = None;
    let mut copy_cells: Option<bool> = None;
    let row_fill = if dark { egui::Color32::from_rgba_unmultiplied(220, 220, 240, 40) } else { egui::Color32::from_rgba_unmultiplied(40, 40, 80, 40) };
    let null_bg = if dark { egui::Color32::from_rgba_unmultiplied(140, 120, 200, 20) } else { egui::Color32::from_rgba_unmultiplied(120, 100, 190, 20) };
    let picked_bg = if dark { egui::Color32::from_rgba_unmultiplied(255, 255, 255, 14) } else { egui::Color32::from_rgba_unmultiplied(0, 0, 0, 14) };
    // The chosen cell's row and its column's header: a shade lighter.
    let cross_bg = if dark { egui::Color32::from_rgba_unmultiplied(255, 255, 255, 22) } else { egui::Color32::from_rgba_unmultiplied(0, 0, 0, 20) };
    let head_bg = if dark { egui::Color32::from_rgb(50, 50, 54) } else { egui::Color32::from_rgb(226, 226, 230) };
    let head_sel = if dark { egui::Color32::from_rgb(74, 74, 82) } else { egui::Color32::from_rgb(204, 204, 212) };
    let edge = ui.visuals().widgets.noninteractive.bg_stroke.color;
    let sel_row = sel.map(|s| s.0);
    let sel_col = sel.map(|s| s.1);
    // The numbers stay put at the left when the table scrolls sideways:
    // their cells are drawn (and clicked) over the table, after it.
    let mut pins: Vec<(usize, egui::Rect, egui::Rect)> = Vec::new();
    let mut hash_head = egui::Rect::NOTHING;
    // A cell's background reaches halfway into the gaps (as egui's stripes do).
    let half = ui.spacing().item_spacing * 0.5;
    let rows_picked = v.rows_picked.clone();
    let mut row_click: Option<(usize, egui::Modifiers)> = None;
    let null_color = ui.visuals().weak_text_color();
    let footer_h = if v.totals.is_empty() { 0.0 } else { 24.0 };
    // The new rows' table, under this one.
    let new_rows = edit.as_ref().map_or(0, |e| e.drafts.new.len());
    let new_shown = new_rows.min((((ui.available_height() - footer_h) * 0.5 - 30.0) / 22.0).floor().max(1.0) as usize).min(6);
    let new_h = if new_rows == 0 { 0.0 } else { 8.0 + 22.0 + new_shown as f32 * 22.0 };
    let changed_bg = crate::edit_ui::changed_bg(dark);
    let gone_bg = crate::edit_ui::gone_bg(dark);
    let failed = edit.as_ref().and_then(|e| e.error.as_ref()).and_then(|x| x.0);
    // Drawn over the cells once they're all there: a neighbour drawn later
    // would cover it.
    let mut frame: Option<(egui::Rect, egui::Rect)> = None;
    let ppp = ctx.pixels_per_point();
    let mut typed: Option<Option<crate::edit_ui::Go>> = None;
    let mut type_seen = false;
    let mut heads: Vec<egui::Rect> = vec![egui::Rect::NOTHING; v.cols.len()];
    let mut dragging: Option<usize> = None;
    // A plain press's drag over the headers: where it started (and the keys).
    let mut run_from: Option<(usize, egui::Modifiers)> = None;
    let press_id = ui.id().with(("head-press", tab, i));
    let armed_id = ui.id().with(("head-armed", tab, i));
    let mut pick_all = false;
    let view = v.cols.clone();
    let cols = v.table.cols.clone();
    let order = v.order.clone();
    let sort = v.sort.clone();
    let col_filter = v.col_filter.clone();
    let mut filter_set: Option<(usize, ColFilter)> = None;
    let picked = v.picked.clone();
    let rows = &v.table.rows;
    // A cell's contents' window: what it's asked with.
    let want = |ri: usize, c: usize, val: Option<String>, text: bool| crate::blob::Want { title: format!("{}_{}", cols[c].name, ri + 1), val, ty: cols[c].ty.clone(), cell: Some(crate::blob::Cell { key: tab.to_string(), i, r: ri, c }), text };
    // Columns that may hold bytes: by their type, or (no type known) by
    // what's in them.
    let blob_col: Vec<bool> = cols.iter().enumerate().map(|(i, c)| crate::blob::binary_type(&c.ty) || c.ty.is_empty() && rows.iter().take(50).any(|r| r.get(i).and_then(|x| x.as_deref()).is_some_and(|x| x.starts_with("0x") || x.starts_with("\\x")))).collect();
    let mut size = egui::vec2(ui.available_width(), (ui.available_height() - footer_h - new_h).max(40.0));
    // The rows' scroll bar: the table's own one sits at its content's right
    // end (out of sight when it's wider than the room), so it's hidden and
    // one of ours goes at the right of the room, beside the table.
    let stride = 20.0 + ui.spacing().item_spacing.y;
    let content_h = order.len() as f32 * stride;
    let need_bar = content_h > size.y - 30.0;
    let bar_room = crate::ui::TABLE_BAR_ROOM;
    size.x -= bar_room;
    let mut body_scroll_id = egui::Id::NULL;
    let mut body_clip = egui::Rect::NOTHING;
    // The header's own colour goes under it (set once its height's known).
    let back = ui.painter().add(egui::Shape::Noop);
    let table_rect = ui
        .allocate_ui_with_layout(size, Layout::top_down(Align::Min), |ui| {
            // (Its id follows the columns' order: widths go with them.)
            // Wider than the room: it scrolls sideways (the header with it).
            // (No fade at the left edge: the pinned numbers are there.)
            ui.spacing_mut().scroll.fade.strength = 0.0;
            egui::ScrollArea::horizontal().id_salt(("res-h", tab, i)).auto_shrink([false, false]).show(ui, |ui| {
            // (A little room inside the rounded edge.)
            egui::Frame::NONE.inner_margin(egui::Margin { left: 4, right: 4, top: 0, bottom: 3 }).show(ui, |ui| {
            // (Rounding at fractional scales made it a fraction wider than
            // the room: a scroll bar for nothing.)
            ui.set_max_width((ui.available_width() - 0.5).floor());
            // A picked row's colour (egui fills it gapless).
            ui.visuals_mut().selection.bg_fill = row_fill;
            ui.visuals_mut().selection.stroke.color = ui.visuals().strong_text_color();
            let view_clip = ui.clip_rect();
            // (As egui_extras names its body's scroll area.)
            let state_id = ui.id().with(egui::IdSalt::new(("res", tab, i, view.clone())));
            body_scroll_id = ui.make_persistent_id(egui::IdSalt::new(state_id.with("__scroll_area")));
            let mut tb = TableBuilder::new(ui).id_salt(("res", tab, i, view.clone())).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).striped(true).resizable(true).auto_shrink([false, false]).min_scrolled_height(0.0).cell_layout(Layout::left_to_right(Align::Center)).column(Column::exact(num_w));
            if let Some(r) = kb_row {
                tb = tb.scroll_to_row(r, None);
            }
            for w in &widths {
                tb = tb.column(Column::initial(*w).at_least(30.0).clip(true));
            }
            tb.header(22.0, |mut h| {
                h.col(|ui| {
                    hash_head = ui.max_rect().expand2(half).round_ui();
                });
                for (k, &c) in view.iter().enumerate() {
                    let col = &cols[c];
                    let mut head_rect = egui::Rect::NOTHING;
                    h.col(|ui| {
                        if picked.contains(&c) || sel_col == Some(c) {
                            // Down to the header's line (as it's put below), not above the
                            // table's edge, not past what's in view.
                            let m = ui.max_rect();
                            let cell = egui::Rect::from_min_max(egui::pos2(m.left() - half.x, m.top()), egui::pos2(m.right() + half.x, m.bottom().max(m.top() + 24.0) + 2.0)).round_ui();
                            let mut p = ui.painter().clone();
                            // (What's in view: in a notebook scrolled past it, nothing —
                            // not the buttons above.)
                            let clip = cell.intersect(view_clip);
                            p.set_clip_rect(clip);
                            if !clip.is_positive() {
                                p.set_opacity(0.0);
                            }
                            if sel_col == Some(c) {
                                p.rect_filled(cell, 0.0, head_sel);
                            }
                            if picked.contains(&c) {
                                p.rect_filled(cell, 0.0, picked_bg);
                            }
                        }
                        // The whole header picks (Ctrl, Shift: several), drags, has
                        // the menu; the sort's square at the right opens under the
                        // mouse into ▲ ▼ (✕ when sorted by it).
                        let full = ui.max_rect();
                        head_rect = full;
                        if want_col == Some(c) {
                            ui.scroll_to_rect(full, None);
                        }
                        let level = sort.iter().position(|s| s.0 == c);
                        let open_id = ui.id().with(("sort-open", c));
                        let open = ui.data(|d| d.get_temp::<bool>(open_id)).unwrap_or(false);
                        let opts: Vec<(&str, Option<bool>)> = if level.is_some() { vec![("▲", Some(true)), ("▼", Some(false)), ("✕", None)] } else { vec![("▲", Some(true)), ("▼", Some(false))] };
                        let side = 16.0;
                        let shut = match level {
                            Some(l) if sort.len() > 1 => format!("{}{}", if sort[l].1 { "▲" } else { "▼" }, l + 1),
                            Some(l) => (if sort[l].1 { "▲" } else { "▼" }).to_string(),
                            None => "△".to_string(),
                        };
                        let small_font = egui::TextStyle::Small.resolve(ui.style());
                        let shut_w = ui.fonts_mut(|f| f.layout_no_wrap(shut.clone(), small_font.clone(), egui::Color32::WHITE).size().x + 8.0).max(side);
                        let w = if open { opts.len() as f32 * side + 2.0 } else { shut_w };
                        let pill = egui::Rect::from_min_size(egui::pos2(full.right() - w - 2.0, full.center().y - side / 2.0), egui::vec2(w, side)).round_ui();
                        // The values' filter, left of it.
                        let fbtn = egui::Rect::from_min_size(egui::pos2(pill.left() - side - 2.0, pill.top()), egui::vec2(side, side)).round_ui();
                        // The name, in what's left of it.
                        let name_rect = egui::Rect::from_min_max(full.min, egui::pos2(fbtn.left() - 2.0, full.max.y));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(name_rect).layout(Layout::left_to_right(Align::Center)), |ui| {
                            ui.add(egui::Label::new(RichText::new(&col.name).strong()).truncate().selectable(false));
                        });
                        // (Over the name; the sort square goes over it in turn.)
                        let r = ui.interact(full, ui.id().with(("head", c)), egui::Sense::click_and_drag());
                        let p = ui.painter();
                        let strong = ui.visuals().strong_text_color();
                        let weak = ui.visuals().weak_text_color();
                        let edge_c = ui.visuals().widgets.noninteractive.bg_stroke.color;
                        let shift_held = ui.input(|i| i.modifiers.shift);
                        let tip_sort = t("Сортировка: ▲ / ▼ — по этой колонке, с Shift — добавить уровнем ниже, ✕ — убрать", "Sort: ▲ / ▼ by this column, with Shift: add as the next level, ✕: drop it");
                        {
                            let now = col_filter.get(&c).cloned().unwrap_or_default();
                            let on = now.active();
                            let fr = ui.interact(fbtn, ui.id().with(("col-filter", c)), egui::Sense::click());
                            let tip = t("Фильтр по значениям колонки", "Filter by the column's values");
                            fr.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("{tip}: {}", col.name)));
                            if on {
                                p.rect_filled(fbtn, 3.0, head_sel);
                            }
                            if fr.hovered() {
                                p.rect_filled(fbtn.shrink(1.0), 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
                            }
                            let tint = if on { ui.visuals().hyperlink_color } else if fr.hovered() { strong } else { weak };
                            match crate::icons::image(crate::icons::Ic::Filter, 12.0, tint) {
                                Some(img) => img.paint_at(ui, egui::Rect::from_center_size(fbtn.center(), egui::vec2(12.0, 12.0))),
                                None => {
                                    p.text(fbtn.center(), egui::Align2::CENTER_CENTER, "⛃", small_font.clone(), tint);
                                }
                            }
                            let fr = fr.on_hover_text(tip);
                            egui::Popup::menu(&fr).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
                                if let Some(f) = values_filter(ui, rows, c, col, &now) {
                                    filter_set = Some((c, f));
                                }
                            });
                        }
                        if open {
                            p.rect(pill, 3.0, head_sel, egui::Stroke::new(1.0, edge_c), egui::StrokeKind::Inside);
                            for (n, (glyph, what)) in opts.iter().enumerate() {
                                let b = egui::Rect::from_min_size(egui::pos2(pill.left() + 1.0 + n as f32 * side, pill.top()), egui::vec2(side, side));
                                let br = ui.interact(b, ui.id().with(("sort-opt", c, n)), egui::Sense::click());
                                let on = matches!((level.map(|l| sort[l].1), what), (Some(x), Some(y)) if x == *y);
                                if br.hovered() {
                                    p.rect_filled(b.shrink(1.0), 2.0, ui.visuals().widgets.hovered.weak_bg_fill);
                                }
                                p.text(b.center(), egui::Align2::CENTER_CENTER, *glyph, small_font.clone(), if on || br.hovered() { strong } else { weak });
                                if br.clicked() {
                                    sort_pick = Some((c, *what, shift_held));
                                }
                                br.on_hover_text(tip_sort);
                            }
                            let still = ui.ctx().pointer_hover_pos().is_some_and(|q| pill.expand(3.0).contains(q));
                            if !still {
                                ui.data_mut(|d| d.insert_temp(open_id, false));
                            }
                        } else {
                            let br = ui.interact(pill, ui.id().with(("sort-shut", c)), egui::Sense::click());
                            p.rect(pill, 3.0, egui::Color32::TRANSPARENT, egui::Stroke::new(1.0, edge_c), egui::StrokeKind::Inside);
                            p.text(pill.center(), egui::Align2::CENTER_CENTER, shut, small_font.clone(), if level.is_some() { strong } else { weak });
                            if br.hovered() {
                                ui.data_mut(|d| d.insert_temp(open_id, true));
                                ui.ctx().request_repaint();
                            }
                            if br.clicked() {
                                sort_click = Some((c, shift_held));
                            }
                        }
                        {
                            {
                                let tip = t("Щелчок — выделить (Ctrl, Shift — несколько), протянуть — выделить подряд, двойной щелчок с зажатием — переставить, правый — меню", "Click: pick (Ctrl, Shift: several), drag: pick a run, double click and hold: move, right click: menu");
                                let r = if col.ty.is_empty() { r.on_hover_text(tip) } else { r.on_hover_text(format!("{}\n{tip}", col.ty)) };
                                // A press right after a click on the same header
                                // arms the move: its drag moves the column; a
                                // plain press's drag picks the headers it runs over.
                                let now = ui.input(|i| i.time);
                                if r.hovered() && ui.input(|i| i.pointer.primary_pressed()) {
                                    let last = ui.data(|d| d.get_temp::<(usize, f64)>(press_id));
                                    let armed = last.is_some_and(|(lc, lt)| lc == c && now - lt < DOUBLE_PRESS);
                                    ui.data_mut(|d| {
                                        d.insert_temp(press_id, (c, now));
                                        d.insert_temp(armed_id, if armed { Some(c) } else { None::<usize> });
                                    });
                                }
                                let armed = ui.data(|d| d.get_temp::<Option<usize>>(armed_id)).flatten() == Some(c);
                                if r.clicked() && !armed {
                                    pick = Some((c, ui.input(|i| i.modifiers)));
                                }
                                if r.dragged() {
                                    if armed {
                                        dragging = Some(k);
                                    } else {
                                        run_from = Some((k, ui.input(|i| i.modifiers)));
                                    }
                                }
                                if r.drag_stopped() && armed {
                                    if let Some(p) = ui.ctx().pointer_interact_pos() {
                                        move_to = Some((vec![c], Dest::Drop(p.x)));
                                    }
                                }
                                r.context_menu(|ui| {
                                    // Every picked column, when this one's among them.
                                    let group: Vec<usize> = if picked.contains(&c) { view.iter().copied().filter(|x| picked.contains(x)).collect() } else { vec![c] };
                                    let many = group.len() > 1;
                                    if many {
                                        ui.label(RichText::new(format!("{} {}", group.len(), t("колонок выделено", "columns picked"))).weak().small());
                                    }
                                    if ui.button(t("Копировать имя", "Copy name")).clicked() {
                                        copy = Some(group.iter().map(|&x| cols[x].name.clone()).collect::<Vec<_>>().join("\t"));
                                        ui.close();
                                    }
                                    if ui.button(if many { t("Копировать колонки", "Copy columns") } else { t("Копировать колонку", "Copy column") }).clicked() {
                                        copy = Some(order.iter().map(|&r| group.iter().map(|&x| tsv_cell(&rows[r][x])).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n"));
                                        ui.close();
                                    }
                                    if ui.button(if many { t("Копировать колонки с заголовками", "Copy columns with headers") } else { t("Копировать колонку с заголовком", "Copy column with header") }).clicked() {
                                        copy = Some(with_head(&cols, &group, rows, &order));
                                        ui.close();
                                    }
                                    ui.separator();
                                    if ui.button(format!("▲ {}", t("Сортировать по возрастанию", "Sort ascending"))).clicked() {
                                        sort_set = Some(group.iter().map(|&x| (x, true)).collect());
                                        ui.close();
                                    }
                                    if ui.button(format!("▼ {}", t("Сортировать по убыванию", "Sort descending"))).clicked() {
                                        sort_set = Some(group.iter().map(|&x| (x, false)).collect());
                                        ui.close();
                                    }
                                    if !sort.is_empty() {
                                        for (asc, label) in [(true, t("Добавить уровень сортировки ▲", "Add a sort level ▲")), (false, t("Добавить уровень сортировки ▼", "Add a sort level ▼"))] {
                                            if ui.button(format!("+ {label}")).clicked() {
                                                let mut s: Vec<(usize, bool)> = sort.iter().copied().filter(|x| !group.contains(&x.0)).collect();
                                                s.extend(group.iter().map(|&x| (x, asc)));
                                                sort_set = Some(s);
                                                ui.close();
                                            }
                                        }
                                        if ui.button(t("Сбросить сортировку", "Clear sorting")).clicked() {
                                            sort_set = Some(Vec::new());
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                    ui.menu_button(format!("Σ {}", t("Итоги", "Totals")), |ui| {
                                        for a in Agg::ALL {
                                            if ui.button(a.name()).clicked() {
                                                agg_set = Some((group.clone(), a));
                                                ui.close();
                                            }
                                        }
                                    });
                                    ui.separator();
                                    let k0 = view.iter().position(|x| group.contains(x)).unwrap_or(0);
                                    let k1 = view.iter().rposition(|x| group.contains(x)).unwrap_or(0);
                                    if ui.add_enabled(k0 > 0, egui::Button::new(format!("⏴ {}", t("Переместить влево", "Move left")))).clicked() {
                                        move_to = Some((group.clone(), Dest::Left));
                                        ui.close();
                                    }
                                    if ui.add_enabled(k1 + 1 < view.len(), egui::Button::new(format!("⏵ {}", t("Переместить вправо", "Move right")))).clicked() {
                                        move_to = Some((group.clone(), Dest::Right));
                                        ui.close();
                                    }
                                    if ui.add_enabled(k0 > 0, egui::Button::new(format!("⏮ {}", t("В начало", "To the start")))).clicked() {
                                        move_to = Some((group.clone(), Dest::At(0)));
                                        ui.close();
                                    }
                                    if ui.add_enabled(k1 + 1 < view.len(), egui::Button::new(format!("⏭ {}", t("В конец", "To the end")))).clicked() {
                                        move_to = Some((group.clone(), Dest::At(usize::MAX)));
                                        ui.close();
                                    }
                                });
                            }
                        }
                    });
                    heads[k] = head_rect;
                }
            })
            .body(|mut body| {
                body_clip = body.ui_mut().clip_rect();
                // Fills stay inside what's in view (not over the header or past
                // the right edge).
                let vp = body_clip.intersect(view_clip);
                body.rows(20.0, order.len(), |mut row| {
                    let ri = order[row.index()];
                    row.set_selected(rows_picked.contains(&ri));
                    row.col(|ui| {
                        pins.push((ri, ui.max_rect().expand2(half).round_ui(), ui.clip_rect()));
                    });
                    for &c in &view {
                        let col = &cols[c];
                        let mut hit = None;
                        row.col(|ui| {
                            // Gapless, like the stripes: halfway into the gaps.
                            // (On whole pixels: at a fractional scale the edges of
                            // neighbours would fall beside one another.)
                            let cell = ui.max_rect().expand2(half).round_to_pixels(ppp);
                            let mut p = ui.painter().clone();
                            let clip = cell.intersect(vp);
                            p.set_clip_rect(clip);
                            if !clip.is_positive() {
                                p.set_opacity(0.0);
                            }
                            let draft = edit.as_ref().and_then(|e| e.drafts.cells.get(&(ri, c))).cloned();
                            let gone = edit.as_ref().is_some_and(|e| e.drafts.gone.contains(&ri));
                            let val = draft.as_ref().map_or_else(|| rows[ri].get(c).and_then(|x| x.as_ref()), |x| x.as_ref());
                            // NULL on a shade of its own; the chosen cell filled.
                            if val.is_none() {
                                p.rect_filled(cell, 0.0, null_bg);
                            }
                            if picked.contains(&c) {
                                p.rect_filled(cell, 0.0, picked_bg);
                            }
                            if sel_row == Some(ri) && !rows_picked.contains(&ri) {
                                p.rect_filled(cell, 0.0, cross_bg);
                            }
                            let focus = sel == Some((ri, c));
                            if focus || cells.contains(&(ri, c)) {
                                p.rect_filled(cell, 0.0, if focus || cells.is_empty() { cell_fill } else { many_fill });
                            }
                            if focus {
                                if clip.is_positive() {
                                    frame = Some((cell, vp));
                                }
                                if kb_row.is_some() {
                                    ui.scroll_to_rect(cell, None);
                                }
                            }
                            if gone || matches!(failed, Some(crate::edit::About::Changed(r) | crate::edit::About::Gone(r)) if r == ri) {
                                p.rect_filled(cell, 0.0, gone_bg);
                            }
                            if draft.is_some() && !gone {
                                p.rect_filled(cell, 0.0, changed_bg);
                            }
                            if let Some(ty) = edit.as_deref_mut().and_then(|e| e.typing.as_mut()).filter(|x| x.at == Place::Old(ri, c) && !x.window) {
                                type_seen = true;
                                typed = crate::edit_ui::type_box(ui, cell, vp, ty);
                                return;
                            }
                            let layout = if col.numeric { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
                            ui.with_layout(layout, |ui| match val {
                                None => {
                                    ui.add(egui::Label::new(RichText::new("NULL").italics().color(null_color).small()).selectable(false));
                                }
                                Some(s) if blob_col[c] && crate::blob::label(s, &col.ty).is_some() => {
                                    // Bytes: what they are, not their hex.
                                    let l = crate::blob::label(s, &col.ty).unwrap_or_default();
                                    let mut text = RichText::new(l).small().italics().color(null_color);
                                    if gone {
                                        text = text.strikethrough();
                                    }
                                    ui.add(egui::Label::new(text).truncate().selectable(false));
                                }
                                Some(s) => {
                                    let one = if s.contains('\n') { s.replace('\n', "⏎") } else { s.clone() };
                                    let mut text = RichText::new(one).monospace();
                                    if gone {
                                        text = text.strikethrough().color(null_color);
                                    }
                                    ui.add(egui::Label::new(text).truncate().selectable(false));
                                }
                            });
                            // The whole cell clicks (over its label). (The cell's own
                            // response won't: egui sets its Ui back to hover-only.)
                            hit = Some(ui.interact(ui.max_rect(), ui.id().with("cell"), egui::Sense::click()));
                        });
                        let Some(resp) = hit else { continue };
                        if resp.hovered() {
                            crate::ui::keep_arrow(&resp.ctx);
                        }
                        if resp.clicked() || resp.secondary_clicked() {
                            keys.clicked = true;
                        }
                        if resp.clicked() {
                            click = Some(((ri, c), resp.ctx.input(|i| i.modifiers)));
                        }
                        if resp.double_clicked() && !resp.ctx.input(|i| i.modifiers.any()) {
                            // Bytes and long texts: the contents' window, not typing.
                            let val = edit.as_ref().and_then(|e| e.drafts.cells.get(&(ri, c))).cloned().unwrap_or_else(|| rows[ri].get(c).cloned().flatten());
                            let can = edit.as_ref().is_some_and(|e| e.open() && e.can(c, false));
                            if blob_col[c] && val.as_deref().map_or(can, |x| crate::blob::bytes(x, &cols[c].ty).is_some()) {
                                crate::blob::ask(&resp.ctx, want(ri, c, val, false));
                            } else if crate::blob::wide_text(&cols[c].ty, val.as_deref()) && (val.is_some() || can) {
                                crate::blob::ask(&resp.ctx, want(ri, c, val, true));
                            } else {
                                todo.push(Do::Start(Place::Old(ri, c), None, false));
                            }
                        }
                        // A drag takes every cell from where it began.
                        if resp.is_pointer_button_down_on() && resp.ctx.input(|i| i.pointer.primary_pressed()) {
                            resp.ctx.data_mut(|d| d.insert_temp(drag_id, (ri, c)));
                        }
                        if drag_from.is_some_and(|f| f != (ri, c) || !cells.is_empty()) && resp.ctx.input(|i| i.pointer.is_decidedly_dragging()) && resp.ctx.pointer_interact_pos().is_some_and(|q| resp.rect.expand2(half).contains(q) && vp.contains(q)) {
                            drag_to = Some((ri, c));
                        }
                        crate::nav::menu(&resp, keys.menu && sel == Some((ri, c)), |ui| {
                            let val = match edit.as_ref().and_then(|e| e.drafts.cells.get(&(ri, c))) {
                                Some(x) => x.clone(),
                                None => rows[ri].get(c).cloned().flatten(),
                            };
                            if cells.len() > 1 && cells.contains(&(ri, c)) {
                                if ui.button(format!("{} ({})", t("Копировать выделенные ячейки", "Copy the picked cells"), cells.len())).clicked() {
                                    copy_cells = Some(false);
                                    ui.close();
                                }
                                if ui.button(t("Копировать выделенные с заголовками", "Copy the picked with headers")).clicked() {
                                    copy_cells = Some(true);
                                    ui.close();
                                }
                                ui.separator();
                            }
                            let can = edit.as_ref().is_some_and(|e| e.open() && e.can(c, false));
                            if blob_col[c] && val.as_deref().map_or(can, |x| crate::blob::bytes(x, &cols[c].ty).is_some()) {
                                if ui.button(t("Посмотреть содержимое…", "Look at the contents…")).clicked() {
                                    crate::blob::ask(ui.ctx(), want(ri, c, val.clone(), false));
                                    ui.close();
                                }
                            } else if val.is_some() || can {
                                if ui.button(t("Открыть в окне…", "Open in a window…")).on_hover_text(t("Текст целиком, с подсветкой JSON, XML и SQL", "The whole text, JSON, XML and SQL coloured")).clicked() {
                                    crate::blob::ask(ui.ctx(), want(ri, c, val.clone(), true));
                                    ui.close();
                                }
                            }
                            if ui.button(t("Копировать значение", "Copy value")).clicked() {
                                copy = Some(val.clone().unwrap_or_default());
                                ui.close();
                            }
                            if ui.button(t("Копировать строку", "Copy row")).clicked() {
                                copy_rows = Some(vec![ri]);
                                ui.close();
                            }
                            if ui.button(t("Копировать строку как JSON", "Copy row as JSON")).clicked() {
                                let m: serde_json::Map<String, serde_json::Value> = view.iter().map(|&x| (cols[x].name.clone(), rows[ri][x].clone().map_or(serde_json::Value::Null, serde_json::Value::String))).collect();
                                copy = Some(serde_json::to_string_pretty(&m).unwrap_or_default());
                                ui.close();
                            }
                            if let Some(v) = &val {
                                if ui.button(t("Фильтр по значению", "Filter by value")).clicked() {
                                    filter_to = Some(v.clone());
                                    ui.close();
                                }
                            }
                            if let Some(e) = edit.as_ref().filter(|e| e.open()) {
                                ui.separator();
                                let can = e.can(c, false) && !e.drafts.gone.contains(&ri);
                                let why = e.why_not(c, false);
                                let at = Place::Old(ri, c);
                                for (label, what) in [
                                    (t("Изменить", "Edit"), Do::Start(at, None, false)),
                                    (t("Изменить в окне…", "Edit in a window…"), Do::Start(at, None, true)),
                                    (t("Сделать NULL", "Make it NULL"), Do::Set(at, None)),
                                    (t("Сделать пустой строкой", "Make it an empty string"), Do::Set(at, Some(String::new()))),
                                ] {
                                    if ui.add_enabled(can, egui::Button::new(label)).on_disabled_hover_text(&why).clicked() {
                                        todo.push(what);
                                        ui.close();
                                    }
                                }
                                if e.drafts.cells.contains_key(&(ri, c)) && ui.button(t("Вернуть как было", "Put back as it was")).clicked() {
                                    todo.push(Do::Revert(ri, c));
                                    ui.close();
                                }
                                if ui.button(t("Вставить сюда", "Paste here")).clicked() {
                                    click = Some(((ri, c), egui::Modifiers::NONE));
                                    todo.push(Do::AskPaste);
                                    ui.close();
                                }
                                ui.separator();
                                if e.fit.as_ref().is_some_and(|f| f.insert) && ui.button(format!("➕ {}", t("Новая строка из этой", "New row from this one"))).clicked() {
                                    todo.push(Do::Duplicate(vec![ri]));
                                    ui.close();
                                }
                                let gone = e.drafts.gone.contains(&ri);
                                if e.fit.as_ref().is_some_and(|f| f.delete) && ui.button(format!("➖ {}", if gone { t("Не удалять строку", "Don't delete the row") } else { t("Удалить строку", "Delete the row") })).clicked() {
                                    click = Some(((ri, c), egui::Modifiers::NONE));
                                    todo.push(Do::Gone);
                                    ui.close();
                                }
                            }
                        });
                    }
                });
            });
            // The focused cell's frame, whole, over its neighbours.
            if let Some((cell, clip)) = frame {
                let p = ui.painter().with_clip_rect(clip);
                let w = (1.0 * ppp).round().max(1.0) / ppp;
                let c = if keys.on { frame_on } else { frame_off };
                for (a, b) in [(cell.min, egui::pos2(cell.right(), cell.top() + w)), (egui::pos2(cell.left(), cell.bottom() - w), cell.max), (cell.min, egui::pos2(cell.left() + w, cell.bottom())), (egui::pos2(cell.right() - w, cell.top()), cell.max)] {
                    p.rect_filled(egui::Rect::from_min_max(a, b), 0.0, c);
                }
            }
            // The numbers, pinned at the left edge of what's in view.
            let shift = |r: egui::Rect| r.translate(egui::vec2((view_clip.left() - r.left()).max(0.0), 0.0));
            if hash_head.is_positive() {
                let r = shift(hash_head);
                let mut clip = view_clip.intersect(r);
                clip.min.y = clip.min.y.max(hash_head.top() + half.y);
                let mut p = ui.painter().with_clip_rect(clip);
                if !clip.is_positive() {
                    p.set_opacity(0.0);
                }
                p.rect_filled(r, 0.0, head_bg);
                let all = !order.is_empty() && rows_picked.len() == order.len() && picked.len() == view.len();
                let hit = ui.interact(clip, ui.id().with(("hash-head", tab, i)), egui::Sense::click());
                if all {
                    p.rect_filled(r, 0.0, sel_fill);
                } else if hit.hovered() {
                    p.rect_filled(r, 0.0, picked_bg);
                }
                p.text(r.center(), egui::Align2::CENTER_CENTER, "#", small.clone(), if all || hit.hovered() { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() });
                p.vline(r.right() - 0.5, r.y_range(), egui::Stroke::new(1.0, edge));
                let hit = hit.on_hover_text(t("Щелчок — выделить всю таблицу, правый — меню", "Click: pick the whole table; right click: menu"));
                if hit.clicked() {
                    pick_all = true;
                }
                hit.context_menu(|ui| {
                    if ui.button(t("Выделить всё", "Pick everything")).clicked() {
                        pick_all = true;
                        ui.close();
                    }
                    if ui.button(t("Копировать всё", "Copy all")).clicked() {
                        copy = Some(order.iter().map(|&r| view.iter().map(|&x| tsv_cell(&rows[r][x])).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n"));
                        ui.close();
                    }
                    if ui.button(t("Копировать всё с заголовками", "Copy all with headers")).clicked() {
                        copy = Some(with_head(&cols, &view, rows, &order));
                        ui.close();
                    }
                });
            }
            for (ri, cell, _) in pins {
                let r = shift(cell);
                // (Only the body's top and bottom: sideways it's the view.)
                let rows_clip = egui::Rect::from_x_y_ranges(view_clip.x_range(), body_clip.y_range());
                let shown = r.intersect(rows_clip).intersect(view_clip);
                if !shown.is_positive() {
                    continue;
                }
                let p = ui.painter().with_clip_rect(shown);
                let picked_row = rows_picked.contains(&ri);
                let fill = if picked_row { sel_fill } else if sel_row == Some(ri) { head_sel } else { head_bg };
                p.rect_filled(r, 0.0, fill);
                if let Some(e) = &edit {
                    if e.drafts.gone.contains(&ri) {
                        p.rect_filled(r, 0.0, gone_bg);
                    } else if e.drafts.cells.range((ri, 0)..(ri + 1, 0)).next().is_some() {
                        p.rect_filled(r, 0.0, changed_bg);
                    }
                }
                let color = if picked_row || sel_row == Some(ri) { ui.visuals().strong_text_color() } else { ui.visuals().weak_text_color() };
                p.text(egui::pos2(r.right() - 4.0, r.center().y), egui::Align2::RIGHT_CENTER, (ri + 1).to_string(), small.clone(), color);
                p.vline(r.right() - 0.5, r.y_range(), egui::Stroke::new(1.0, edge));
                let num = ui.interact(shown, ui.id().with(("row-num", tab, i, ri)), egui::Sense::click());
                if num.hovered() && !picked_row {
                    p.rect_filled(r, 0.0, picked_bg);
                }
                let num = num.on_hover_text(t("Щелчок — выделить строку (Ctrl, Shift — несколько)", "Click: pick the row (Ctrl, Shift: several)"));
                if num.clicked() {
                    row_click = Some((ri, num.ctx.input(|i| i.modifiers)));
                }
                num.context_menu(|ui| {
                    let these: Vec<usize> = if rows_picked.contains(&ri) { order.iter().copied().filter(|r| rows_picked.contains(r)).collect() } else { vec![ri] };
                    if ui.button(if these.len() > 1 { t("Копировать строки", "Copy rows") } else { t("Копировать строку", "Copy row") }).clicked() {
                        copy_rows = Some(these.clone());
                        ui.close();
                    }
                    if ui.button(t("Копировать как JSON", "Copy as JSON")).clicked() {
                        let arr: Vec<serde_json::Value> = these.iter().map(|&r| serde_json::Value::Object(view.iter().map(|&x| (cols[x].name.clone(), rows[r][x].clone().map_or(serde_json::Value::Null, serde_json::Value::String))).collect())).collect();
                        copy = Some(serde_json::to_string_pretty(&arr).unwrap_or_default());
                        ui.close();
                    }
                    if edit.as_ref().is_some_and(|e| e.open() && e.fit.as_ref().is_some_and(|f| f.insert)) && ui.button(format!("➕ {}", if these.len() > 1 { t("Новые строки из этих", "New rows from these") } else { t("Новая строка из этой", "New row from this one") })).clicked() {
                        todo.push(Do::Duplicate(these.clone()));
                        ui.close();
                    }
                });
            }
            });
            });
        })
        .response
        .rect;
    // Totals: a last row of the table's own, pinned at its bottom as the
    // header is at its top.
    let body_rect = table_rect;
    let table_rect = if v.totals.is_empty() {
        table_rect
    } else {
        let strip = egui::Rect::from_min_size(table_rect.left_bottom(), egui::vec2(table_rect.width(), footer_h));
        ui.allocate_rect(strip, egui::Sense::hover());
        table_rect.union(strip)
    };
    if !v.totals.is_empty() {
        let strip = egui::Rect::from_min_max(body_rect.left_bottom(), table_rect.right_bottom());
        let p = ui.painter_at(strip);
        p.rect_filled(strip, 0.0, head_bg);
        let mut drop: Option<Option<usize>> = None;
        for (k, &c) in view.iter().enumerate() {
            let head = heads[k];
            if !head.is_positive() {
                continue;
            }
            let cell = egui::Rect::from_min_max(egui::pos2(head.left() - half.x, strip.top()), egui::pos2(head.right() + half.x, strip.bottom())).round_to_pixels(ppp);
            let room = cell.intersect(strip).with_min_x(cell.left().max(strip.left() + hash_head.width()));
            if !room.is_positive() {
                continue;
            }
            let p = p.with_clip_rect(room);
            let chosen = v.total_sel == Some(c) && v.sel.is_none() && v.cells.is_empty();
            if sel_col == Some(c) {
                p.rect_filled(cell, 0.0, head_sel);
            }
            if chosen {
                p.rect_filled(cell, 0.0, cell_fill);
            }
            let total = v.totals.get(&c).cloned();
            let r = ui.interact(room, ui.id().with(("total", tab, i, c)), egui::Sense::click());
            if let Some((_, val)) = &total {
                r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, format!("Σ {val}")));
            }
            if r.hovered() && total.is_some() {
                p.rect_filled(cell, 0.0, ui.visuals().widgets.hovered.weak_bg_fill);
            }
            let strong = ui.visuals().strong_text_color();
            if let Some((a, val)) = &total {
                // What it is, small; the value as the column's own.
                let m = p.layout_no_wrap(a.mark().to_string(), small.clone(), ui.visuals().weak_text_color());
                let g = p.layout_no_wrap(val.clone(), font.clone(), strong);
                let w = m.size().x + 5.0 + g.size().x;
                let x = if cols[c].numeric { (head.right() - w).max(head.left()) } else { head.left() };
                let (mx, my, gy) = (m.size().x, cell.center().y - m.size().y / 2.0, cell.center().y - g.size().y / 2.0);
                p.galley(egui::pos2(x, my), m, strong);
                p.galley(egui::pos2(x + mx + 5.0, gy), g, strong);
            }
            let r = match &total {
                Some((a, _)) => r.on_hover_text(format!("{} · {}\n{}", a.name(), cols[c].name, t("Щелчок — копировать, правый — другой итог или убрать", "Click: copy; right click: another total or remove"))),
                None => r,
            };
            if let (true, Some((_, val))) = (r.clicked(), &total) {
                // Shown whole over the table, as a cell is (and copied).
                copy = Some(val.clone());
                keys.clicked = true;
                v.sel = None;
                v.cells.clear();
                v.picked.clear();
                v.rows_picked.clear();
                v.total_sel = Some(c);
            }
            if chosen {
                p.rect_stroke(cell.shrink(0.5), 0.0, egui::Stroke::new(1.0, frame_off), egui::StrokeKind::Inside);
            }
            r.context_menu(|ui| {
                for b in Agg::ALL {
                    if ui.button(b.name()).clicked() {
                        agg_set = Some((vec![c], b));
                        ui.close();
                    }
                }
                ui.separator();
                if total.is_some() && ui.button(t("Убрать итог", "Remove the total")).clicked() {
                    drop = Some(Some(c));
                    ui.close();
                }
                if ui.button(t("Убрать все итоги", "Remove all totals")).clicked() {
                    drop = Some(None);
                    ui.close();
                }
            });
        }
        // Its sign, in the numbers' column.
        let sign = egui::Rect::from_min_size(strip.min, egui::vec2(hash_head.width(), strip.height()));
        p.rect_filled(sign, 0.0, head_bg);
        p.text(sign.center(), egui::Align2::CENTER_CENTER, "Σ", small.clone(), ui.visuals().strong_text_color());
        p.vline(sign.right() - 0.5, sign.y_range(), egui::Stroke::new(1.0, edge));
        match drop {
            Some(None) => v.totals.clear(),
            Some(Some(c)) => {
                v.totals.remove(&c);
            }
            None => {}
        }
    }
    // The header on a colour of its own; the table's corners rounded (the
    // rows' stripes cut by the panel's colour), a thin edge round it.
    {
        let bottom = heads.iter().filter(|r| r.is_positive()).map(|r| r.bottom()).fold(table_rect.top() + 24.0, f32::max);
        let head = egui::Rect::from_min_max(table_rect.min, egui::pos2(table_rect.right(), bottom + 2.0));
        let r = 6u8;
        ui.painter().set(back, egui::Shape::rect_filled(head, egui::CornerRadius { nw: r, ne: r, sw: 0, se: 0 }, head_bg));
        let p = ui.painter();
        corners(p, table_rect, r as f32, ui.visuals().panel_fill);
        let edge = ui.visuals().widgets.noninteractive.bg_stroke.color;
        for _ in 0..2 {
            p.rect_stroke(table_rect.shrink(0.5), r, egui::Stroke::new(1.0, edge), egui::StrokeKind::Middle);
        }
        p.hline(head.x_range().shrink(0.5), head.bottom(), egui::Stroke::new(1.0, edge));
        if body_rect.bottom() < table_rect.bottom() {
            p.hline(head.x_range().shrink(0.5), body_rect.bottom(), egui::Stroke::new(1.0, edge));
        }
    }
    if need_bar && hash_head.is_positive() && body_clip.height() > 0.0 {
        let view_h = body_clip.height().max(1.0);
        let track = egui::Rect::from_min_max(egui::pos2(table_rect.right() + 3.0, hash_head.bottom() + 2.0), egui::pos2(table_rect.right() + bar_room - 1.0, body_rect.bottom() - 2.0));
        if let Some(mut st) = egui::scroll_area::State::load(&ctx, body_scroll_id) {
            let max = (content_h - view_h).max(1.0);
            let handle_h = (track.height() * view_h / content_h).clamp(20.0_f32.min(track.height()), track.height());
            let room = (track.height() - handle_h).max(1.0);
            let at = |o: f32| egui::Rect::from_min_size(egui::pos2(track.left(), track.top() + (o / max).clamp(0.0, 1.0) * room), egui::vec2(track.width(), handle_h));
            let id = ui.id().with(("res-vbar", tab, i));
            let r = ui.interact(track, id, egui::Sense::click_and_drag());
            let grab_id = id.with("grab");
            if let Some(p) = r.interact_pointer_pos() {
                if r.drag_started() || r.clicked() || r.is_pointer_button_down_on() && ui.data(|d| d.get_temp::<f32>(grab_id)).is_none() {
                    let h = at(st.offset.y);
                    let grab = if h.contains(p) { p.y - h.top() } else { handle_h / 2.0 };
                    ui.data_mut(|d| d.insert_temp(grab_id, grab));
                }
                let grab = ui.data(|d| d.get_temp::<f32>(grab_id)).unwrap_or(handle_h / 2.0);
                let f = (p.y - grab - track.top()) / room;
                // (At the very end: past it, the scroll area stops at its true end.)
                st.offset.y = if f >= 1.0 { content_h } else { (f * max).clamp(0.0, max) };
                st.store(&ctx, body_scroll_id);
                ctx.request_repaint();
            } else {
                ui.data_mut(|d| d.remove_temp::<f32>(grab_id));
            }
            // (As egui's own bars are styled.)
            let sc = ui.spacing().scroll;
            let over = ui.ctx().pointer_hover_pos().is_some_and(|q| table_rect.union(track).contains(q));
            let (bg, handle) = if r.dragged() || r.hovered() {
                (sc.interact_background_opacity, sc.interact_handle_opacity)
            } else if over {
                (sc.active_background_opacity, sc.active_handle_opacity)
            } else {
                (sc.dormant_background_opacity, sc.dormant_handle_opacity)
            };
            // Thin at rest, its full width under the pointer (at the right).
            let k = ctx.animate_bool_responsive(id.with("wide"), r.hovered() || r.dragged());
            let w = egui::lerp(crate::ui::SCROLL_THIN..=track.width(), k);
            let thin = |x: egui::Rect| egui::Rect::from_min_max(egui::pos2(x.right() - w, x.top()), x.max);
            let p = ui.painter();
            let rad = (w / 2.0) as u8;
            p.rect_filled(thin(track), rad, ui.visuals().widgets.inactive.fg_stroke.color.gamma_multiply(bg * 0.4));
            p.rect_filled(thin(at(st.offset.y)), rad, ui.visuals().widgets.inactive.fg_stroke.color.gamma_multiply(handle));
        }
    }
    // A header being dragged: where it would land.
    if let (Some(k), Some(p)) = (dragging, ctx.pointer_interact_pos()) {
        let to = slot(&heads, p.x);
        if to != k && to != k + 1 {
            let x = heads.get(to).map_or_else(|| heads.last().map_or(p.x, |r| r.right()), |r| r.left());
            ui.painter().line_segment([egui::pos2(x, table_rect.top()), egui::pos2(x, table_rect.bottom())], egui::Stroke::new(2.0, sel_bg));
        }
    }
    // The new rows, in a table like this one under it.
    if let Some(e) = edit.as_deref_mut().filter(|e| !e.drafts.new.is_empty()) {
        let look = NewLook { head_bg, sel_fill, cell_fill, edge, frame: if keys.on { frame_on } else { frame_off }, changed: crate::edit_ui::changed_bg(dark), bad: gone_bg, null_bg, small: small.clone(), num_w: hash_head.width(), heads: &heads, width: table_rect.width(), rows: new_shown, failed };
        let (clicked, t2) = new_table(ui, (tab, i), e, &view, &cols, &look, &mut todo, &mut type_seen);
        keys.clicked |= clicked;
        typed = typed.or(t2);
    }
    if let Some((c, shift)) = sort_click {
        let at = v.sort.iter().position(|s| s.0 == c);
        if shift {
            // Another level; or this level turned around, then dropped.
            match at {
                Some(l) if v.sort[l].1 => v.sort[l].1 = false,
                Some(l) => {
                    v.sort.remove(l);
                }
                None => v.sort.push((c, true)),
            }
        } else {
            v.sort = match at.map(|l| v.sort[l].1) {
                Some(true) if v.sort.len() == 1 => vec![(c, false)],
                Some(false) if v.sort.len() == 1 => Vec::new(),
                _ => vec![(c, true)],
            };
        }
        reorder(v);
    }
    if let Some((c, dir, shift)) = sort_pick {
        let at = v.sort.iter().position(|s| s.0 == c);
        match (dir, at) {
            (None, Some(l)) => {
                v.sort.remove(l);
            }
            (None, None) => {}
            (Some(asc), Some(l)) if shift || v.sort.len() > 1 => v.sort[l].1 = asc,
            (Some(asc), None) if shift => v.sort.push((c, asc)),
            (Some(asc), _) => v.sort = vec![(c, asc)],
        }
        reorder(v);
    }
    if let Some(s) = sort_set {
        v.sort = s;
        reorder(v);
    }
    if let Some((c, m)) = pick {
        pick_column(v, c, m);
    }
    if let (Some((k0, m)), Some(p)) = (run_from, ctx.pointer_interact_pos()) {
        // The header under the pointer (past either end: the end one).
        let shown: Vec<(usize, &egui::Rect)> = heads.iter().enumerate().filter(|(_, r)| r.is_positive()).collect();
        let k1 = shown.iter().find(|(_, r)| p.x < r.right()).or(shown.last()).map_or(k0, |(k, _)| *k);
        let run: std::collections::BTreeSet<usize> = v.cols[k0.min(k1)..=k0.max(k1).min(v.cols.len() - 1)].iter().copied().collect();
        // (With Ctrl: added to what was picked when the drag began.)
        let base_id = ui.id().with(("head-run-base", tab, i));
        if m.command || m.ctrl {
            let base = ui.data(|d| d.get_temp::<std::collections::BTreeSet<usize>>(base_id)).unwrap_or_else(|| {
                let b = v.picked.iter().copied().collect::<std::collections::BTreeSet<usize>>();
                ui.data_mut(|d| d.insert_temp(base_id, b.clone()));
                b
            });
            v.picked = base.union(&run).copied().collect();
        } else {
            v.picked = run.into_iter().collect();
        }
    } else {
        ui.data_mut(|d| d.remove_temp::<std::collections::BTreeSet<usize>>(ui.id().with(("head-run-base", tab, i))));
    }
    if pick_all {
        let all = !v.order.is_empty() && v.rows_picked.len() == v.order.len() && v.picked.len() == v.cols.len();
        if all {
            v.picked.clear();
            v.rows_picked.clear();
        } else {
            v.picked = v.cols.iter().copied().collect();
            v.rows_picked = v.order.iter().copied().collect();
        }
    }
    if row_click.is_some() || pick.is_some() || click.is_some() {
        if let Some(e) = edit.as_deref_mut() {
            e.at_new = None;
        }
    }
    if let Some((at, m)) = click {
        pick_cell(v, at, m);
    }
    if let (Some(from), Some(to)) = (drag_from, drag_to) {
        if from != to || !v.cells.is_empty() {
            v.anchor = Some(from);
            pick_to(v, to, false);
            v.picked.clear();
            v.rows_picked.clear();
        }
    }
    if ctx.input(|i| !i.pointer.primary_down()) {
        ctx.data_mut(|d| d.remove_temp::<(usize, usize)>(drag_id));
    }
    if row_click.is_some() {
        v.cells.clear();
    }
    if let Some((r, m)) = row_click {
        if m.command || m.ctrl {
            if !v.rows_picked.remove(&r) {
                v.rows_picked.insert(r);
            }
        } else if m.shift && !v.rows_picked.is_empty() {
            let pos = |x: usize| v.order.iter().position(|&y| y == x).unwrap_or(0);
            let first = v.rows_picked.iter().map(|&x| pos(x)).min().unwrap_or(0);
            let (a, b) = (first.min(pos(r)), first.max(pos(r)));
            v.rows_picked = v.order[a..=b].iter().copied().collect();
        } else if v.rows_picked.len() == 1 && v.rows_picked.contains(&r) {
            v.rows_picked.clear();
        } else {
            v.rows_picked = [r].into();
        }
    }
    if let Some((group, a)) = agg_set {
        for c in group {
            set_total(v, c, a);
        }
    }
    let mut moved = false;
    if let Some((mut group, place)) = move_to {
        let to = match place {
            Dest::Drop(x) => {
                // The picked ones go along when the dragged one's among them.
                if v.picked.contains(&group[0]) {
                    group = v.cols.iter().copied().filter(|x| v.picked.contains(x)).collect();
                }
                slot(&heads, x)
            }
            Dest::Left => v.cols.iter().position(|x| group.contains(x)).unwrap_or(0).saturating_sub(1),
            Dest::Right => v.cols.iter().rposition(|x| group.contains(x)).map_or(0, |k| k + 2),
            Dest::At(k) => k,
        };
        moved = move_cols(&mut v.cols, &group, to);
    }
    if let Some(f) = filter_to {
        v.filter = f;
        reorder(v);
    }
    if let Some((c, f)) = filter_set {
        if f.active() {
            v.col_filter.insert(c, f);
        } else {
            v.col_filter.remove(&c);
        }
        reorder(v);
    }
    v.edit = edit;
    // Typing's end: taken (or not), the focus moved on.
    let name = v.edit.as_ref().and_then(|e| e.typing.as_ref()).filter(|x| x.window).map(|x| match x.at {
        Place::Old(_, c) | Place::New(_, c) => cols[c].name.clone(),
    });
    if let Some(name) = name {
        type_seen = true;
        if let Some(ty) = v.edit.as_deref_mut().and_then(|e| e.typing.as_mut()) {
            typed = crate::edit_ui::type_window(&ctx, &name, ty);
        }
    }
    if v.edit.as_ref().is_some_and(|e| e.typing.is_some()) && !type_seen && typed.is_none() {
        // (Scrolled out of sight.)
        crate::edit_ui::take(v);
    }
    match typed {
        Some(None) => {
            if let Some(e) = v.edit.as_deref_mut() {
                e.typing = None;
            }
        }
        Some(Some(go)) => {
            let at = v.edit.as_ref().and_then(|e| e.typing.as_ref()).map(|x| x.at);
            crate::edit_ui::take(v);
            move_on(v, at, go);
        }
        None => {}
    }
    for d in todo {
        match d {
            Do::Start(at, text, window) => {
                crate::edit_ui::take(v);
                if let Err(m) = crate::edit_ui::start(v, at, text, window) {
                    keys.say = Some(m);
                }
                ctx.request_repaint();
            }
            Do::Set(at, val) => crate::edit_ui::set(v, at, val),
            Do::Unset(k, c) => {
                if let Some(e) = v.edit.as_deref_mut().filter(|e| e.open() && k < e.drafts.new.len()) {
                    e.keep();
                    e.drafts.new[k][c] = New::Unset;
                }
            }
            Do::Revert(r, c) => {
                if let Some(e) = v.edit.as_deref_mut().filter(|e| e.open()) {
                    e.keep();
                    e.drafts.cells.remove(&(r, c));
                }
            }
            Do::Gone => crate::edit_ui::toggle_gone(v),
            Do::Duplicate(rs) => crate::edit_ui::duplicate(v, &rs),
            Do::Paste(text) => {
                let clip = ctx.data(|d| d.get_temp::<std::sync::Arc<crate::edit_ui::Clip>>(crate::edit_ui::clip_id()));
                crate::edit_ui::paste(v, &text, clip.as_deref());
            }
            Do::AskPaste => ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste),
            Do::Undo => {
                if let Some(e) = v.edit.as_deref_mut().filter(|e| e.open()) {
                    e.back();
                }
            }
        }
    }
    if let Some(s) = copy {
        ctx.copy_text(s);
    }
    let whole = |v: &ResultView, rs: &[usize]| rs.iter().map(|&r| v.cols.iter().map(|&c| crate::edit_ui::shown(v, r, c)).collect()).collect::<Vec<Vec<_>>>();
    if let Some(rs) = copy_rows {
        crate::edit_ui::copy(&ctx, whole(v, &rs));
    }
    if let Some(heads) = copy_cells {
        let (cs, grid) = picked_grid(v);
        if heads {
            let mut s = cs.iter().map(|&c| cols[c].name.clone()).collect::<Vec<_>>().join("\t");
            for r in &grid {
                s.push('\n');
                s += &r.iter().map(tsv_cell).collect::<Vec<_>>().join("\t");
            }
            ctx.copy_text(s);
        } else {
            crate::edit_ui::copy(&ctx, grid);
        }
    }
    // Ctrl+C (when no text field has focus): the picked rows, columns,
    // cells, else the chosen cell.
    let busy = ctx.memory(|m| m.focused().is_some());
    if !busy && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Copy))) {
        let new = v.edit.as_ref().and_then(|e| Some((e, e.at_new?))).and_then(|(e, (k, c))| Some(match e.drafts.new.get(k)?.get(*v.cols.get(c)?)? {
            New::Text(s) => Some(s.clone()),
            _ => None,
        }));
        if let Some(x) = new {
            crate::edit_ui::copy(&ctx, vec![vec![x]]);
        } else if !v.rows_picked.is_empty() {
            let rs: Vec<usize> = v.order.iter().copied().filter(|r| v.rows_picked.contains(r)).collect();
            crate::edit_ui::copy(&ctx, whole(v, &rs));
        } else if !v.picked.is_empty() {
            let group: Vec<usize> = v.cols.iter().copied().filter(|x| v.picked.contains(x)).collect();
            ctx.copy_text(v.order.iter().map(|&r| group.iter().map(|&x| tsv_cell(&v.table.rows[r][x])).collect::<Vec<_>>().join("\t")).collect::<Vec<_>>().join("\n"));
        } else if v.cells.len() > 1 {
            crate::edit_ui::copy(&ctx, picked_grid(v).1);
        } else if let Some((r, c)) = v.sel.filter(|s| s.0 < v.table.rows.len()) {
            crate::edit_ui::copy(&ctx, vec![vec![crate::edit_ui::shown(v, r, c)]]);
        }
    }
    keys.moved = moved;
    keys
}

/// The keys that change the rows: typing, F2, Enter begin a cell's edit,
/// Delete makes it NULL, Insert adds a row, Ctrl+V pastes, Ctrl+Z undoes.
fn edit_keys(ctx: &egui::Context, v: &ResultView, keys: &mut Keys, todo: &mut Vec<Do>) {
    use egui::{Event, Key, Modifiers as M};
    let Some(e) = v.edit.as_deref() else { return };
    let at = match e.at_new {
        Some((k, c)) => v.cols.get(c).map(|&c| Place::New(k, c)),
        None => v.sel.map(|(r, c)| Place::Old(r, c)),
    };
    ctx.input_mut(|i| {
        if i.consume_key(M::COMMAND, Key::Z) {
            todo.push(Do::Undo);
        }
        if i.consume_key(M::NONE, Key::Insert) {
            keys.add = true;
        }
        let Some(at) = at else { return };
        if i.consume_key(M::NONE, Key::F2) || !i.modifiers.any() && i.consume_key(M::NONE, Key::Enter) {
            todo.push(Do::Start(at, None, false));
        }
        if i.consume_key(M::NONE, Key::Delete) || i.consume_key(M::NONE, Key::Backspace) {
            match at {
                Place::New(k, c) => todo.push(Do::Unset(k, c)),
                Place::Old(..) if v.cells.len() > 1 => todo.extend(v.cells.iter().map(|&(r, c)| Do::Set(Place::Old(r, c), None))),
                _ => todo.push(Do::Set(at, None)),
            }
        }
        i.events.retain(|ev| match ev {
            Event::Paste(s) => {
                todo.push(Do::Paste(s.clone()));
                false
            }
            Event::Text(s) if !s.chars().all(char::is_control) => {
                match todo.last_mut() {
                    Some(Do::Start(_, Some(had), _)) => had.push_str(s),
                    _ => todo.push(Do::Start(at, Some(s.clone()), false)),
                }
                false
            }
            _ => true,
        });
    });
}

/// The arrows in the new rows (↑ from the first: back to the table).
fn new_row_keys(ctx: &egui::Context, v: &mut ResultView, want: &mut Option<usize>) {
    use egui::{Key, Modifiers as M};
    let cols = v.cols.len();
    let Some(e) = v.edit.as_deref_mut() else { return };
    let (Some((mut k, mut c)), n) = (e.at_new, e.drafts.new.len()) else { return };
    if n == 0 {
        e.at_new = None;
        return;
    }
    let mut up = false;
    ctx.input_mut(|i| {
        if i.consume_key(M::NONE, Key::ArrowUp) {
            up = k == 0;
            k = k.saturating_sub(1);
        } else if i.consume_key(M::NONE, Key::ArrowDown) {
            k = (k + 1).min(n - 1);
        } else if i.consume_key(M::SHIFT, Key::Tab) || i.consume_key(M::NONE, Key::ArrowLeft) {
            c = c.saturating_sub(1);
        } else if i.consume_key(M::NONE, Key::Tab) || i.consume_key(M::NONE, Key::ArrowRight) {
            c = (c + 1).min(cols - 1);
        } else if i.consume_key(M::NONE, Key::Home) {
            c = 0;
        } else if i.consume_key(M::NONE, Key::End) {
            c = cols - 1;
        }
    });
    if up && !v.order.is_empty() {
        e.at_new = None;
        let to = (v.order[v.order.len() - 1], v.cols[c]);
        pick_cell(v, to, M::NONE);
        v.reveal = true;
    } else if e.at_new != Some((k, c)) {
        e.at_new = Some((k, c));
        *want = v.cols.get(c).copied();
    }
}

/// The focus moves on from the cell typed in.
fn move_on(v: &mut ResultView, at: Option<Place>, go: crate::edit_ui::Go) {
    use crate::edit_ui::Go;
    if go == Go::Stay {
        return;
    }
    let side = |c: usize, n: usize| match go {
        Go::Right => (c + 1).min(n - 1),
        Go::Left => c.saturating_sub(1),
        _ => c,
    };
    let (nr, nc) = (v.order.len(), v.cols.len());
    match at {
        Some(Place::Old(r, c)) => {
            if let Some((r, c)) = v.order.iter().position(|x| *x == r).zip(v.cols.iter().position(|x| *x == c)) {
                let r = if go == Go::Down { (r + 1).min(nr - 1) } else { r };
                let to = (v.order[r], v.cols[side(c, nc)]);
                pick_cell(v, to, egui::Modifiers::NONE);
            }
        }
        Some(Place::New(k, c)) => {
            if let (Some(c), Some(e)) = (v.cols.iter().position(|x| *x == c), v.edit.as_deref_mut()) {
                let k = if go == Go::Down { (k + 1).min(e.drafts.new.len().saturating_sub(1)) } else { k };
                e.at_new = Some((k, side(c, nc)));
            }
        }
        None => {}
    }
    v.reveal = true;
}

/// How the new rows' table looks: after the one above it.
struct NewLook<'a> {
    head_bg: Color32,
    sel_fill: Color32,
    cell_fill: Color32,
    edge: Color32,
    frame: Color32,
    changed: Color32,
    bad: Color32,
    null_bg: Color32,
    small: egui::FontId,
    num_w: f32,
    heads: &'a [egui::Rect],
    width: f32,
    rows: usize,
    failed: Option<crate::edit::About>,
}

/// The new rows, each under the columns of the table above (they scroll
/// sideways together). Back: clicked; typing's end.
#[allow(clippy::too_many_arguments)]
fn new_table(ui: &mut egui::Ui, id: (&str, usize), e: &mut crate::edit::Edit, view: &[usize], cols: &[crate::db::Col], look: &NewLook, todo: &mut Vec<Do>, type_seen: &mut bool) -> (bool, Option<Option<crate::edit_ui::Go>>) {
    let ctx = ui.ctx().clone();
    let ppp = ctx.pixels_per_point();
    let (mut clicked, mut typed) = (false, None);
    let at0 = ui.cursor().min + egui::vec2(0.0, 2.0);
    let rect = egui::Rect::from_min_size(at0, egui::vec2(look.width, 22.0 * (look.rows as f32 + 1.0)));
    ui.allocate_rect(rect, egui::Sense::hover());
    let n = e.drafts.new.len();
    let most = n.saturating_sub(look.rows);
    if ui.rect_contains_pointer(rect) && most > 0 {
        let dy = ctx.input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
        let gather = ui.id().with(("new-rows-wheel", id));
        let sum = ctx.data(|d| d.get_temp::<f32>(gather)).unwrap_or(0.0) - dy;
        let step = (sum / 22.0).trunc();
        ctx.data_mut(|d| d.insert_temp(gather, sum - step * 22.0));
        e.new_from = (e.new_from as f32 + step).max(0.0) as usize;
    }
    // The focused row in sight, once it's another one.
    let seen = ui.id().with(("new-rows-focus", id));
    if let Some((k, _)) = e.at_new {
        if ctx.data(|d| d.get_temp::<(usize, usize)>(seen)) != Some((k, n)) {
            ctx.data_mut(|d| d.insert_temp(seen, (k, n)));
            e.new_from = e.new_from.min(k).max((k + 1).saturating_sub(look.rows));
        }
    }
    e.new_from = e.new_from.min(most);
    let strong = ui.visuals().strong_text_color();
    let weak = ui.visuals().weak_text_color();
    let red = Color32::from_rgb(230, 90, 90);
    let font = egui::TextStyle::Monospace.resolve(ui.style());
    let half = ui.spacing().item_spacing.x * 0.5;
    let p = ui.painter_at(rect);
    p.rect_filled(rect, 6.0, ui.visuals().faint_bg_color);
    let line = |k: usize| egui::Rect::from_min_size(rect.min + egui::vec2(0.0, 22.0 * k as f32), egui::vec2(rect.width(), 22.0));
    let body = rect.with_min_x(rect.left() + look.num_w);
    // Its header: the same columns, green by the plus.
    p.rect_filled(line(0), egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 }, look.head_bg);
    p.text(egui::pos2(rect.left() + look.num_w * 0.5, line(0).center().y), egui::Align2::CENTER_CENTER, "+", egui::TextStyle::Body.resolve(ui.style()), crate::ui::GREEN);
    for (k, &c) in view.iter().enumerate() {
        let h = look.heads[k];
        if !h.is_positive() {
            continue;
        }
        let x = egui::Rangef::new(h.left() - half, h.right() + half);
        let column = egui::Rect::from_x_y_ranges(x, rect.y_range()).round_to_pixels(ppp);
        let clip = column.intersect(body);
        if !clip.is_positive() {
            continue;
        }
        let pc = p.with_clip_rect(clip);
        pc.text(egui::pos2(h.left(), line(0).center().y), egui::Align2::LEFT_CENTER, &cols[c].name, egui::TextStyle::Body.resolve(ui.style()), if e.can(c, true) { strong } else { weak });
        for row in e.new_from..(e.new_from + look.rows).min(n) {
            let cell = egui::Rect::from_x_y_ranges(column.x_range(), line(row - e.new_from + 1).y_range()).round_to_pixels(ppp);
            let here = e.at_new == Some((row, k));
            if let Some(ty) = e.typing.as_mut().filter(|x| x.at == Place::New(row, c) && !x.window) {
                *type_seen = true;
                typed = crate::edit_ui::type_box(ui, cell, body, ty);
                continue;
            }
            let val = e.drafts.new[row][c].clone();
            let can = e.can(c, true);
            let fault = if can { e.new_fault(c, &val) } else { None };
            let told = look.failed == Some(crate::edit::About::Added(row));
            if let Some(bg) = match &val {
                New::Text(_) => Some(look.changed),
                New::Null => Some(look.null_bg),
                New::Unset => None,
            } {
                pc.rect_filled(cell, 0.0, bg);
            }
            if told {
                pc.rect_filled(cell, 0.0, look.bad);
            }
            if here {
                pc.rect_filled(cell, 0.0, look.cell_fill);
                pc.rect_stroke(cell, 0.0, egui::Stroke::new(1.0, look.frame), egui::StrokeKind::Inside);
            }
            let (text, f, color) = match &val {
                New::Text(s) => (s.replace('\n', "⏎"), font.clone(), if fault.is_some() { red } else { ui.visuals().text_color() }),
                New::Null => ("NULL".into(), look.small.clone(), if fault.is_some() { red } else { weak }),
                New::Unset => {
                    let x = e.col(c);
                    let s = if !can {
                        "—"
                    } else if x.is_some_and(|x| x.auto) {
                        t("авто", "auto")
                    } else if x.is_some_and(|x| x.default) {
                        t("по умолчанию", "default")
                    } else if fault.is_some() {
                        t("нужно", "needed")
                    } else {
                        "NULL"
                    };
                    (s.into(), look.small.clone(), if fault.is_some() { red } else { weak })
                }
            };
            let g = pc.layout_no_wrap(crate::app::head(&text, 400), f, color);
            let x = if cols[c].numeric && matches!(val, New::Text(_)) { (h.right() - g.size().x).max(h.left()) } else { h.left() };
            pc.galley(egui::pos2(x, cell.center().y - g.size().y * 0.5), g, color);
            let r = ui.interact(cell.intersect(clip), ui.id().with(("new-cell", id, row, c)), egui::Sense::click());
            let r = match (&fault, can) {
                (_, false) => r.on_hover_text(e.why_not(c, true)),
                (Some(m), _) => r.on_hover_text(m),
                _ => r,
            };
            if r.clicked() || r.secondary_clicked() {
                clicked = true;
                e.at_new = Some((row, k));
            }
            if r.double_clicked() {
                todo.push(Do::Start(Place::New(row, c), None, false));
            }
            r.context_menu(|ui| {
                let at = Place::New(row, c);
                for (label, what) in [
                    (t("Изменить", "Edit"), Do::Start(at, None, false)),
                    (t("Изменить в окне…", "Edit in a window…"), Do::Start(at, None, true)),
                    (t("Сделать NULL", "Make it NULL"), Do::Set(at, None)),
                    (t("Сделать пустой строкой", "Make it an empty string"), Do::Set(at, Some(String::new()))),
                    (t("Не задавать (по умолчанию)", "Leave it out (the default)"), Do::Unset(row, c)),
                ] {
                    if ui.add_enabled(can, egui::Button::new(label)).clicked() {
                        todo.push(what);
                        ui.close();
                    }
                }
                if ui.button(t("Вставить сюда", "Paste here")).clicked() {
                    todo.push(Do::AskPaste);
                    ui.close();
                }
                ui.separator();
                if ui.button(format!("➖ {}", t("Убрать новую строку", "Remove the new row"))).clicked() {
                    todo.push(Do::Gone);
                    ui.close();
                }
            });
        }
    }
    for row in e.new_from..(e.new_from + look.rows).min(n) {
        let l = line(row - e.new_from + 1);
        let num = l.with_max_x(l.left() + look.num_w);
        p.rect_filled(num, 0.0, if e.at_new.is_some_and(|a| a.0 == row) { look.sel_fill } else { look.head_bg });
        p.text(egui::pos2(num.right() - 4.0, num.center().y), egui::Align2::RIGHT_CENTER, format!("+{}", row + 1), look.small.clone(), weak);
        let r = ui.interact(num, ui.id().with(("new-num", id, row)), egui::Sense::click()).on_hover_text(t("Новая строка: вставить скопированную — Ctrl+V", "A new row: paste a copied one with Ctrl+V"));
        if r.clicked() {
            clicked = true;
            e.at_new = Some((row, 0));
        }
    }
    p.vline(rect.left() + look.num_w - 0.5, rect.y_range(), egui::Stroke::new(1.0, look.edge));
    p.hline(rect.x_range(), line(0).bottom(), egui::Stroke::new(1.0, look.edge));
    if most > 0 {
        // Which of them are in sight.
        let h = rect.height() - 24.0;
        let y = line(0).bottom() + 1.0 + h * e.new_from as f32 / n as f32;
        p.rect_filled(egui::Rect::from_min_size(egui::pos2(rect.right() - 5.0, y), egui::vec2(3.0, h * look.rows as f32 / n as f32)), 1.5, weak);
    }
    corners(&p, rect, 6.0, ui.visuals().panel_fill);
    p.rect_stroke(rect.shrink(0.5), 6.0, egui::Stroke::new(1.0, crate::ui::GREEN.gamma_multiply(0.55)), egui::StrokeKind::Middle);
    (clicked, typed)
}

/// A second press within this long of a click on the same header arms its move.
const DOUBLE_PRESS: f64 = 0.4;

/// `group`'s columns (in this order) with their names on the first line, as TSV.
fn with_head(cols: &[crate::db::Col], group: &[usize], rows: &[Vec<Option<String>>], order: &[usize]) -> String {
    let head = group.iter().map(|&x| cols[x].name.clone()).collect::<Vec<_>>().join("\t");
    std::iter::once(head).chain(order.iter().map(|&r| group.iter().map(|&x| tsv_cell(&rows[r][x])).collect::<Vec<_>>().join("\t"))).collect::<Vec<_>>().join("\n")
}

/// Where columns go.
enum Dest {
    /// Dropped at this x.
    Drop(f32),
    Left,
    Right,
    /// Before the column shown at this place (past the end: last).
    At(usize),
}

/// The place (between headers) at x.
fn slot(heads: &[egui::Rect], x: f32) -> usize {
    heads.iter().position(|r| x < r.center().x).unwrap_or(heads.len())
}

/// Puts `group` (in its order as shown) before the column shown at `to`;
/// whether anything moved.
pub fn move_cols(cols: &mut Vec<usize>, group: &[usize], to: usize) -> bool {
    let before = cols.clone();
    let to = to.min(cols.len());
    let left = cols[..to].iter().filter(|x| group.contains(x)).count();
    let moving: Vec<usize> = cols.iter().copied().filter(|x| group.contains(x)).collect();
    cols.retain(|x| !group.contains(x));
    let at = (to - left).min(cols.len());
    for (n, c) in moving.into_iter().enumerate() {
        cols.insert(at + n, c);
    }
    *cols != before
}

/// A header's click: picks it alone; Ctrl adds / drops it; Shift picks the
/// run from the first picked to it.
pub fn pick_column(v: &mut ResultView, c: usize, m: egui::Modifiers) {
    if m.command || m.ctrl {
        if !v.picked.remove(&c) {
            v.picked.insert(c);
        }
    } else if m.shift && !v.picked.is_empty() {
        let pos = |x: usize| v.cols.iter().position(|&y| y == x).unwrap_or(0);
        let first = v.picked.iter().map(|&x| pos(x)).min().unwrap_or(0);
        let (a, b) = (first.min(pos(c)), first.max(pos(c)));
        v.picked = v.cols[a..=b].iter().copied().collect();
    } else if v.picked.len() == 1 && v.picked.contains(&c) {
        v.picked.clear();
    } else {
        v.picked = [c].into();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moving_columns() {
        let mut c = vec![0, 1, 2, 3, 4];
        assert!(move_cols(&mut c, &[3], 0));
        assert_eq!(c, vec![3, 0, 1, 2, 4]);
        assert!(move_cols(&mut c, &[0, 1], 5));
        assert_eq!(c, vec![3, 2, 4, 0, 1]);
        // In front of where it stands: nothing moves.
        assert!(!move_cols(&mut c, &[2], 2));
        assert!(move_cols(&mut c, &[2, 0], 1));
        assert_eq!(c, vec![3, 2, 0, 4, 1]);
    }

    #[test]
    fn sorting_by_levels_and_totals() {
        let table = crate::db::Table {
            cols: vec![crate::db::Col { name: "k".into(), ..Default::default() }, crate::db::Col { name: "v".into(), numeric: true, ..Default::default() }],
            rows: vec![vec![Some("b".into()), Some("2".into())], vec![Some("a".into()), Some("10".into())], vec![Some("b".into()), Some("1".into())], vec![Some("a".into()), None]],
            more: false,
        };
        let mut v = ResultView::new("select".into(), table, Default::default(), None);
        v.sort = vec![(0, true), (1, false)];
        reorder(&mut v);
        assert_eq!(v.order, vec![1, 3, 0, 2]);
        assert_eq!(total(&v, 1, Agg::Sum), "13");
        assert_eq!(total(&v, 1, Agg::Avg), "4.333333333");
        assert_eq!(total(&v, 1, Agg::Count), "3");
        assert_eq!(total(&v, 0, Agg::Max), "b");
        assert_eq!(total(&v, 0, Agg::Sum), t("не числа", "not numbers"));
    }
}

/// Paints `bg` over a rectangle's corners outside its rounding (what's
/// under them looks rounded).
fn corners(p: &egui::Painter, r: egui::Rect, radius: f32, bg: egui::Color32) {
    let n = 8;
    for (corner, center, a0) in [
        (r.left_top(), r.left_top() + egui::vec2(radius, radius), 180.0f32),
        (r.right_top(), r.right_top() + egui::vec2(-radius, radius), 270.0),
        (r.right_bottom(), r.right_bottom() + egui::vec2(-radius, -radius), 0.0),
        (r.left_bottom(), r.left_bottom() + egui::vec2(radius, -radius), 90.0),
    ] {
        // Triangles from the corner to each stretch of the arc.
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(corner, bg);
        for k in 0..=n {
            let a = (a0 + 90.0 * k as f32 / n as f32).to_radians();
            mesh.colored_vertex(center + egui::vec2(a.cos(), a.sin()) * radius, bg);
            if k > 0 {
                mesh.add_triangle(0, k as u32, k as u32 + 1);
            }
        }
        p.add(egui::Shape::mesh(mesh));
    }
}

/// The header's values filter: the column's values ticked, only those or
/// all but those. The filter changed, when it is.
fn values_filter(ui: &mut egui::Ui, rows: &[Vec<Option<String>>], c: usize, col: &crate::db::Col, now: &ColFilter) -> Option<ColFilter> {
    const SHOWN: usize = 1000;
    let mut f = now.clone();
    let mut changed = false;
    // The values, worked out once per rows loaded.
    let key = ui.id().with(("col-values", c, rows.len()));
    let vals = match ui.data(|d| d.get_temp::<std::sync::Arc<Vec<(Option<String>, usize)>>>(key)) {
        Some(v) => v,
        None => {
            let v = std::sync::Arc::new(distinct(rows, c, col.numeric));
            ui.data_mut(|d| d.insert_temp(key, v.clone()));
            v
        }
    };
    let find_id = ui.id().with(("col-find", c));
    let mut find: String = ui.data(|d| d.get_temp(find_id)).unwrap_or_default();
    ui.set_min_width(300.0);
    ui.set_max_width(300.0);
    ui.label(RichText::new(&col.name).strong());
    ui.horizontal(|ui| {
        changed |= ui.radio_value(&mut f.only, true, t("только отмеченные", "only the ticked")).changed();
        changed |= ui.radio_value(&mut f.only, false, t("скрыть отмеченные", "hide the ticked")).changed();
    });
    if ui.add(egui::TextEdit::singleline(&mut find).hint_text(t("найти значение…", "find a value…")).desired_width(f32::INFINITY)).changed() {
        ui.data_mut(|d| d.insert_temp(find_id, find.clone()));
    }
    let low = find.to_lowercase();
    let hit = |v: &Option<String>| low.is_empty() || v.as_deref().unwrap_or("null").to_lowercase().contains(&low);
    let found: Vec<&(Option<String>, usize)> = vals.iter().filter(|(v, _)| hit(v)).collect();
    ui.horizontal(|ui| {
        if ui.small_button(t("отметить все", "tick all")).on_hover_text(t("Все найденные", "All those found")).clicked() {
            for (v, _) in &found {
                match v {
                    Some(s) => {
                        f.vals.insert(s.clone());
                    }
                    None => f.null = true,
                }
            }
            changed = true;
        }
        if ui.small_button(t("снять все", "untick all")).clicked() {
            f.vals.clear();
            f.null = false;
            changed = true;
        }
    });
    ui.separator();
    let weak = ui.visuals().weak_text_color();
    egui::ScrollArea::vertical().id_salt(("col-values-list", c)).max_height(320.0).min_scrolled_height(320.0f32.min(found.len() as f32 * 22.0)).show(ui, |ui| {
        for (v, n) in found.iter().take(SHOWN) {
            let mut on = f.ticked(v.as_deref());
            let text = match v {
                Some(s) => {
                    let one: String = s.chars().take(80).map(|ch| if ch == '\n' || ch == '\t' { ' ' } else { ch }).collect();
                    let one = if s.chars().count() > 80 { format!("{one}…") } else { one };
                    RichText::new(if one.is_empty() { t("(пустая строка)", "(empty text)").to_string() } else { one })
                }
                None => RichText::new("NULL").italics().color(weak),
            };
            ui.horizontal(|ui| {
                if ui.checkbox(&mut on, text).changed() {
                    match v {
                        Some(s) if on => {
                            f.vals.insert(s.clone());
                        }
                        Some(s) => {
                            f.vals.remove(s);
                        }
                        None => f.null = on,
                    }
                    changed = true;
                }
                ui.label(RichText::new(n.to_string()).small().color(weak));
            });
        }
        if found.len() > SHOWN {
            ui.label(RichText::new(format!("{} {} — {}", t("и ещё", "and"), found.len() - SHOWN, t("уточните поиск", "narrow the search"))).small().color(weak));
        }
        if found.is_empty() {
            ui.label(RichText::new(t("ничего не найдено", "nothing found")).small().color(weak));
        }
    });
    ui.separator();
    ui.label(RichText::new(t("Только по загруженным строкам", "Only the rows loaded")).small().color(weak));
    if now.active() && ui.button(t("Сбросить фильтр", "Clear the filter")).clicked() {
        f = ColFilter::default();
        changed = true;
        ui.close();
    }
    changed.then_some(f)
}
