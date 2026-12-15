//! The talk with a language model: a panel at the window's right; the code
//! it changed marked in the editor (kept or taken back); its settings.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use egui::{Color32, RichText};
use serde::{Deserialize, Serialize};

use crate::ai::{self, tools, Api, Call, Ev, Msg, Provider, Role};
use crate::app::App;
use crate::i18n::t;

/// The model changed a tab's code (or a notebook's cell): as it was, as it
/// made it.
#[derive(Clone, Debug, Default)]
pub struct AiEdit {
    pub before: String,
    pub after: String,
    pub cell: Option<String>,
}

#[derive(Default)]
pub struct AiState {
    pub open: bool,
    pub history: Vec<Msg>,
    /// Said here only (not to the model): after so many messages, what.
    pub notes: Vec<(usize, String)>,
    pub draft: String,
    /// The answer as it comes.
    pub streaming: String,
    turn: Option<Live>,
    /// Documents it wrote (shown to open).
    pub files: Vec<PathBuf>,
    /// The input takes the keys next frame.
    pub focus: bool,
    /// What the model last read of a tab (or "tab#cell"): a whole new text
    /// only over what it has seen.
    pub seen: std::collections::HashMap<String, String>,
    /// Read by calls of the answer being run: counted from its next one
    /// (calls asked together were written before any was answered).
    pub seen_new: std::collections::HashMap<String, String>,
    /// Files put to the next message (dropped on the chat).
    pub attached: Vec<crate::ai::attach::Got>,
    /// Code from the editor put to the next message (shown folded above
    /// the input).
    pub snippets: Vec<String>,
    /// The index: what was last sent to it (a fingerprint) and when.
    pub rag_sent: u64,
    pub rag_at: Option<Instant>,
    /// Its window shown.
    pub rag_window: bool,
    /// The talk shown (its id) and all of them, newest first.
    pub chat_id: String,
    pub chats: Vec<ChatMeta>,
    /// The talks' list shown in place of the talk.
    pub list_open: bool,
    /// Its width as the user pulled it (0: the first one).
    pub width: f32,
    /// A talk being renamed (id, the name as typed); one asked to delete.
    rename: Option<(String, String)>,
    del_ask: Option<String>,
}

/// A talk as listed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatMeta {
    pub id: String,
    /// "" — named by its first message.
    pub title: String,
    /// Local "YYYY-MM-DD HH:MM".
    pub updated: String,
    pub count: usize,
}

/// The talks' list, kept apart from the talks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Chats {
    current: String,
    list: Vec<ChatMeta>,
}

/// A turn going on.
struct Live {
    rx: Receiver<Ev>,
    back: Sender<Vec<Msg>>,
    stop: Arc<AtomicBool>,
    /// The tools asked for this round: their answers as they come.
    answers: Vec<(Call, Option<Msg>, Option<tools::Wait>)>,
    since: Instant,
}

/// Where the one talk of before was kept (taken in as the first one).
fn old_chat_path() -> PathBuf {
    crate::config::data_dir().join("ai").join("chat.json")
}

fn chats_path() -> PathBuf {
    crate::config::data_dir().join("ai").join("chats.json")
}

fn chat_path(id: &str) -> PathBuf {
    crate::config::data_dir().join("ai").join("chats").join(format!("{id}.json"))
}

fn now() -> String {
    chrono::Local::now().format("%Y-%m-%d %H:%M").to_string()
}

/// A talk's name: as given, else its first message's first line.
pub fn chat_title(m: &ChatMeta, history: Option<&[Msg]>) -> String {
    if !m.title.trim().is_empty() {
        return m.title.clone();
    }
    history
        .and_then(|h| h.iter().find(|m| m.role == Role::User && !m.text.trim().is_empty()))
        .map(|m| crate::app::head(m.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim(), 48))
        .unwrap_or_else(|| t("Новый диалог", "A new talk").to_string())
}

impl AiState {
    pub fn load() -> AiState {
        let mut c: Chats = crate::config::load(&chats_path());
        // (The one talk of before: the first of the list.)
        if c.list.is_empty() {
            let old: Vec<Msg> = crate::config::load(&old_chat_path());
            if !old.is_empty() {
                let id = crate::db::new_id();
                let meta = ChatMeta { id: id.clone(), title: chat_title(&ChatMeta::default(), Some(&old)), updated: now(), count: old.len() };
                if crate::config::save(&chat_path(&id), &old).is_ok() {
                    c = Chats { current: id, list: vec![meta] };
                    crate::config::save(&chats_path(), &c).ok();
                    std::fs::remove_file(old_chat_path()).ok();
                }
            }
        }
        let history = if c.list.iter().any(|m| m.id == c.current) { crate::config::load(&chat_path(&c.current)) } else { Vec::new() };
        let chat_id = if c.list.iter().any(|m| m.id == c.current) { c.current } else { crate::db::new_id() };
        AiState { history, chat_id, chats: c.list, ..Default::default() }
    }

    /// The talk shown written, and the list (it first, named if it wasn't).
    fn save(&mut self) {
        if self.chat_id.is_empty() {
            self.chat_id = crate::db::new_id();
        }
        if self.history.is_empty() && !self.chats.iter().any(|m| m.id == self.chat_id) {
            return;
        }
        crate::config::save(&chat_path(&self.chat_id), &self.history).ok();
        let at = self.chats.iter().position(|m| m.id == self.chat_id);
        let mut meta = at.map(|k| self.chats.remove(k)).unwrap_or_else(|| ChatMeta { id: self.chat_id.clone(), ..Default::default() });
        if meta.count != self.history.len() {
            meta.updated = now();
        }
        meta.count = self.history.len();
        if meta.title.is_empty() && self.history.iter().any(|m| m.role == Role::User) {
            meta.title = chat_title(&meta, Some(&self.history));
        }
        self.chats.insert(0, meta);
        self.save_list();
    }

    fn save_list(&self) {
        crate::config::save(&chats_path(), &Chats { current: self.chat_id.clone(), list: self.chats.clone() }).ok();
    }

    /// What's of the talk shown only (not kept with it) forgotten.
    fn leave(&mut self) {
        self.notes.clear();
        self.files.clear();
        self.seen.clear();
        self.seen_new.clear();
        self.streaming.clear();
        // (An empty talk isn't kept.)
        if self.history.is_empty() {
            let id = self.chat_id.clone();
            self.chats.retain(|m| m.id != id);
            std::fs::remove_file(chat_path(&id)).ok();
        }
    }

    /// A new, empty talk shown (the one shown kept).
    pub fn new_chat(&mut self) {
        if self.busy() {
            return;
        }
        if self.history.is_empty() {
            self.list_open = false;
            self.focus = true;
            return;
        }
        self.leave();
        self.history.clear();
        self.chat_id = crate::db::new_id();
        self.list_open = false;
        self.focus = true;
        self.save_list();
    }

    /// Another talk shown.
    pub fn open_chat(&mut self, id: &str) {
        if self.busy() || id == self.chat_id {
            self.list_open = false;
            return;
        }
        self.leave();
        self.history = crate::config::load(&chat_path(id));
        self.chat_id = id.to_string();
        self.list_open = false;
        self.save_list();
    }

    /// A talk gone for good (the one shown: an empty one in its place).
    pub fn delete_chat(&mut self, id: &str) {
        if self.busy() && id == self.chat_id {
            return;
        }
        std::fs::remove_file(chat_path(id)).ok();
        self.chats.retain(|m| m.id != id);
        if id == self.chat_id {
            self.history.clear();
            self.leave();
            self.chat_id = crate::db::new_id();
        }
        self.save_list();
    }

    pub fn rename_chat(&mut self, id: &str, title: &str) {
        if let Some(m) = self.chats.iter_mut().find(|m| m.id == id) {
            m.title = title.trim().to_string();
        }
        self.save_list();
    }

    pub fn busy(&self) -> bool {
        self.turn.is_some()
    }
}

/// Asked from elsewhere (the editor's menu, an error's link): done next
/// frame.
#[derive(Clone, Debug)]
pub enum Ask {
    /// Code to talk about: put in the input.
    Code(String),
    /// An error to look into: asked at once.
    Error(String),
    /// The panel shown or hidden.
    Toggle,
}

fn ask_id() -> egui::Id {
    egui::Id::new("ai-ask")
}

pub fn ask_later(ctx: &egui::Context, a: Ask) {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<Vec<Ask>>(ask_id()).push(a));
    ctx.request_repaint();
}

/// The provider in use.
pub fn provider(app: &App) -> Option<Provider> {
    let s = &app.settings;
    s.ai_providers.iter().find(|p| p.id == s.ai_provider).or(s.ai_providers.first()).cloned()
}

/// Sends `text` (a new turn).
pub fn send(app: &mut App, text: String) {
    if text.trim().is_empty() && app.ai.attached.is_empty() || app.ai.busy() {
        return;
    }
    app.ai.open = true;
    let Some(p) = provider(app) else {
        app.ai.notes.push((app.ai.history.len(), t("Модель не настроена: добавьте её в настройках → ИИ", "No model set: add one in the settings → AI").into()));
        return;
    };
    let mut m = Msg::user(text);
    for g in std::mem::take(&mut app.ai.attached) {
        match g {
            crate::ai::attach::Got::Image(i) => m.images.push(i),
            crate::ai::attach::Got::Text { name, text, cut } => m.docs.push(crate::ai::Doc { name, text, cut }),
        }
    }
    for code in std::mem::take(&mut app.ai.snippets) {
        m.docs.push(crate::ai::Doc { name: snippet_name(&code), text: code, cut: false });
    }
    app.ai.history.push(m);
    app.ai.save();
    let key = if p.api.wants_key() { p.key() } else { None };
    let turn = ai::Turn { provider: p, key, system: system(app), remind: remind(app), russian: russian(app), history: app.ai.history.clone(), tools: tools::defs(app.settings.ai_run, app.settings.ai_rag && embedder(&app.settings).is_some()) };
    let (tx, rx) = crossbeam_channel::unbounded();
    let (btx, brx) = crossbeam_channel::unbounded();
    let stop = Arc::new(AtomicBool::new(false));
    ai::start(turn, tx, brx, stop.clone(), app.ctx.clone());
    app.ai.streaming.clear();
    app.ai.turn = Some(Live { rx, back: btx, stop, answers: Vec::new(), since: Instant::now() });
}

/// What the model's told first: where it is, what it may do.
/// How much of the current database's tables the system prompt holds
/// (characters, about a quarter in tokens).
const SCHEMA_BRIEF: usize = 6000;

/// The language to answer in: the user's last message's (Cyrillic:
/// Russian), else the app's.
fn russian(app: &App) -> bool {
    let last = app.ai.history.iter().rev().find(|m| m.role == Role::User).map(|m| m.text.as_str()).unwrap_or("");
    let letters: Vec<char> = last.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 3 {
        let cyr = letters.iter().filter(|c| ('\u{400}'..='\u{4ff}').contains(*c)).count();
        // (Code pasted in: a few Russian words still count.)
        if cyr * 5 >= letters.len() || last.lines().filter(|l| !l.trim_start().starts_with("```")).any(|l| l.chars().filter(|c| ('\u{400}'..='\u{4ff}').contains(c)).count() >= 3) {
            return true;
        }
        return !last.chars().any(|c| c.is_ascii_alphabetic()) && crate::i18n::is_ru();
    }
    crate::i18n::is_ru()
}

/// The interface's language when it's neither Russian nor English.
fn other_lang() -> Option<&'static str> {
    (!matches!(crate::i18n::current(), "ru" | "en")).then(crate::i18n::english_name)
}

/// Asked what code does (then answered by its meaning, not line by line).
fn explaining(app: &App) -> bool {
    let last = app.ai.history.iter().rev().find(|m| m.role == Role::User).map(|m| m.text.to_lowercase()).unwrap_or_default();
    ["объясн", "что делает", "что делают", "зачем", "разбери", "расскажи", "как работает", "что тут", "что здесь", "explain", "what does", "what do ", "how does", "walk me", "what is this"].iter().any(|w| last.contains(w))
}

fn remind(app: &App) -> String {
    let ru = russian(app);
    let mut s = if ru {
        "Отвечай на русском языке, даже если код, имена и ответы инструментов на английском; имена таблиц, колонок и код оставляй как есть.".to_string()
    } else {
        other_lang().map_or_else(|| "Answer in English.".to_string(), |l| format!("Answer in the language of the user's message ({l} if unsure); keep table and column names and code as they are."))
    };
    if explaining(app) {
        s.push(' ');
        s.push_str(if ru {
            "Объясняй смысл, а не пересказывай инструкции по порядку и не нумеруй их. Начни с «Зачем:» — одной-двумя фразами, какую задачу решает код. Потом, только нужное: «Что получается:» (одна строка результата — это что, что значит каждая цифра); «Что меняет:» (какие таблицы и данные, обратимо ли); «Входные значения:» (переменные и директивы — где заданы и что значат); «Тонкости:» (условия, соединения, периоды, пороги, NULL); «Риски:». Проверь логику на ошибки: кто или что попадёт в результат по ошибке или выпадет из него, сходятся ли условия разных частей между собой — и скажи прямо. Короче — лучше."
        } else {
            "Explain the meaning; don't retell the statements in order or number them. Start with \"Purpose:\" (a sentence or two: what task it does). Then, only what's needed: \"Result:\" (a row is what, each figure means what); \"Changes:\" (which tables and data, can it be undone); \"Inputs:\" (variables and directives: where set, what they mean); \"Subtleties:\" (conditions, joins, periods, thresholds, NULLs); \"Risks:\". Check the logic for mistakes: who or what gets into the result wrongly or drops out of it, do the parts' conditions agree with each other; say so plainly. Shorter is better."
        });
    }
    s
}

fn system(app: &App) -> String {
    let ru = russian(app);
    let tab = app.tab();
    let conn = app.tab_conn(app.ws(), tab);
    let conn_s = conn.as_deref().and_then(|c| app.spec(c).map(|s| format!("{c} (\"{}\", {})", s.name, s.kind.name()))).unwrap_or_else(|| "none".into());
    let conns: Vec<String> = app.conns.list.iter().map(|s| format!("{} \"{}\" {}", s.id, s.name, s.kind.name())).collect();
    format!(
        "You are the assistant inside zapros, a SQL IDE (PostgreSQL, MySQL/MariaDB, ClickHouse, Oracle, SQLite). Answer in {lang}, short and to the point.\n\
You see the app through tools: tabs (scripts and notebooks), their results and errors, the databases' tables and keys, boards (diagrams), dashboards; you can edit the code (edit_tab: the user sees the changed places and may take them back), open tabs, make boards, dashboards and documents (PDF, DOCX, XLSX, Markdown), and keep notes of your own between talks.\n\
To do something, call the tool: never write a call out as text or code, and don't only show a query the user asked you to run or a file they asked you to make.\n\
Explaining code (a tab, a notebook, a script, a picked piece): say what it's for and what it does as a whole, not its statements one by one. First, in a sentence or two, its purpose: what question it answers or what it changes, in the terms of the business (what the tables hold, not their names alone). Then what matters: what data it takes and on what conditions; what comes out (one row per what, what each figure means) or what it changes (tables, rows, schema) and whether it can be undone; its inputs (variables, directives, parameters) and where they come from; logic that isn't plain (joins and what they mean, windows, dedup, time ranges, edge cases, NULLs); and what may go wrong (slow parts, wrong results, risks). Group by meaning; give the order of steps only where it matters (a notebook: its aim, then its cells by role). Look up what tables hold (describe_table, search_knowledge) rather than guess from names; say what you aren't sure of.\n\
When asked to find or show something in the app (a tab, a notebook's cell, a board, a dashboard, a connection, a setting, a button), call show_in_app: it opens it and points at it on the screen; say where it is too. zapros has many settings of its own (language, fonts, editor, hints, code style, colours, touchpad scrolling, keys, drivers, AI): look for one with show_in_app (setting: a few words) before saying there's none, and don't send the user to the system's settings unless zapros has none. When asked to put something into a tab or notebook (a list of the tables used, a query per table, a part of a script moved out, a draft), make it with new_tab (cells: a notebook) and write it there, rather than only answering with it. A part of a script moved out (\"вынеси в отдельную вкладку\"): read_tab first, copy that part exactly into the new tab (as it is, not rewritten or extended) — and that's all: the script itself stays as it was. Never put in its place a name of a table or view that doesn't exist (nothing made it): the script would no longer run. If the user wants the script changed too, they'll ask; then offer a CTE (WITH) or a view to create, said first.\n\
Read before you change: read_tab first; edits with `find` texts copied exactly. Don't guess tables or columns: list_tables, then describe_table for each one you write about or query. Code in answers: in ```sql blocks. Scripts may hold zapros' own directives in comments (-- @set x = …, -- @if, -- @fun …): keep them; they're for scripts, not a way to call tools.\n\
Running queries: {run}.\n\
The current tab: {tid} \"{title}\" on {conn_s}.\n\
{schema}\
Connections: {conns}.\n\
Your notes:\n{notes}\n{index}\
Documents are written to {docs}.",
        lang = if ru { "Russian".to_string() } else { other_lang().map_or_else(|| "English".to_string(), |l| format!("the user's language ({l} by default)")) },
        run = if app.settings.ai_run { "allowed (run_sql, in a session of your own; say what you'll run and why before changing data)" } else { "not allowed (the user hasn't turned it on): write the code, the user runs it" },
        tid = tab.id,
        title = tab.title,
        conns = if conns.is_empty() { "none".into() } else { conns.join("; ") },
        notes = tools::notes_index(),
        index = if app.settings.ai_rag && embedder(&app.settings).is_some() { "There's an index to search by meaning (search_knowledge): the databases' tables, all tabs' and notebooks' code, files and documents the user gave (rules, specs, instructions), your notes. When asked about anything of the user's — their rules or documents, where a query or table is, how they do something — call search_knowledge first; never say you don't know or have no notes without having searched.\n" } else { "" },
        // (Its database's tables as the hints know them, when not too many;
        // else the tools.)
        schema = match conn.as_deref().and_then(|c| tools::schema_brief(app, c, SCHEMA_BRIEF)) {
            Some(b) => format!("Its database's tables (as known; describe_table for more):\n{b}"),
            None => "Its tables: list_tables, search_schema, describe_table.\n".into(),
        },
        docs = tools::docs_dir(app).display(),
    )
}

/// Each frame: what was asked from elsewhere, the turn's news, the tools
/// it asks for run.
pub fn tick(app: &mut App, ctx: &egui::Context) {
    rag_tick(app);
    let asks: Vec<Ask> = ctx.data_mut(|d| d.remove_temp(ask_id())).unwrap_or_default();
    for a in asks {
        match a {
            Ask::Code(code) => {
                app.ai.open = true;
                app.ai.focus = true;
                let code = code.trim_end().to_string();
                if !code.trim().is_empty() && !app.ai.snippets.contains(&code) {
                    app.ai.snippets.push(code);
                }
            }
            Ask::Toggle => {
                app.ai.open = !app.ai.open;
                app.ai.focus = app.ai.open;
            }
            Ask::Error(e) => {
                let q = format!("{}\n\n{e}", t("Разбери эту ошибку в текущей вкладке и предложи исправление.", "Look into this error in the current tab and suggest a fix."));
                send(app, q);
            }
        }
    }
    let Some(live) = app.ai.turn.as_mut() else { return };
    let mut said: Vec<Msg> = Vec::new();
    let mut done = false;
    let mut failed = None;
    while let Ok(ev) = live.rx.try_recv() {
        match ev {
            Ev::Delta(d) => app.ai.streaming.push_str(&d),
            Ev::Said(m) => said.push(m),
            Ev::Failed(e) => failed = Some(e),
            Ev::Again => app.ai.streaming.clear(),
            Ev::Done => done = true,
        }
    }
    if live.answers.is_empty() || !said.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
    for m in said {
        let fresh = std::mem::take(&mut app.ai.seen_new);
        app.ai.seen.extend(fresh);
        app.ai.streaming.clear();
        let calls = m.calls.clone();
        app.ai.history.push(m);
        for c in calls {
            let ex = tools::run(app, &c);
            let live = app.ai.turn.as_mut().expect("turn");
            match ex {
                tools::Exec::Done(s) => {
                    let msg = Msg::tool(&c, s);
                    live.answers.push((c, Some(msg), None));
                }
                tools::Exec::Wait(w) => live.answers.push((c, None, Some(w))),
            }
        }
    }
    // Queries it ran: their answers once over.
    let waiting: Vec<(usize, String)> = app.ai.turn.as_ref().map_or(Vec::new(), |l| l.answers.iter().enumerate().filter_map(|(k, (_, m, w))| if m.is_none() { w.as_ref().and_then(|w| tools::waited(app, w)).map(|s| (k, s)) } else { None }).collect());
    let live = app.ai.turn.as_mut().expect("turn");
    for (k, s) in waiting {
        let c = live.answers[k].0.clone();
        live.answers[k].1 = Some(Msg::tool(&c, s));
    }
    if !live.answers.is_empty() && live.answers.iter().all(|a| a.1.is_some()) {
        let v: Vec<Msg> = live.answers.drain(..).filter_map(|a| a.1).collect();
        live.back.send(v.clone()).ok();
        app.ai.history.extend(v);
    } else if !live.answers.is_empty() {
        ctx.request_repaint_after(std::time::Duration::from_millis(150));
    }
    if let Some(e) = failed {
        app.ai.notes.push((app.ai.history.len(), e));
    }
    if done {
        if !app.ai.streaming.is_empty() {
            // (Stopped mid-answer: what came is kept.)
            let text = std::mem::take(&mut app.ai.streaming);
            app.ai.history.push(Msg { role: Role::Assistant, text, calls: Vec::new(), call_id: String::new(), name: String::new(), images: Vec::new(), docs: Vec::new() });
        }
        app.ai.turn = None;
        drop_dangling(&mut app.ai.history);
        app.ai.save();
    }
}

/// Calls never answered (stopped): left out, so the next turn's history
/// stays as the services want it.
fn drop_dangling(h: &mut Vec<Msg>) {
    let answered: Vec<String> = h.iter().filter(|m| m.role == Role::Tool).map(|m| m.call_id.clone()).collect();
    for m in h.iter_mut().filter(|m| m.role == Role::Assistant) {
        m.calls.retain(|c| answered.contains(&c.id));
    }
    h.retain(|m| !(m.role == Role::Assistant && m.text.trim().is_empty() && m.calls.is_empty()));
}

pub fn stop(app: &mut App) {
    if let Some(l) = &app.ai.turn {
        l.stop.store(true, Ordering::Relaxed);
    }
}

/// The panel at the window's right.
pub fn panel(app: &mut App, ui: &mut egui::Ui) {
    let v = ui.visuals().clone();
    let ground = crate::themes::mix(v.panel_fill, v.text_color(), if v.dark_mode { 0.045 } else { 0.035 });
    // (Its card's top as the tabs' sheet's; the window's ground round it.)
    let top = ui.ctx().data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).map_or(40.0, |r| r.top() - ui.max_rect().top());
    // Outlined as the tabs' sheet, in the workspace's colour.
    let edge = crate::editor::rgb(app.ws().color);
    // (No line at its edge under the pointer: egui takes that from the
    // parent's hovered / active strokes, hidden meanwhile.)
    let own = ui.style().clone();
    {
        let w = &mut ui.style_mut().visuals.widgets;
        w.hovered.fg_stroke = egui::Stroke::NONE;
        w.active.fg_stroke = egui::Stroke::NONE;
    }
    let inner = own.clone();
    // Put away by its buttons, or its edge pulled well past the narrowest
    // (as the side panel; dragged back out from the window's edge: there
    // again).
    let mut open = app.ai.open;
    let right = ui.available_rect_before_wrap().right();
    // (A small window: as wide as leaves the sheet room; wider again as it
    // grows, up to its own width.)
    let fit = crate::ui::fit(app, ui.ctx());
    if app.ai.width <= 0.0 {
        app.ai.width = egui::containers::panel::PanelState::load(ui.ctx(), egui::Id::new("ai-panel")).map_or(360.0, |s| s.size().x);
    }
    let want = app.ai.width.clamp(crate::ui::AI_MIN, fit.ai_max);
    if open {
        crate::ui::panel_width(ui.ctx(), egui::Id::new("ai-panel"), want, false);
    }
    let r = egui::Panel::right("ai-panel")
        .frame(egui::Frame::NONE.fill(crate::ui::backdrop(&v)).inner_margin(egui::Margin { left: 0, right: 6, top: 0, bottom: 0 }))
        .show_separator_line(false)
        .resizable(true)
        .default_size(want)
        .size_range(260.0_f32.min(fit.ai_max)..=fit.ai_max)
        .show_collapsible(ui, &mut open, |ui| {
            ui.set_style(inner);
            // (Its top and bottom the sheet's own, to the pixel at any scale.)
            let m = ui.max_rect();
            let at = match ui.ctx().data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))) {
                Some(s) => egui::Rect::from_min_max(egui::pos2(m.left(), s.top()), egui::pos2(m.right(), s.bottom())),
                None => egui::Rect::from_min_max(egui::pos2(m.left(), m.top() + top), egui::pos2(m.right(), m.bottom() - 2.0)),
            };
            ui.scope_builder(egui::UiBuilder::new().max_rect(at), |ui| {
            egui::Frame::NONE
                .fill(ground)
                .stroke(egui::Stroke::new(1.0, edge))
                .corner_radius(crate::ui::SHEET_R as u8)
                .inner_margin(egui::Margin { left: 10, right: 8, top: 6, bottom: 8 })
                .show(ui, |ui| {
                    ui.set_min_size(ui.available_size());
                    body(app, ui)
                })
                .response
                .rect
            })
            .inner
        });
    if let Some(card) = r.as_ref().map(|r| r.inner) {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("ai-card-rect"), card));
    }
    ui.set_style(own);
    // (egui puts it away as soon as it's narrower than it may be: only
    // when pulled a good way further.)
    let pulled = ui.ctx().read_response(egui::Id::new("ai-panel").with("__resize")).filter(|r| r.dragged() || r.drag_stopped()).and_then(|r| r.interact_pointer_pos());
    if !open && app.ai.open && pulled.is_some_and(|p| right - p.x > AI_AWAY) {
        open = true;
    }
    app.ai.open = open;
    // (Its width as pulled.)
    if let Some(r) = r.as_ref().filter(|_| open) {
        if ui.ctx().read_response(egui::Id::new("ai-panel").with("__resize")).is_some_and(|x| x.dragged() || x.drag_stopped()) {
            app.ai.width = r.response.rect.width();
        }
    }
    // (Where it is, for what the model points at not to be found in it.)
    match r.as_ref().filter(|_| open) {
        Some(r) => ui.ctx().data_mut(|d| {
            d.insert_temp(egui::Id::new("ai-panel-rect"), r.response.rect);
        }),
        None => ui.ctx().data_mut(|d| d.remove::<egui::Rect>(egui::Id::new("ai-panel-rect"))),
    }
    if let Some(r) = r.filter(|_| open) {
        // (Over its card: below the title row, inside the margins.)
        let card = r.response.rect;
        let card = egui::Rect::from_min_max(egui::pos2(card.left(), card.top() + top), egui::pos2(card.right() - 6.0, card.bottom() - 2.0));
        take_drops(app, ui, card);
    }
}

/// How far from the window's edge its edge must be pulled to put it away.
const AI_AWAY: f32 = 120.0;

fn body(app: &mut App, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(format!("💬 {}", t("ИИ", "AI"))).strong().size(15.0));
        let provs = app.settings.ai_providers.clone();
        if let Some(cur) = provider(app) {
            egui::ComboBox::from_id_salt("ai-model").selected_text(RichText::new(format!("{} · {}", cur.name, cur.model)).small()).truncate().width((ui.available_width() - ICONS_W).clamp(60.0, 170.0)).show_ui(ui, |ui| {
                for p in &provs {
                    if ui.selectable_label(p.id == cur.id, format!("{} · {}", p.name, p.model)).clicked() {
                        app.settings.ai_provider = p.id.clone();
                        app.save_settings();
                    }
                }
            });
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let n = app.ai.chats.len();
            let list_tip = format!("{} ({n})", t("Диалоги", "Talks"));
            let r = ui.add(egui::Button::new(RichText::new("☰")).frame(false).selected(app.ai.list_open));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Диалоги"));
            if r.on_hover_text(list_tip).clicked() {
                app.ai.list_open = !app.ai.list_open;
            }
            let r = ui.add_enabled(!app.ai.busy(), egui::Button::new("➕").frame(false));
            r.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Новый диалог"));
            if r.on_hover_text(t("Новый диалог (этот останется в списке ☰)", "A new talk (this one stays in the list ☰)")).on_disabled_hover_text(t("Модель ещё отвечает", "The model is still answering")).clicked() {
                app.ai.new_chat();
            }
            if ui.add(egui::Button::new("⚙").frame(false)).on_hover_text(t("Настройки ИИ", "AI settings")).clicked() {
                open_settings(app, ui.ctx());
            }
            if app.settings.ai_rag {
                let st = crate::ai::rag::status();
                let mut b = egui::Button::new("📚").frame(false);
                if st.error.is_some() {
                    b = egui::Button::new(RichText::new("📚").color(crate::ui::RED)).frame(false);
                }
                let tip = match (&st.error, st.left) {
                    (Some(e), _) => format!("{}\n{e}", t("Индекс модели: ошибка", "The model's index: an error")),
                    (None, 0) => format!("{} — {} {}", t("Индекс модели", "The model's index"), st.total, t("фрагментов", "pieces")),
                    (None, n) => format!("{} — {} {n}", t("Индекс модели", "The model's index"), t("индексируется, осталось", "indexing, left")),
                };
                if ui.add(b).on_hover_text(tip).clicked() {
                    app.ai.rag_window = !app.ai.rag_window;
                }
            }
        });
    });
    rag_window(app, ui.ctx());
    if app.settings.ai_providers.is_empty() {
        ui.add_space(20.0);
        ui.label(t("Подключите модель: локальную через Ollama или сервис (OpenAI-совместимый, Anthropic).", "Connect a model: a local one through Ollama, or a service (OpenAI-compatible, Anthropic)."));
        ui.add_space(6.0);
        if ui.button(t("Открыть настройки ИИ", "Open the AI settings")).clicked() {
            open_settings(app, ui.ctx());
        }
        return;
    }
    if app.settings.ai_run {
        ui.label(RichText::new(t("⚠ Модели разрешено выполнять запросы", "⚠ The model may run queries")).small().color(crate::ui::RED));
    }
    ui.separator();
    if app.ai.list_open {
        chats_list(app, ui);
        return;
    }
    // The talk's name over it (more than one kept).
    if app.ai.chats.len() > 1 || app.ai.chats.iter().any(|m| m.id != app.ai.chat_id) {
        let meta = app.ai.chats.iter().find(|m| m.id == app.ai.chat_id).cloned().unwrap_or_default();
        let name = chat_title(&meta, Some(&app.ai.history));
        if ui.add(egui::Label::new(RichText::new(format!("💬 {name}")).small().weak()).truncate().sense(egui::Sense::click())).on_hover_text(t("Щелчок — список диалогов", "Click: the talks' list")).clicked() {
            app.ai.list_open = true;
        }
    }
    // The input at the bottom; the talk above it.
    // (Taller by a row of the files put to the next message.)
    // (As tall as it was last frame: code put in, files, its text grown.)
    let hid = egui::Id::new("ai-input-h");
    let input_h: f32 = ui.data(|d| d.get_temp(hid)).unwrap_or(110.0);
    // (The separator above it counted in, and the gap before it.)
    let talk_h = (ui.available_height() - input_h - ui.spacing().item_spacing.y).max(80.0);
    egui::ScrollArea::vertical().id_salt("ai-talk").max_height(talk_h).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        talk(app, ui);
    });
    let top = ui.cursor().top();
    ui.separator();
    input(app, ui);
    let got = ui.cursor().top() - ui.spacing().item_spacing.y - top;
    if (got - input_h).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(hid, got));
        ui.ctx().request_repaint();
    }
}

fn open_settings(app: &mut App, ctx: &egui::Context) {
    app.settings_open = true;
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), crate::dialogs::AI_PAGE));
}

fn talk(app: &mut App, ui: &mut egui::Ui) {
    let h = app.ai.history.clone();
    let user_fill = ui.visuals().selection.bg_fill.gamma_multiply(0.35);
    let mut notes = app.ai.notes.iter().peekable();
    for (k, m) in h.iter().enumerate() {
        while let Some((at, n)) = notes.peek() {
            if *at > k {
                break;
            }
            ui.label(RichText::new(format!("⚠ {n}")).color(crate::ui::RED));
            notes.next();
        }
        match m.role {
            Role::User => {
                ui.add_space(6.0);
                egui::Frame::NONE.fill(user_fill).corner_radius(6).inner_margin(egui::Margin::symmetric(8, 6)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if !m.text.trim().is_empty() {
                        crate::notebook_ui::markdown(ui, &m.text);
                    }
                    if !m.images.is_empty() || !m.docs.is_empty() {
                        ui.horizontal_wrapped(|ui| {
                            for i in &m.images {
                                ui.label(RichText::new(format!("🖼 {}", i.name)).small());
                            }
                            for d in m.docs.iter().filter(|d| !is_snippet(&d.name)) {
                                let r = ui.label(RichText::new(format!("📄 {}", d.name)).small());
                                r.on_hover_text(RichText::new(d.text.chars().take(1500).collect::<String>()).monospace().small());
                            }
                        });
                    }
                    for (j, d) in m.docs.iter().enumerate().filter(|(_, d)| is_snippet(&d.name)) {
                        code_bubble(ui, egui::Id::new(("ai-said-code", k, j)), &d.text, false);
                    }
                });
            }
            Role::Assistant => {
                ui.add_space(4.0);
                if !m.text.trim().is_empty() {
                    crate::notebook_ui::markdown(ui, &m.text);
                }
                for c in &m.calls {
                    let args = c.args.to_string();
                    let short: String = args.chars().take(70).collect();
                    ui.label(RichText::new(format!("⚙ {} {short}{}", c.name, if args.chars().count() > 70 { "…" } else { "" })).small().weak()).on_hover_text(args.chars().take(3000).collect::<String>());
                }
            }
            Role::Tool => {
                let id = ui.id().with(("ai-tool", k));
                egui::CollapsingHeader::new(RichText::new(format!("↳ {}", m.name)).small().weak()).id_salt(id).default_open(false).show(ui, |ui| {
                    let s: String = m.text.chars().take(6000).collect();
                    ui.label(RichText::new(s).small().monospace());
                });
            }
        }
    }
    for (_, n) in notes {
        ui.label(RichText::new(format!("⚠ {n}")).color(crate::ui::RED));
    }
    if app.ai.busy() {
        if !app.ai.streaming.is_empty() {
            crate::notebook_ui::markdown(ui, &app.ai.streaming);
        }
        ui.horizontal(|ui| {
            ui.spinner();
            if let Some(l) = &app.ai.turn {
                crate::app::stopwatch_label(ui, l.since, true);
            }
        });
    }
    // Documents it wrote.
    let files = app.ai.files.clone();
    for f in files {
        ui.horizontal(|ui| {
            let name = f.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
            if ui.button(format!("📄 {name}")).on_hover_text(f.display().to_string()).clicked() {
                open_path(&f);
            }
            if ui.small_button(t("папка", "folder")).clicked() {
                if let Some(d) = f.parent() {
                    open_path(d);
                }
            }
        });
    }
}

/// Files dropped on the window while the chat is open: put to the next
/// message (a frame over the chat while they're held over the window).
fn take_drops(app: &mut App, ui: &egui::Ui, rect: egui::Rect) {
    let (hovering, dropped): (bool, Vec<std::path::PathBuf>) = ui.ctx().input(|i| (!i.raw.hovered_files.is_empty(), i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect()));
    // (The import window takes its own.)
    if app.import.is_some() {
        return;
    }
    if hovering {
        let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("ai-drop")));
        let c = ui.visuals().selection.stroke.color;
        p.rect(rect.shrink(2.0), crate::ui::SHEET_R, ui.visuals().panel_fill.gamma_multiply(0.92), egui::Stroke::new(2.0, c), egui::StrokeKind::Inside);
        p.text(rect.center(), egui::Align2::CENTER_CENTER, format!("📎 {}", t("Отпустите — приложить к сообщению", "Let go to put it to the message")), egui::FontId::proportional(15.0), c);
        p.text(rect.center() + egui::vec2(0.0, 22.0), egui::Align2::CENTER_CENTER, t("картинки, текст, PDF, Word, Excel, PowerPoint", "pictures, text, PDF, Word, Excel, PowerPoint"), egui::FontId::proportional(12.0), ui.visuals().weak_text_color());
    }
    for path in dropped {
        match crate::ai::attach::read(&path) {
            Ok(g) => {
                // (Into the index too, whole.)
                if matches!(g, crate::ai::attach::Got::Text { .. }) {
                    index_file(app, &path);
                }
                app.ai.attached.retain(|x| x.name() != g.name());
                app.ai.attached.push(g);
            }
            Err(e) => app.toast(format!("{}: {e}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default())),
        }
        app.ai.focus = true;
    }
}

fn input(app: &mut App, ui: &mut egui::Ui) {
    // Code from the editor, folded, above the input.
    let mut gone = None;
    for (k, code) in app.ai.snippets.iter().enumerate() {
        if code_bubble(ui, egui::Id::new(("ai-snippet", k, code.len())), code, true) {
            gone = Some(k);
        }
        ui.add_space(4.0);
    }
    if let Some(k) = gone {
        app.ai.snippets.remove(k);
    }
    // What goes with the next message.
    if !app.ai.attached.is_empty() {
        let mut gone = None;
        ui.horizontal_wrapped(|ui| {
            for (k, g) in app.ai.attached.iter().enumerate() {
                let (icon, tip) = match g {
                    crate::ai::attach::Got::Image(i) => ("🖼", format!("{} · {} KB", i.mime, i.data.len() * 3 / 4 / 1024)),
                    crate::ai::attach::Got::Text { text, cut, .. } => ("📄", format!("{} {}{}", text.chars().count(), t("символов", "characters"), if *cut { t(" (обрезан)", " (cut)") } else { "" })),
                };
                egui::Frame::NONE.fill(ui.visuals().widgets.inactive.weak_bg_fill).corner_radius(4).inner_margin(egui::Margin::symmetric(6, 2)).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new(format!("{icon} {}", g.name())).small()).on_hover_text(tip);
                    if ui.add(egui::Button::new(RichText::new("✕").small()).frame(false)).on_hover_text(t("Убрать", "Remove")).clicked() {
                        gone = Some(k);
                    }
                });
            }
        });
        if let Some(k) = gone {
            app.ai.attached.remove(k);
        }
    }
    let id = egui::Id::new("ai-input");
    let enter = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift) && ui.memory(|m| m.has_focus(id));
    if enter {
        // (The Enter itself not typed in.)
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
    }
    // (On the side panel's ground, a shade darker; a long text scrolls in
    // it, not past the chat's bottom.)
    // (Dark grey, its outline grey too, a shade lighter when in it.)
    let vis = ui.visuals().clone();
    let ground = crate::ui::card(&vis);
    let line = crate::themes::mix(ground, vis.text_color(), 0.22);
    let line_on = crate::themes::mix(ground, vis.text_color(), 0.42);
    let r = ui
        .scope(|ui| {
            let v = ui.visuals_mut();
            v.extreme_bg_color = ground;
            v.widgets.inactive.bg_stroke = egui::Stroke::new(1.0, line);
            v.widgets.hovered.bg_stroke = egui::Stroke::new(1.0, line_on);
            v.selection.stroke = egui::Stroke::new(1.0, line_on);
            egui::ScrollArea::vertical().id_salt("ai-input-scroll").max_height(INPUT_MAX).stick_to_bottom(true).show(ui, |ui| {
                ui.add(egui::TextEdit::multiline(&mut app.ai.draft).id(id).desired_rows(3).desired_width(f32::INFINITY).hint_text(t("Спросите о коде, ошибке, данных… (Enter — отправить, Shift+Enter — перенос)", "Ask about the code, an error, the data… (Enter: send, Shift+Enter: new line)")))
            })
            .inner
        })
        .inner;
    if app.ai.focus {
        r.request_focus();
        app.ai.focus = false;
    }
    ui.horizontal(|ui| {
        if app.ai.busy() {
            if ui.button(format!("■ {}", t("Стоп", "Stop"))).clicked() {
                stop(app);
            }
        } else if {
            let ready = !app.ai.draft.trim().is_empty() || !app.ai.attached.is_empty() || !app.ai.snippets.is_empty();
            ui.add_enabled(ready, egui::Button::new(format!("➤ {}", t("Отправить", "Send")))).clicked() || enter && ready
        } {
            let text = std::mem::take(&mut app.ai.draft);
            send(app, text.trim().to_string());
        }
        let k = crate::keys::label(&app.settings.keys, crate::keys::Cmd::Ai);
        ui.label(RichText::new(format!("{k} — {}", t("код из редактора", "code from the editor"))).small().weak());
    });
}

/// A file or folder in its program.
pub fn open_path(p: &std::path::Path) {
    #[cfg(target_os = "windows")]
    let r = std::process::Command::new("explorer").arg(p).spawn();
    #[cfg(target_os = "macos")]
    let r = std::process::Command::new("open").arg(p).spawn();
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let r = std::process::Command::new("xdg-open").arg(p).spawn();
    let _ = r;
}

/// Over a tab's code the model changed: keep it, or take it back.
pub fn edit_bar(app: &mut App, ui: &mut egui::Ui, tab_id: &str) {
    let Some(e) = app.rt.get(tab_id).and_then(|r| r.ai_edit.clone()) else { return };
    // (Changed by hand since: taken as kept.)
    let now = app.session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == tab_id).map(|tb| match (&e.cell, &tb.notebook) {
        (Some(c), Some(nb)) => nb.cells.iter().find(|x| x.id == *c).map(|x| x.text.clone()).unwrap_or_default(),
        _ => tb.text.clone(),
    });
    if now.as_deref() != Some(e.after.as_str()) {
        if let Some(r) = app.rt.get_mut(tab_id) {
            r.ai_edit = None;
        }
        return;
    }
    let green = Color32::from_rgb(80, 200, 110);
    let mut keep = false;
    let mut undo = false;
    egui::Frame::NONE.fill(green.gamma_multiply(0.15)).corner_radius(4).inner_margin(egui::Margin::symmetric(8, 4)).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            keep = ui.button(format!("✔ {}", t("Оставить", "Keep"))).clicked();
            undo = ui.button(format!("↶ {}", t("Вернуть как было", "Take it back"))).clicked();
            ui.label(RichText::new(format!("💬 {}", if e.cell.is_some() { t("ИИ изменил блок", "The AI changed a cell") } else { t("ИИ изменил код (отмечено зелёным)", "The AI changed the code (marked green)") })));
        });
    });
    if keep || undo {
        if undo {
            for tb in app.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).filter(|tb| tb.id == tab_id) {
                match (&e.cell, &mut tb.notebook) {
                    (Some(c), Some(nb)) => {
                        if let Some(x) = nb.cells.iter_mut().find(|x| x.id == *c) {
                            x.text = e.before.clone();
                        }
                    }
                    _ => tb.text = e.before.clone(),
                }
            }
            app.touch();
        }
        if let Some(r) = app.rt.get_mut(tab_id) {
            r.ai_edit = None;
            r.ed.ai_marks.clear();
        }
    }
}

// --- Settings ---

/// Models' lists asked of the providers (by provider's id).
fn model_lists() -> &'static Mutex<std::collections::HashMap<String, Result<Vec<String>, String>>> {
    static M: OnceLock<Mutex<std::collections::HashMap<String, Result<Vec<String>, String>>>> = OnceLock::new();
    M.get_or_init(Default::default)
}

fn fetch_models(p: &Provider, key: Option<String>, ctx: &egui::Context) {
    let (p, ctx) = (p.clone(), ctx.clone());
    model_lists().lock().unwrap().insert(p.id.clone(), Ok(vec![t("загрузка…", "loading…").to_string()]));
    std::thread::spawn(move || {
        let r = ai::models(&p, key.as_deref());
        model_lists().lock().unwrap().insert(p.id.clone(), r);
        ctx.request_repaint();
    });
}

pub fn settings_page(ui: &mut egui::Ui, s: &mut crate::config::Settings) {
    let ctx = ui.ctx().clone();
    ui.label(t("Модели, с которыми можно говорить о коде: локальные через Ollama или внешние сервисы. Модель видит вкладки, результаты, схемы баз (таблицы, ключи), доски и дашборды — внешнему сервису уходит то, что она запросит.", "Models to talk about the code with: local ones through Ollama, or services. The model sees the tabs, results, the databases' schemas (tables, keys), boards and dashboards: a service gets what it asks for."));
    ui.add_space(8.0);
    let mut remove = None;
    let n = s.ai_providers.len();
    for k in 0..n {
        let p = &mut s.ai_providers[k];
        let active = s.ai_provider == p.id || s.ai_provider.is_empty() && k == 0;
        egui::Frame::group(ui.style()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                if ui.radio(active, "").on_hover_text(t("Эта — в работе", "This one in use")).clicked() {
                    s.ai_provider = s.ai_providers[k].id.clone();
                }
                let p = &mut s.ai_providers[k];
                ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(160.0).hint_text(t("название", "name")));
                egui::ComboBox::from_id_salt(("ai-api", k)).selected_text(p.api.label()).show_ui(ui, |ui| {
                    for a in Api::ALL {
                        ui.selectable_value(&mut p.api, a, a.label());
                    }
                });
                if ui.add(crate::ui::tinted(t("Удалить", "Delete").into(), crate::ui::RED)).clicked() {
                    remove = Some(k);
                }
            });
            let p = &mut s.ai_providers[k];
            egui::Grid::new(("ai-prov", k)).num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
                ui.label(t("Адрес", "Address"));
                ui.add(egui::TextEdit::singleline(&mut p.url).desired_width(340.0).hint_text(p.api.default_url()));
                ui.end_row();
                if p.api.wants_key() {
                    ui.label(t("Ключ API", "API key"));
                    key_field(ui, p);
                    ui.end_row();
                }
                ui.label(t("Модель", "Model"));
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut p.model).desired_width(240.0).hint_text(t("имя модели", "the model's name")));
                    let list = model_lists().lock().unwrap().get(&p.id).cloned();
                    egui::ComboBox::from_id_salt(("ai-models", k)).selected_text("▾").width(30.0).show_ui(ui, |ui| match &list {
                        Some(Ok(v)) => {
                            for m in v {
                                if ui.selectable_label(p.model == *m, m).clicked() {
                                    p.model = m.clone();
                                }
                            }
                        }
                        Some(Err(e)) => {
                            ui.label(RichText::new(e).color(crate::ui::RED));
                        }
                        None => {
                            ui.label(t("Нажмите «Список моделей»", "Press \"Models\""));
                        }
                    });
                    if ui.button(t("⟳ Список моделей", "⟳ Models")).clicked() {
                        let key = if p.api.wants_key() { p.key() } else { None };
                        fetch_models(p, key, &ctx);
                    }
                });
                ui.end_row();
            });
            if let Some(Err(e)) = model_lists().lock().unwrap().get(&p.id) {
                ui.label(RichText::new(e).small().color(crate::ui::RED));
            }
        });
        ui.add_space(4.0);
    }
    if let Some(k) = remove {
        let p = s.ai_providers.remove(k);
        crate::secrets::remove(&p.key_id());
        if s.ai_provider == p.id {
            s.ai_provider = s.ai_providers.first().map(|p| p.id.clone()).unwrap_or_default();
        }
    }
    ui.horizontal(|ui| {
        ui.label(t("Добавить:", "Add:"));
        for a in Api::ALL {
            if ui.button(a.label()).clicked() {
                let p = Provider { id: crate::db::new_id(), name: a.label().into(), api: a, url: String::new(), model: String::new() };
                if s.ai_providers.is_empty() {
                    s.ai_provider = p.id.clone();
                }
                s.ai_providers.push(p);
            }
        }
    });
    ui.add_space(14.0);
    ui.separator();
    ui.checkbox(&mut s.ai_run, RichText::new(t("Разрешить модели выполнять запросы и изменять базу", "Let the model run queries and change the database")).strong());
    ui.label(
        RichText::new(t(
            "⚠ Включайте, только если понимаете риски: модель может ошибиться или понять задачу не так и выполнить запрос, который изменит или удалит данные, нагрузит сервер, а данные из базы уйдут в модель (во внешний сервис — если она внешняя). Запросы идут в отдельной сессии от её имени. По умолчанию выключено: модель только читает то, что приложение уже знает, и пишет код, а запускаете его вы.",
            "⚠ Turn it on only if you understand the risks: the model may err or take the task wrong and run a query that changes or deletes data or loads the server, and the database's data go to the model (to a service, if it's one). Its queries run in a session of their own. Off by default: the model only reads what the app already knows and writes code; you run it.",
        ))
        .small()
        .color(crate::ui::RED),
    );
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(t("Папка для документов", "Documents' folder"));
        let mut d = s.ai_docs.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
        let def = dirs::document_dir().unwrap_or_default().join("zapros");
        if ui.add(egui::TextEdit::singleline(&mut d).desired_width(320.0).hint_text(def.display().to_string())).changed() {
            s.ai_docs = (!d.trim().is_empty()).then(|| PathBuf::from(d.trim()));
        }
    });
    ui.add_space(6.0);
    ui.label(RichText::new(format!("{} {}", t("Свои заметки модель хранит в", "The model keeps its own notes in"), crate::config::data_dir().join("ai").join("notes.json").display())).small().weak());
    ui.add_space(14.0);
    ui.separator();
    ui.checkbox(&mut s.ai_rag, RichText::new(t("Индекс для поиска по смыслу (RAG)", "An index to search by meaning (RAG)")).strong());
    ui.label(
        RichText::new(t(
            "Модель сможет искать по смыслу во всём, что знает приложение: таблицы и функции подключений, код вкладок и блокнотов, свои заметки, а ещё файлы, брошенные в чат, и документы, которые она написала. Индекс хранится на этом компьютере; тексты уходят в модель эмбеддингов (во внешний сервис — если она там). Что в индексе и что из него убрать — кнопка 📚 в чате.",
            "The model can search by meaning in all the app knows: the connections' tables and functions, the tabs' and notebooks' code, its notes, and files dropped on the chat and documents it wrote. The index is kept on this computer; the texts go to the embedding model (to a service, if it's there). What's in it and taking things out: the 📚 button in the chat.",
        ))
        .small()
        .weak(),
    );
    ui.add_enabled_ui(s.ai_rag, |ui| {
        egui::Grid::new("ai-embed").num_columns(2).spacing([10.0, 6.0]).show(ui, |ui| {
            ui.label(t("Где", "Where"));
            let usable: Vec<Provider> = s.ai_providers.iter().filter(|p| p.api != Api::Anthropic).cloned().collect();
            let cur = usable.iter().find(|p| p.id == s.ai_embed_provider).map(|p| p.name.clone()).unwrap_or_else(|| t("как у чата", "as the chat's").to_string());
            egui::ComboBox::from_id_salt("ai-embed-prov").selected_text(cur).width(240.0).show_ui(ui, |ui| {
                ui.selectable_value(&mut s.ai_embed_provider, String::new(), t("как у чата", "as the chat's"));
                for p in &usable {
                    ui.selectable_value(&mut s.ai_embed_provider, p.id.clone(), format!("{} · {}", p.name, p.api.label()));
                }
            });
            ui.end_row();
            ui.label(t("Модель эмбеддингов", "Embedding model"));
            ui.add(egui::TextEdit::singleline(&mut s.ai_embed_model).desired_width(240.0).hint_text(EMBED_MODEL));
            ui.end_row();
        });
        ui.label(RichText::new(t("Для Ollama: ollama pull nomic-embed-text (или bge-m3 — лучше для русского). У Anthropic такой модели нет.", "For Ollama: ollama pull nomic-embed-text (or bge-m3, better for Russian). Anthropic has none.")).small().weak());
        if embedder(s).is_none() {
            ui.label(RichText::new(t("⚠ Нужен провайдер Ollama или OpenAI-совместимый", "⚠ An Ollama or OpenAI-compatible provider is needed")).small().color(crate::ui::RED));
        }
    });
}

/// The key: typed, then saved with the passwords (never in the settings).
fn key_field(ui: &mut egui::Ui, p: &Provider) {
    let id = egui::Id::new(("ai-key", &p.id));
    let (mut typed, saved): (String, Option<bool>) = ui.data(|d| d.get_temp(id)).unwrap_or_default();
    let saved = saved.unwrap_or_else(|| p.key().is_some());
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut typed).password(true).desired_width(240.0).hint_text(if saved { t("сохранён — введите, чтобы заменить", "saved: type to replace") } else { t("ключ", "the key") }));
        if ui.add_enabled(!typed.trim().is_empty(), egui::Button::new(t("Сохранить ключ", "Save the key"))).clicked() {
            let _ = crate::secrets::set(&p.key_id(), typed.trim());
            typed.clear();
            ui.data_mut(|d| d.insert_temp(id, (String::new(), Some(true))));
            return;
        }
        if saved {
            ui.label(RichText::new("✔").color(Color32::from_rgb(80, 180, 90)));
        }
        ui.data_mut(|d| d.insert_temp(id, (typed.clone(), Some(saved))));
    });
}

// --- The index ---

const EMBED_MODEL: &str = "nomic-embed-text";

/// The embedding model as set (none: no provider that has one).
pub fn embedder(s: &crate::config::Settings) -> Option<crate::ai::rag::Embedder> {
    let p = s.ai_providers.iter().find(|p| p.id == s.ai_embed_provider).or_else(|| s.ai_providers.iter().find(|p| p.id == s.ai_provider)).or(s.ai_providers.first())?.clone();
    if p.api == Api::Anthropic {
        return None;
    }
    let key = if p.api.wants_key() { p.key() } else { None };
    let model = if s.ai_embed_model.trim().is_empty() { EMBED_MODEL.to_string() } else { s.ai_embed_model.trim().to_string() };
    Some(crate::ai::rag::Embedder { provider: p, key, model })
}

/// Taken out of the index by hand.
fn off(app: &App, key: &str) -> bool {
    crate::ai::rag::parts_of(key).iter().any(|p| app.settings.ai_rag_off.contains(p))
}

/// What the app knows, as the index's pieces: the databases' tables and
/// functions (what the hints know), the tabs' code, the model's notes.
pub fn knowledge(app: &App) -> Vec<crate::ai::rag::Piece> {
    use crate::ai::rag::{Piece, cut};
    let mut out = Vec::new();
    for spec in &app.conns.list {
        let c = &spec.id;
        let h = app.hints_of(Some(c));
        let title = spec.title();
        for r in h.rels.iter().filter(|r| !r.written) {
            let cols: Vec<String> = r.cols.iter().map(|(n, ty)| if ty.is_empty() { n.clone() } else { format!("{n} {}", ty.to_lowercase()) }).collect();
            let mut text = format!("table {}.{} ({})", r.schema, r.name, cols.join(", "));
            for k in h.keys.iter().filter(|k| k.table.eq_ignore_ascii_case(&r.name) && k.schema.eq_ignore_ascii_case(&r.schema)) {
                if k.ref_table.is_empty() {
                    text.push_str(&format!(" primary key({})", k.cols.join(",")));
                } else {
                    text.push_str(&format!(" foreign key({}) -> {}.{}", k.cols.join(","), k.ref_table, k.ref_cols.join(",")));
                }
            }
            out.push(Piece { key: format!("db/{c}/{}/{}", r.schema, r.name), title: format!("{title} · {}.{}", r.schema, r.name), text });
        }
        for f in h.routines.iter() {
            let name = if f.package.is_empty() { f.name.clone() } else { format!("{}.{}", f.package, f.name) };
            let args: Vec<String> = f.args.iter().map(|a| format!("{}{} {}", if a.mode.is_empty() { String::new() } else { format!("{} ", a.mode.to_lowercase()) }, a.name, a.ty.to_lowercase()).trim().to_string()).collect();
            out.push(Piece { key: format!("db/{c}/{}/fn:{name}", f.schema), title: format!("{title} · {}.{name}", f.schema), text: format!("function {}.{name}({})", f.schema, args.join(", ")) });
        }
    }
    for ws in &app.session.workspaces {
        for tb in ws.tabs.iter().filter(|tb| tb.board.is_none() && tb.dash.is_none() && tb.compare.is_none()) {
            let text = match tb.notebook.as_ref().filter(|n| n.on) {
                Some(nb) => nb.cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>().join("\n\n"),
                None => tb.full_text(),
            };
            let title = format!("{} / {}", if ws.name.is_empty() { "—" } else { &ws.name }, crate::ui::tab_title(tb));
            for (n, t) in cut(&text, 1500).into_iter().enumerate() {
                out.push(Piece { key: format!("tab/{}#{n}", tb.id), title: title.clone(), text: t });
            }
        }
    }
    for (k, v) in tools::notes() {
        out.push(Piece { key: format!("note/{k}"), title: format!("note {k}"), text: v });
    }
    out.retain(|p| !off(app, &p.key));
    out
}

/// Every half a minute: what the app knows, sent if changed.
fn rag_tick(app: &mut App) {
    if !app.settings.ai_rag || app.ai.rag_at.is_some_and(|t| t.elapsed().as_secs() < 30) {
        return;
    }
    app.ai.rag_at = Some(Instant::now());
    let Some(e) = embedder(&app.settings) else { return };
    let pieces = knowledge(app);
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    e.model.hash(&mut h);
    e.provider.url.hash(&mut h);
    for p in &pieces {
        p.key.hash(&mut h);
        p.text.hash(&mut h);
    }
    let fp = h.finish();
    if fp != app.ai.rag_sent {
        app.ai.rag_sent = fp;
        crate::ai::rag::sync(pieces, e);
    }
}

/// Sent again at once (a part put back, the model changed).
fn rag_now(app: &mut App) {
    app.ai.rag_sent = 0;
    app.ai.rag_at = None;
}

/// A file's whole text into the index (the index on).
pub fn index_file(app: &App, path: &std::path::Path) {
    if !app.settings.ai_rag {
        return;
    }
    let Some(e) = embedder(&app.settings) else { return };
    if let Ok(crate::ai::attach::Got::Text { name, text, .. }) = crate::ai::attach::read_whole(path) {
        crate::ai::rag::add_file(&name, &text, e);
    }
}

/// What's in the index, by part, each to be taken out; what was taken out,
/// to be put back.
fn rag_window(app: &mut App, ctx: &egui::Context) {
    if !app.ai.rag_window {
        return;
    }
    let st = crate::ai::rag::status();
    let mut open = true;
    let mut out: Option<(String, bool)> = None;
    let mut back: Option<String> = None;
    let mut clear = false;
    egui::Window::new(format!("📚 {}", t("Индекс модели", "The model's index"))).id(egui::Id::new("ai-rag")).open(&mut open).default_size([440.0, 520.0]).collapsible(false).show(ctx, |ui| {
        match (&st.error, st.left) {
            (Some(e), _) => {
                ui.label(RichText::new(format!("⚠ {e}")).color(crate::ui::RED));
            }
            (None, 0) => {
                ui.label(format!("{} {} {}", t("В индексе:", "In the index:"), st.total, t("фрагментов", "pieces")));
            }
            (None, n) => {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label(format!("{} {n}", t("Индексируется, осталось", "Indexing, left")));
                });
            }
        }
        if st.stale > 0 {
            ui.label(RichText::new(format!("{} {} {}", st.stale, t("фрагментов другой модели — переиндексируются", "pieces of another model: re-indexed"), "")).small().weak());
        }
        ui.label(RichText::new(t("Убранное (🗑) не индексируется снова, пока вы его не вернёте. Файлы, брошенные в чат, и документы, которые пишет модель, попадают сюда сами.", "What's taken out (🗑) isn't indexed again until put back. Files dropped on the chat and the model's documents come here by themselves.")).small().weak());
        ui.separator();
        let row = |ui: &mut egui::Ui, label: String, n: usize, key: &str, keep_off: bool, out: &mut Option<(String, bool)>| {
            ui.horizontal(|ui| {
                ui.label(label);
                ui.label(RichText::new(n.to_string()).small().weak());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add(egui::Button::new("🗑").frame(false)).on_hover_text(t("Убрать из индекса", "Take out of the index")).clicked() {
                        *out = Some((key.to_string(), keep_off));
                    }
                });
            });
        };
        egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
            let parts = &st.parts;
            // Connections, their schemas inside.
            let conns: Vec<(&String, &usize)> = parts.iter().filter(|(k, _)| k.starts_with("db/") && k.matches('/').count() == 2).collect();
            if !conns.is_empty() {
                ui.label(RichText::new(t("Подключения", "Connections")).strong());
            }
            for (k, n) in conns {
                let id = &k[3..k.len() - 1];
                let name = app.spec(id).map(|s| s.title()).unwrap_or_else(|| id.to_string());
                egui::CollapsingHeader::new(format!("🗄 {name}  ·  {n}")).id_salt(("rag-conn", k)).show(ui, |ui| {
                    row(ui, t("Всё подключение", "The whole connection").to_string(), *n, k, true, &mut out);
                    for (sk, sn) in parts.iter().filter(|(s, _)| s.starts_with(k.as_str()) && s.len() > k.len()) {
                        row(ui, format!("📁 {}", &sk[k.len()..sk.len() - 1]), *sn, sk, true, &mut out);
                    }
                });
            }
            let tabs: Vec<(&String, &usize)> = parts.iter().filter(|(k, _)| k.starts_with("tab/")).collect();
            if !tabs.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(t("Вкладки и блокноты", "Tabs and notebooks")).strong());
            }
            for (k, n) in tabs {
                let id = &k[4..];
                let name = app.session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == id).map(crate::ui::tab_title).unwrap_or_else(|| id.to_string());
                row(ui, format!("📝 {name}"), *n, k, true, &mut out);
            }
            let files: Vec<(&String, &usize)> = parts.iter().filter(|(k, _)| k.starts_with("file/")).collect();
            if !files.is_empty() {
                ui.add_space(4.0);
                ui.label(RichText::new(t("Файлы и документы", "Files and documents")).strong());
            }
            for (k, n) in files {
                row(ui, format!("📄 {}", &k[5..]), *n, k, false, &mut out);
            }
            if let Some(n) = parts.get("note/") {
                ui.add_space(4.0);
                row(ui, format!("🗒 {}", t("Заметки модели", "The model's notes")), *n, "note/", true, &mut out);
            }
            if !app.settings.ai_rag_off.is_empty() {
                ui.add_space(6.0);
                ui.separator();
                ui.label(RichText::new(t("Убрано из индекса", "Taken out of the index")).strong());
                for k in app.settings.ai_rag_off.clone() {
                    let name = if let Some(r) = k.strip_prefix("db/") {
                        let mut it = r.split('/');
                        let c = it.next().unwrap_or("");
                        let s = it.next().unwrap_or("");
                        let cn = app.spec(c).map(|s| s.title()).unwrap_or_else(|| c.to_string());
                        if s.is_empty() { format!("🗄 {cn}") } else { format!("📁 {cn} · {s}") }
                    } else if let Some(id) = k.strip_prefix("tab/") {
                        format!("📝 {}", app.session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == id).map(crate::ui::tab_title).unwrap_or_else(|| id.to_string()))
                    } else {
                        format!("🗒 {}", t("Заметки модели", "The model's notes"))
                    };
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(name).weak());
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(t("↺ Вернуть", "↺ Put back")).clicked() {
                                back = Some(k.clone());
                            }
                        });
                    });
                }
            }
        });
        ui.separator();
        ui.horizontal(|ui| {
            if ui.button(t("Переиндексировать всё", "Index all again")).on_hover_text(t("Стереть индекс и собрать заново (файлы из чата при этом уйдут)", "Wipe the index and gather it again (files from the chat go too)")).clicked() {
                clear = true;
            }
        });
    });
    if let Some((k, keep_off)) = out {
        crate::ai::rag::remove(&k);
        if keep_off && !app.settings.ai_rag_off.contains(&k) {
            app.settings.ai_rag_off.push(k);
            app.save_settings();
        }
    }
    if let Some(k) = back {
        app.settings.ai_rag_off.retain(|x| *x != k);
        app.save_settings();
        rag_now(app);
    }
    if clear {
        crate::ai::rag::remove("");
        rag_now(app);
    }
    if !open {
        app.ai.rag_window = false;
    }
    if st.left > 0 {
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    }
}

/// The talks, newest first: one opened, renamed or deleted; a new one.
fn chats_list(app: &mut App, ui: &mut egui::Ui) {
    let busy = app.ai.busy();
    ui.horizontal(|ui| {
        ui.label(RichText::new(t("Диалоги", "Talks")).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.add_enabled(!busy, egui::Button::new(format!("➕ {}", t("Новый диалог", "New talk")))).clicked() {
                app.ai.new_chat();
            }
        });
    });
    if busy {
        ui.label(RichText::new(t("Пока модель отвечает, переключиться нельзя", "No switching while the model answers")).small().weak());
    }
    ui.add_space(4.0);
    let mut list = app.ai.chats.clone();
    // (The one shown, not kept yet — it's empty: at the top too.)
    if !list.iter().any(|m| m.id == app.ai.chat_id) {
        list.insert(0, ChatMeta { id: app.ai.chat_id.clone(), updated: now(), ..Default::default() });
    }
    let mut open: Option<String> = None;
    let mut del: Option<String> = None;
    let mut renamed: Option<(String, String)> = None;
    egui::ScrollArea::vertical().id_salt("ai-chats").auto_shrink([false, false]).show(ui, |ui| {
        for m in &list {
            let current = m.id == app.ai.chat_id;
            let title = chat_title(m, if current { Some(&app.ai.history) } else { None });
            let fill = if current { ui.visuals().selection.bg_fill.gamma_multiply(0.35) } else { Color32::TRANSPARENT };
            egui::Frame::NONE.fill(fill).corner_radius(6.0).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if let Some((id, text)) = app.ai.rename.as_mut().filter(|(id, _)| *id == m.id) {
                    let r = ui.add(egui::TextEdit::singleline(text).desired_width(f32::INFINITY));
                    r.request_focus();
                    if ui.input(|i| i.key_pressed(egui::Key::Enter)) || r.lost_focus() {
                        renamed = Some((id.clone(), text.clone()));
                    }
                    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                        renamed = Some((String::new(), String::new()));
                    }
                    return;
                }
                if app.ai.del_ask.as_deref() == Some(&m.id) {
                    ui.label(format!("{} «{}»?", t("Удалить диалог", "Delete the talk"), title));
                    ui.horizontal(|ui| {
                        if ui.button(RichText::new(t("Удалить", "Delete")).color(crate::ui::RED)).clicked() {
                            del = Some(m.id.clone());
                        }
                        if ui.button(t("Отмена", "Cancel")).clicked() {
                            app.ai.del_ask = None;
                        }
                    });
                    return;
                }
                // (The name cut short with "…", the buttons kept clear of it.)
                let mut del_ask = None;
                let mut rename = None;
                let row = egui::Sides::new().shrink_left().truncate().show(
                    ui,
                    |ui| {
                        let mut txt = RichText::new(&title);
                        if current {
                            txt = txt.strong();
                        }
                        ui.add(egui::Label::new(txt).truncate().sense(egui::Sense::click()))
                    },
                    |ui| {
                        if ui.add_enabled(!(busy && current), egui::Button::new("🗑").frame(false)).on_hover_text(t("Удалить диалог", "Delete the talk")).clicked() {
                            del_ask = Some(m.id.clone());
                        }
                        if ui.add(egui::Button::new("✏").frame(false)).on_hover_text(t("Переименовать", "Rename")).clicked() {
                            rename = Some((m.id.clone(), title.clone()));
                        }
                    },
                );
                if del_ask.is_some() {
                    app.ai.del_ask = del_ask;
                }
                if rename.is_some() {
                    app.ai.rename = rename;
                }
                let row = egui::InnerResponse { response: row.0.clone(), inner: row.0 };
                let meta = if m.count == 0 { t("пустой", "empty").to_string() } else { format!("{} · {} {}", m.updated, m.count, t("сообщ.", "msgs")) };
                ui.label(RichText::new(meta).small().weak());
                if row.inner.clicked() && !busy {
                    open = Some(m.id.clone());
                }
                if row.inner.double_clicked() {
                    app.ai.rename = Some((m.id.clone(), title.clone()));
                }
            });
            ui.add_space(2.0);
        }
    });
    if let Some((id, text)) = renamed {
        if !id.is_empty() {
            // (The shown one renamed before it was kept: kept now.)
            if id == app.ai.chat_id && !app.ai.chats.iter().any(|m| m.id == id) {
                app.ai.chats.insert(0, ChatMeta { id: id.clone(), updated: now(), ..Default::default() });
            }
            app.ai.rename_chat(&id, &text);
        }
        app.ai.rename = None;
    }
    if let Some(id) = del {
        app.ai.delete_chat(&id);
        app.ai.del_ask = None;
    }
    if let Some(id) = open {
        app.ai.open_chat(&id);
    }
}

/// The header's icons on the right (☰ ➕ ⚙ 📚): the model's list keeps
/// clear of them.
const ICONS_W: f32 = 92.0;

/// The input's tallest (taller texts scroll in it).
const INPUT_MAX: f32 = 180.0;

/// Code put to a message is named so (shown as a code bubble).
const SNIPPET: &str = "‹/›";

fn snippet_name(code: &str) -> String {
    let n = code.lines().count();
    format!("{SNIPPET} {} · {n} {}", t("код", "code"), t("строк", "lines"))
}

fn is_snippet(name: &str) -> bool {
    name.starts_with(SNIPPET)
}

/// Code shown folded (its first line), unfolded on a click; with ✕ when
/// it may be taken away. Whether ✕ was clicked.
fn code_bubble(ui: &mut egui::Ui, id: egui::Id, code: &str, removable: bool) -> bool {
    let mut open: bool = ui.data(|d| d.get_temp(id)).unwrap_or(false);
    let mut gone = false;
    let v = ui.visuals().clone();
    let fill = crate::themes::mix(crate::ui::card(&v), Color32::BLACK, if v.dark_mode { 0.12 } else { 0.03 });
    let lines = code.lines().count();
    egui::Frame::NONE.fill(fill).stroke(egui::Stroke::new(1.0, v.widgets.noninteractive.bg_stroke.color)).corner_radius(6).inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let first = code.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        egui::Sides::new().shrink_left().truncate().show(
            ui,
            |ui| {
                ui.spacing_mut().item_spacing.x = 5.0;
                let arrow = if open { "▾" } else { "▸" };
                let head = ui.add(egui::Button::new(RichText::new(arrow).small()).frame(false)).on_hover_text(if open { t("Свернуть", "Fold") } else { t("Развернуть", "Unfold") });
                head.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, if open { "Свернуть код" } else { "Развернуть код" }));
                if head.clicked() {
                    open = !open;
                }
                ui.label(RichText::new(SNIPPET).small().color(crate::ui::BLUE));
                if !open {
                    let r = ui.add(egui::Label::new(RichText::new(&first).monospace().small()).truncate().sense(egui::Sense::click()));
                    if r.on_hover_text(t("Щелчок — развернуть", "Click: unfold")).clicked() {
                        open = true;
                    }
                }
            },
            |ui| {
                if removable && ui.add(egui::Button::new(RichText::new("✕").small()).frame(false)).on_hover_text(t("Убрать код из сообщения", "Take the code out of the message")).clicked() {
                    gone = true;
                }
                ui.label(RichText::new(format!("{lines} {}", t("строк", "lines"))).small().weak());
            },
        );
        if open {
            egui::ScrollArea::both().id_salt(id.with("scroll")).max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(code).monospace().small()).selectable(true).wrap_mode(egui::TextWrapMode::Extend));
            });
        }
    });
    ui.data_mut(|d| d.insert_temp(id, open));
    gone
}
