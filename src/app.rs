//! The window: workspaces and their tabs, connections and what they're
//! doing, results. Everything a database does happens on the connection's
//! own threads (db.rs); here events from them are taken in each frame.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender};

use crate::seats::Seat;
use crate::config::{self, Connections, Session, Settings, Tab, ThemePref, Workspace};
use crate::db::{Event, Kind, Obj, Outcome, Relation, Req, Spec, Stmt, Table, TxOp, What, Worker};
use crate::editor::{self, Action, EditorState};
use crate::i18n::t;
use crate::ran::How;
use crate::sql::check::{self, Issue, Known, Sev};
use crate::sql::{self, Dialect};

#[derive(Clone, Debug, PartialEq)]
pub enum ConnState {
    Connecting,
    Ready,
    Failed(String),
}

/// A connection in use: its two workers and what's known of its database.
pub struct Live {
    pub spec: Spec,
    pub pass: Arc<crate::pw::Pass>,
    /// What the server says of its term; when it runs out (Unix time).
    pub pw: crate::pw::Info,
    pub pw_until: Option<i64>,
    /// Where queries run, by session id ("" the common one, always here).
    pub seats: std::collections::BTreeMap<String, Seat>,
    /// Scripts' variables, the sessions' to share.
    pub scopes: crate::db::Scopes,
    pub meta: Worker,
    pub state: ConnState,
    pub version: String,
    pub rels: Arc<Vec<Relation>>,
    /// Functions and procedures with their parameters.
    pub routines: Arc<Vec<crate::db::Routine>>,
    pub known: Arc<Known>,
    pub rels_version: u64,
    pub rels_loading: bool,
    /// Primary and foreign keys (for the boards).
    pub keys: Arc<Vec<crate::db::Constraint>>,
    /// Tables' partitions, asked for as hints want them.
    pub parts: Arc<crate::sql::complete::Parts>,
    pub parts_asked: HashMap<(String, String), std::time::Instant>,
    /// Columns' values seen (see editor::want_values), asked for when.
    pub values: Arc<crate::sql::complete::Values>,
    pub values_asked: HashMap<(String, String, String), std::time::Instant>,
    /// What the server says of tables, asked for as their cards want it.
    pub about: Arc<crate::sql::complete::Abouts>,
    pub about_asked: HashMap<(String, String), std::time::Instant>,
}

/// Tables and routines for hints, as last loaded.
#[derive(Clone, Default)]
pub struct Hints {
    pub rels: Arc<Vec<Relation>>,
    pub routines: Arc<Vec<crate::db::Routine>>,
    pub keys: Arc<Vec<crate::db::Constraint>>,
    /// Tables' partitions (only while connected: they change daily).
    pub parts: Arc<crate::sql::complete::Parts>,
    /// Columns' values (only while connected).
    pub values: Arc<crate::sql::complete::Values>,
    /// What the server says of tables (only while connected).
    pub about: Arc<crate::sql::complete::Abouts>,
}

/// `Hints` on the disk.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
struct HintsFile {
    rels: Vec<Relation>,
    routines: Vec<crate::db::Routine>,
    keys: Vec<crate::db::Constraint>,
}

fn hints_file(conn: &str) -> std::path::PathBuf {
    let safe: String = conn.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
    config::data_dir().join("hints").join(format!("{safe}.json"))
}

/// After the user says what becomes of uncommitted changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TxThen {
    AutoOn,
    Disconnect,
    Reconnect,
    Quit,
}

/// Closing with queries still running: what's being done about them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuitAsk {
    /// Asked what to do.
    Ask,
    /// Waiting for them to end (since when).
    Waiting(Instant),
    /// Stopped; waiting a little for the servers to say so (since when).
    Stopping(Instant),
}

/// How long stopped queries get to end before closing anyway.
const STOP_WAIT: Duration = Duration::from_secs(5);

pub enum Node {
    Loading,
    Ready(Vec<Obj>),
    Failed(String),
}

#[derive(Default)]
pub struct ResultView {
    pub title: String,
    pub sql: String,
    pub table: Table,
    pub took: Duration,
    /// Rows in the order shown.
    pub order: Vec<usize>,
    /// Sorted by these columns, first first (ascending: true).
    pub sort: Vec<(usize, bool)>,
    /// The columns in the order shown.
    pub cols: Vec<usize>,
    /// Columns picked (by their header).
    pub picked: std::collections::BTreeSet<usize>,
    /// Rows picked (by their number).
    pub rows_picked: std::collections::BTreeSet<usize>,
    /// Totals asked for, shown under the table: column → (what, value).
    pub totals: std::collections::BTreeMap<usize, (crate::results::Agg, String)>,
    /// Rows changed since the totals were worked out.
    pub totals_stale: bool,
    /// The total clicked (its column): shown whole over the table while
    /// no cell is chosen.
    pub total_sel: Option<usize>,
    pub sel: Option<(usize, usize)>,
    /// Several cells picked (Ctrl, Shift, a drag), the focused one among
    /// them; one alone: empty.
    pub cells: std::collections::BTreeSet<(usize, usize)>,
    /// Where a Shift's run of cells starts.
    pub anchor: Option<(usize, usize)>,
    /// The focused cell to be scrolled to.
    pub reveal: bool,
    /// The connection and session it came from (a saved output: none).
    pub from: Option<(String, String)>,
    /// Its lock's off (or being taken off): the changes made so far.
    pub edit: Option<Box<crate::edit::Edit>>,
    pub filter: String,
    /// Columns filtered by their values (the header's funnel).
    pub col_filter: std::collections::BTreeMap<usize, crate::results::ColFilter>,
    /// Its cursor's still open on the server: (run, connection).
    pub cursor: Option<(u64, String)>,
    /// More rows asked for, not here yet (true: to the end).
    pub loading: Option<bool>,
    /// Since when they're asked for (the stopwatch by the spinner).
    pub loading_since: Option<Instant>,
    /// Saved once every row's in.
    /// Rows written to a file so far, while the cursor's rest goes there.
    pub exporting: Option<usize>,
    /// Where its statement starts in the editor (a script's loop puts each
    /// pass's result in place of the one before).
    pub at: Option<usize>,
    /// Shown as a chart: its settings.
    pub chart: crate::chart::Chart,
    /// A plan (EXPLAIN's result): read into steps, (its rows when read).
    pub plan: Option<(usize, Option<std::sync::Arc<crate::plan::Plan>>)>,
    /// Shown as a plan this way (None: as the table).
    pub plan_mode: Option<crate::plan::Mode>,
    /// The tree with every step's details open.
    pub plan_details: bool,
}

impl ResultView {
    pub fn new(sql: String, table: Table, took: Duration, cursor: Option<(u64, String)>) -> Self {
        let order = (0..table.rows.len()).collect();
        let cols = (0..table.cols.len()).collect();
        Self { title: head(&sql, 28), sql, table, took, order, cols, cursor, ..Default::default() }
    }

    /// Its columns' names, as a key for the order they're shown in.
    pub fn shape(&self) -> String {
        self.table.cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join("\u{1}")
    }

    /// Shows the columns in the order kept for this shape, if any.
    pub fn arrange(&mut self, kept: &HashMap<String, Vec<usize>>) {
        if let Some(o) = kept.get(&self.shape()).filter(|o| o.len() == self.table.cols.len()) {
            self.cols = o.clone();
        }
    }
}

/// How a run went, for a notebook cell's header.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Flag {
    Running,
    Ok,
    Warn,
    Error,
}

#[derive(Clone, Debug)]
pub struct CellFlag {
    pub kind: Flag,
    /// Since when it's been out of focus (then it fades).
    pub quiet: Option<Instant>,
    /// The log's length when the run began (its lines are after).
    pub from: usize,
    /// Something to look at: a server warning, no rows changed.
    pub warn: bool,
}

/// A server's notice that's a warning (PostgreSQL's WARNING, Oracle's
/// and ClickHouse's own words).
pub fn is_warning(text: &str) -> bool {
    let up = text.trim_start().to_uppercase();
    ["WARNING", "ПРЕДУПРЕЖДЕНИЕ", "WARN:"].iter().any(|w| up.starts_with(w))
}

/// What the results area shows.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Pane {
    #[default]
    Messages,
    /// DBMS_OUTPUT, RAISE NOTICE…
    Output,
    Result(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogKind {
    Run,
    Ok,
    Note,
    Error,
}

/// An error's code, the server's whole text and a guess (the line's text
/// is the error in plain words).
#[derive(Clone, Debug)]
pub struct ErrInfo {
    pub code: Option<String>,
    pub raw: String,
    pub hint: Option<String>,
}

pub struct LogLine {
    pub err: Option<Box<ErrInfo>>,
    pub when: String,
    pub kind: LogKind,
    pub text: String,
    /// Where in the tab's text (bytes) it's about.
    pub at: Option<usize>,
}

pub struct Running {
    pub run: u64,
    pub conn: String,
    /// The session it's in (see `crate::seats`).
    pub seat: String,
    pub since: Instant,
    /// Stop asked for at (the server may not listen: then it's ended by force).
    pub stop_asked: Option<Instant>,
    /// A script's: where it's got to ("7/16 · i = 06").
    pub progress: Option<String>,
}

impl Running {
    /// Stopped a while ago and still going: ending it by force is offered.
    pub fn hung(&self) -> bool {
        self.stop_asked.is_some_and(|t| t.elapsed() >= FORCE_AFTER)
    }
}

/// How long a stop gets before ending by force is offered.
pub const FORCE_AFTER: Duration = Duration::from_secs(3);

/// What a tab has that isn't saved: its results, problems, editor state.
#[derive(Default)]
pub struct TabRt {
    pub ed: EditorState,
    /// The model changed its code: what it was (to take back), what it
    /// made; in a notebook, of this cell.
    pub ai_edit: Option<crate::ai_ui::AiEdit>,
    /// How long the last run took (and whether it was cancelled), shown
    /// once it's over.
    pub last_run: Option<(Duration, bool)>,
    /// Once the code's in (opened from a search): this picked in it.
    pub find_after_load: Option<String>,
    /// A notebook's filter: cells holding this, with these labels.
    pub nb_query: String,
    pub nb_labels: Vec<u8>,
    /// …without these labels; with all of `nb_labels` (else any).
    pub nb_exclude: Vec<u8>,
    pub nb_all: bool,
    /// …made: 0 any time, 1 today, 2 in 7 days, 3 in 30 days, 4 between
    /// these dates (YYYY-MM-DD, either may be empty).
    pub nb_date: u8,
    pub nb_from: String,
    pub nb_to: String,
    /// An object's tab: its designer.
    pub design: Option<crate::design_ui::Designer>,
    pub results: Vec<ResultView>,
    pub shown: Pane,
    pub log: Vec<LogLine>,
    /// What the server printed (DBMS_OUTPUT, RAISE NOTICE…).
    pub output: Vec<LogLine>,
    /// Column orders set by hand, by the columns' names (kept for the next
    /// runs giving the same columns).
    pub col_orders: HashMap<String, Vec<usize>>,
    /// A notebook: the cell last edited, the Markdown cells being edited.
    pub cell_focus: Option<String>,
    /// A notebook: the cell to scroll to (picked in its panel), the one at
    /// the view's top.
    pub nb_goto: Option<String>,
    pub nb_seen: Option<String>,
    pub md_edit: std::collections::BTreeSet<String>,
    pub run: Option<Running>,
    /// How the last run went (a notebook cell's header shows it).
    pub flag: Option<CellFlag>,
    pub issues: Vec<Issue>,
    pub check_key: u64,
    pub check_due: Option<Instant>,
    pub server_err: Option<(Range<usize>, String)>,
    /// The structure panel's entities: (text key, specification / all, body).
    pub outline: Option<(u64, Vec<sql::outline::Entity>, Vec<sql::outline::Entity>)>,
    /// The text changed: worked out again once typing pauses.
    pub outline_due: Option<Instant>,
    /// An edit tried with the code locked: since when, the last time.
    pub lock_nudge: Option<(Instant, Instant)>,
    /// Its object compared with the database's (see `crate::drift`).
    pub drift: crate::drift::State,
}

pub struct PasswordAsk {
    pub conn: String,
    pub password: String,
    pub save: bool,
    pub error: Option<String>,
    /// Run this once connected.
    pub then: Option<(String, Vec<Stmt>)>,
}

/// What's read in the wrong encoding and lost in the tab shown, as counted
/// last (see `marks_seen`).
#[derive(Default)]
pub struct Marks {
    tab: String,
    counted: Option<egui::Id>,
    /// A text not counted yet, since when.
    seen: Option<(egui::Id, Instant)>,
    n: (usize, usize),
}

/// A run that would write "�" into the database, asked about first.
pub struct LostAsk {
    pub tab: String,
    pub conn: String,
    /// Lines that have them.
    pub lines: Vec<String>,
    pub what: LostRun,
}

pub enum LostRun {
    Stmts(Vec<Stmt>),
    /// The script, whose variables it shares, the names given elsewhere.
    Script(Box<crate::script::Program>, Option<String>, Vec<String>),
}

pub struct Confirm {
    pub text: String,
    pub tab: String,
    pub stmts: Vec<Stmt>,
}

pub struct App {
    pub settings: Settings,
    pub conns: Connections,
    pub session: Session,
    pub live: HashMap<String, Live>,
    pub tx: Sender<Event>,
    rx: Receiver<Event>,
    pub rt: HashMap<String, TabRt>,
    pub runs: HashMap<u64, String>,
    /// Open cursors: run → tab.
    pub cursors: HashMap<u64, String>,
    /// The session each run went to (its cursor's requests go there too).
    pub run_seats: HashMap<u64, String>,
    next_run: u64,
    pub tree: HashMap<(String, Vec<String>), Node>,
    /// What hints last knew of each connection's database (kept on disk):
    /// hints go on with it while it's not connected, or still loading.
    pub hint_cache: HashMap<String, Hints>,
    /// Nodes shown from before (the cache, a refresh asked for): asked for
    /// again when drawn, what they had shown meanwhile.
    pub tree_stale: HashSet<(String, Vec<String>)>,
    /// Asked for again, the old list shown till the new one's in.
    pub tree_refreshing: HashSet<(String, Vec<String>)>,
    tree_dirty: bool,
    pub open_nodes: HashSet<(String, Vec<String>)>,
    pub tree_filter: String,
    pub files: HashMap<std::path::PathBuf, Vec<(String, bool)>>,
    pub open_dirs: HashSet<std::path::PathBuf>,
    pub conn_edit: Option<crate::dialogs::ConnEdit>,
    pub ask: Option<PasswordAsk>,
    pub pw_change: Option<crate::pw::Change>,
    pub confirm: Option<Confirm>,
    /// Uncommitted changes on these connections: commit or roll back, then…
    pub tx_ask: Option<(Vec<(String, String)>, TxThen)>,
    /// A table's changes about to be lost: what's asked, the last first.
    pub edit_ask: Vec<crate::edit_ui::Then>,
    pub next_edit: u64,
    /// Closing once the commits asked for are done (since when).
    pub quitting: Option<Instant>,
    /// Closing asked for with queries running.
    pub quit_ask: Option<QuitAsk>,
    pub outline_filter: String,
    /// The structure panel's search takes the keys next frame.
    pub outline_focus: bool,
    /// The structure panel's row picked by the keys.
    pub outline_sel: Option<usize>,
    /// Which part of the window has the keys.
    pub area: crate::nav::Area,
    pub tree_nav: crate::nav::TreeNav,
    pub palette: Option<crate::nav::Palette>,
    pub goto_line: Option<String>,
    /// A key press to make once the editor has the focus (the palette's).
    pub pending_key: Option<(crate::keys::Chord, u8)>,
    /// What the palette asked for, done with the editor's own.
    pub queued: Vec<Action>,
    pub(crate) force_close: bool,
    pub settings_open: bool,
    pub kanban: crate::kanban_ui::State,
    pub archive: crate::kanban::Archive,
    pub ws_edit: Option<usize>,
    pub tab_rename: Option<(String, String)>,
    pub save_as: Option<(String, String)>,
    pub project_input: Option<String>,
    pub toast: Option<(String, Instant)>,
    /// Something on the screen pointed at (by the AI), framed a while.
    pub spot: Option<crate::spot::Spot>,
    /// When the last frame began (frames are paced by hand: see main.rs).
    pub last_frame: Option<Instant>,
    /// The save-a-result window: (tab, result, what).
    pub export: Option<(String, usize, crate::export::Export)>,
    /// A key being set in the settings: shortcuts do nothing meanwhile.
    pub key_capture: bool,
    /// Runs waiting for their parameters' values (the first one asked).
    pub param_ask: Vec<crate::dialogs::ParamAsk>,
    pub lost_ask: Vec<LostAsk>,
    /// A snippet being written.
    pub snip_edit: Option<crate::snippets_ui::SnipEdit>,
    marks: Marks,
    /// Parameters' values as last given (by ":name" / "&name", lower case).
    pub param_values: HashMap<String, (String, sql::params::As)>,
    /// The columns a `*` stands for (Ctrl+click on it), while shown.
    pub star: Option<crate::dialogs::StarWin>,
    /// "Table from a file…", while open.
    pub import: Option<crate::import_ui::ImportDlg>,
    pub(crate) dirty: bool,
    /// The tab and the window's focus as `crate::drift` last saw them; a
    /// run it has let through.
    pub drift_at: (String, bool),
    pub drift_sure: bool,
    /// A BLOB's contents being looked at.
    pub blob: Option<crate::blob::View>,
    last_save: Instant,
    /// The session shared with the other windows of zapros.
    pub sync: crate::sync::Sync,
    pub results_max: bool,
    applied: Option<(ThemePref, u32, String)>,
    /// The fonts as last put in.
    fonts_applied: Option<config::Fonts>,
    /// The language the fonts were put in for (Chinese, Japanese and
    /// Korean take their own font's shapes).
    fonts_lang: &'static str,
    /// The window's frame as last set (the desktop's title bar or not).
    decorations: Option<bool>,
    /// Ctrl+F's bar; the tree's search by name.
    pub find: crate::search::Find,
    /// The reference's entry shown (by Ctrl+click), and where.
    pub help: Option<(usize, egui::Pos2)>,
    pub tree_search: crate::search::TreeSearch,
    pub about: bool,
    pub ctx: egui::Context,
    /// The talk with a language model.
    pub ai: crate::ai_ui::AiState,
    /// The boards (Side panel → Boards) and their tools.
    pub boards: crate::board::Boards,
    pub board_ui: crate::board_ui::State,
    pub dashes: crate::dash::Dashes,
    pub dash_ui: crate::dash_ui::State,
    /// Closing a tab (or deleting a cell) a dashboard uses: asked first.
    pub close_ask: Option<crate::dash_ui::CloseAsk>,
    /// Connections started on their own once (not again after failing).
    auto_tried: HashSet<String>,
}

pub fn now() -> String {
    chrono::Local::now().format("%H:%M:%S").to_string()
}

fn settings_path() -> std::path::PathBuf {
    config::config_dir().join("settings.json")
}
fn conns_path() -> std::path::PathBuf {
    config::config_dir().join("connections.json")
}
fn session_path() -> std::path::PathBuf {
    config::data_dir().join("session.json")
}

/// Typical auth failures: ask for the password then.
pub(crate) fn auth_failed(m: &str) -> bool {
    let l = m.to_lowercase();
    ["password", "authentication", "ora-01017", "ora-01005", "code: 516", "code: 194", "пароль", "подлинност"].iter().any(|s| l.contains(s))
}

impl App {
    pub fn new(cc: &eframe::CreationContext) -> Self {
        let mut settings: Settings = config::load(&settings_path());
        // Settings saved before the alias colours: the light palette's are
        // filled from the dark default (light on white) — its own instead.
        let dark = crate::config::Palette::dark();
        let light = crate::config::Palette::light();
        if settings.light.table_alias == dark.table_alias && settings.light.column_alias == dark.column_alias {
            settings.light.table_alias = light.table_alias;
            settings.light.column_alias = light.column_alias;
        }
        if settings.light.schema == dark.schema {
            settings.light.schema = light.schema;
        }
        crate::i18n::set(settings.lang().as_deref());
        egui_extras::install_image_loaders(&cc.egui_ctx);
        // Before the first frame: what it draws asks for these families
        // (fonts set during a frame come only with the next one).
        crate::fonts::install(&cc.egui_ctx, &settings.fonts);
        let fonts_applied = Some(settings.fonts.clone());
        let (mut session, sync) = crate::sync::Sync::open(&session_path());
        if session.workspaces.is_empty() {
            session = Session::default();
        }
        session.active = session.active.min(session.workspaces.len() - 1);
        for ws in &mut session.workspaces {
            if ws.tabs.is_empty() {
                ws.tabs.push(Tab::default());
            }
            ws.active = ws.active.min(ws.tabs.len() - 1);
            for nb in ws.tabs.iter_mut().filter_map(|t| t.notebook.as_mut()) {
                nb.fix_ids();
            }
            for tb in ws.tabs.iter_mut().filter(|t| t.other.is_some()) {
                tb.text = config::unslashed(&tb.text);
                tb.other = tb.other.as_deref().map(config::unslashed);
            }
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut app = Self {
            fonts_applied,
            fonts_lang: crate::i18n::current(),
            decorations: None,
            find: Default::default(),
            help: None,
            tree_search: Default::default(),
            boards: crate::board::Boards::load(),
            board_ui: Default::default(),
            dashes: crate::dash::Dashes::load(),
            dash_ui: Default::default(),
            close_ask: None,
            kanban: Default::default(),
            archive: Default::default(),
            settings,
            conns: config::load(&conns_path()),
            session,
            live: HashMap::new(),
            tx,
            rx,
            rt: HashMap::new(),
            runs: HashMap::new(),
            cursors: HashMap::new(),
            run_seats: HashMap::new(),
            next_run: 1,
            tree: HashMap::new(),
            tree_stale: HashSet::new(),
            tree_refreshing: HashSet::new(),
            tree_dirty: false,
            open_nodes: HashSet::new(),
            tree_filter: String::new(),
            files: HashMap::new(),
            open_dirs: HashSet::new(),
            conn_edit: None,
            ask: None,
            pw_change: None,
            confirm: None,
            tx_ask: None,
            edit_ask: Vec::new(),
            next_edit: 0,
            quitting: None,
            quit_ask: None,
            outline_filter: String::new(),
            outline_focus: false,
            outline_sel: None,
            area: Default::default(),
            tree_nav: Default::default(),
            palette: None,
            goto_line: None,
            pending_key: None,
            queued: Vec::new(),
            force_close: false,
            settings_open: false,
            ws_edit: None,
            tab_rename: None,
            save_as: None,
            project_input: None,
            toast: None,
            spot: None,
            last_frame: None,
            export: None,
            import: None,
            star: None,
            param_ask: Vec::new(),
            lost_ask: Vec::new(),
            snip_edit: None,
            marks: Marks::default(),
            key_capture: false,
            param_values: HashMap::new(),
            dirty: false,
            drift_at: Default::default(),
            drift_sure: false,
            blob: None,
            last_save: Instant::now(),
            sync,
            results_max: false,
            applied: None,
            about: false,
            ctx: cc.egui_ctx.clone(),
            ai: crate::ai_ui::AiState::load(),
            auto_tried: HashSet::new(),
            hint_cache: HashMap::new(),
        };
        app.load_tree();
        app.load_hints();
        if let Some(p) = app.session.project.clone() {
            app.open_dirs.insert(p);
        }
        app
    }

    pub fn ws(&self) -> &Workspace {
        &self.session.workspaces[self.session.active]
    }

    pub fn ws_mut(&mut self) -> &mut Workspace {
        let a = self.session.active;
        &mut self.session.workspaces[a]
    }

    pub fn tab(&self) -> &Tab {
        let ws = self.ws();
        &ws.tabs[ws.active]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        let ws = self.ws_mut();
        let a = ws.active;
        &mut ws.tabs[a]
    }

    pub fn touch(&mut self) {
        self.dirty = true;
    }

    pub fn toast(&mut self, s: impl Into<String>) {
        self.toast = Some((s.into(), Instant::now()));
    }

    pub fn spec(&self, id: &str) -> Option<&Spec> {
        self.conns.list.iter().find(|s| s.id == id)
    }

    /// The connection a tab runs on.
    pub fn tab_conn(&self, ws: &Workspace, tab: &Tab) -> Option<String> {
        tab.conn.clone().or_else(|| ws.conn.clone()).filter(|c| self.spec(c).is_some())
    }

    pub fn dialect_of(&self, conn: Option<&str>) -> Dialect {
        conn.and_then(|c| self.spec(c)).map_or(Dialect::Generic, |s| s.kind.dialect())
    }

    pub fn save_conns(&mut self) {
        if let Err(e) = config::save(&conns_path(), &self.conns) {
            self.toast(format!("{}: {e}", t("Не сохранить подключения", "Can't save connections")));
        }
    }

    pub fn save_settings(&mut self) {
        config::save(&settings_path(), &self.settings).ok();
    }

    pub fn save_session(&mut self) {
        self.save_tree();
        if self.sync.push(&mut self.session).is_ok() {
            self.dirty = false;
            self.last_save = Instant::now();
            self.after_merge();
        }
    }

    /// The other windows' changes, when there are any: taken in.
    pub fn sync_in(&mut self) {
        if self.sync.changed() && self.sync.pull(&mut self.session) {
            self.after_merge();
        }
    }

    /// After the others' changes came in: indexes kept in range, both-sides
    /// edits told.
    fn after_merge(&mut self) {
        let s = &mut self.session;
        s.active = s.active.min(s.workspaces.len().saturating_sub(1));
        for ws in &mut s.workspaces {
            ws.active = ws.active.min(ws.tabs.len().saturating_sub(1));
            for nb in ws.tabs.iter_mut().filter_map(|t| t.notebook.as_mut()) {
                nb.fix_ids();
            }
        }
        if !self.sync.conflicts.is_empty() {
            let names = std::mem::take(&mut self.sync.conflicts).join(", ");
            self.toast(format!("{}: {names}", t("Вкладку правили в двух окнах сразу — версия другого окна сохранена рядом копией", "The tab was edited in two windows at once: the other window's version is kept beside it as a copy")));
        }
    }

    /// Typed in `tab`: held by this window (the others show it read-only);
    /// written soon for them to see.
    pub fn hold_tab(&mut self, tab: &str) {
        if self.sync.hold(tab) && self.sync.others > 0 {
            self.save_session();
        }
        self.touch();
    }

    /// Another window is typing in the current tab.
    pub fn tab_held_elsewhere(&self) -> bool {
        self.sync.held_elsewhere(&self.tab().id)
    }

    /// Starts the connection's workers (asking for the password first when
    /// it isn't saved). False: waiting for the password.
    pub fn ensure_live(&mut self, ctx: &egui::Context, conn: &str, then: Option<(String, Vec<Stmt>)>) -> bool {
        if self.live.contains_key(conn) {
            return true;
        }
        let Some(spec) = self.spec(conn).cloned() else { return false };
        if !spec.save_password && spec.kind != Kind::Sqlite {
            self.ask = Some(PasswordAsk { conn: conn.to_string(), password: String::new(), save: false, error: None, then });
            return false;
        }
        self.start_live(ctx, spec, String::new());
        true
    }

    pub fn start_live(&mut self, ctx: &egui::Context, spec: Spec, password: String) {
        let scopes = crate::db::Scopes::default();
        let pass = crate::pw::Pass::new(password);
        let common = Worker::spawn_sharing(spec.clone(), pass.clone(), self.tx.clone(), ctx.clone(), scopes.clone());
        let meta = Worker::spawn_sharing(spec.clone(), pass.clone(), self.tx.clone(), ctx.clone(), Default::default());
        meta.send(Req::Connect);
        let id = spec.id.clone();
        // (What the tree had stays shown, looked at again once drawn.)
        self.mark_stale(&id, &[]);
        let seats = [(String::new(), Seat { worker: common, auto: crate::seats::starts_auto(&spec), pending: false, up: false })].into();
        self.tree_search.restarted(&id);
        self.live.insert(id, Live { spec, pass, pw: Default::default(), pw_until: None, seats, scopes, meta, state: ConnState::Connecting, version: String::new(), rels: Arc::default(), routines: Arc::default(), known: Arc::default(), rels_version: 0, rels_loading: false, keys: Arc::default(), parts: Arc::default(), parts_asked: HashMap::new(), values: Arc::default(), values_asked: HashMap::new(), about: Arc::default(), about_asked: HashMap::new() });
    }

    /// Commit, roll back, or switch auto-commit in a session; asks first
    /// when switching it on would commit changes unseen.
    pub fn tx_seat(&mut self, conn: &str, sid: &str, op: TxOp) {
        let Some(seat) = self.ensure_seat(conn, sid) else { return };
        if op == TxOp::Auto(true) && seat.pending {
            self.tx_ask = Some((vec![(conn.to_string(), sid.to_string())], TxThen::AutoOn));
            return;
        }
        if let TxOp::Auto(on) = op {
            seat.auto = on;
        }
        seat.worker.send(Req::Tx(op));
    }

    /// As `tx_seat`, in the connection's common session.
    #[cfg(test)]
    pub fn tx(&mut self, conn: &str, op: TxOp) {
        self.tx_seat(conn, "", op);
    }

    /// The sessions of `conn` with changes uncommitted.
    fn pending_on(&self, conn: &str) -> Vec<(String, String)> {
        self.live.get(conn).map_or_else(Vec::new, |l| l.seats.iter().filter(|(_, s)| s.pending).map(|(sid, _)| (conn.to_string(), sid.clone())).collect())
    }

    fn all_pending(&self) -> Vec<(String, String)> {
        let mut conns: Vec<&String> = self.live.keys().collect();
        conns.sort();
        conns.into_iter().flat_map(|c| self.pending_on(c)).collect()
    }

    /// The current tab's code is locked (it's the database's): the lock
    /// flashes, the edit's not to be made.
    pub fn refuse_locked(&mut self) -> bool {
        if self.tab().lock != Some(true) {
            return false;
        }
        let id = self.tab().id.clone();
        self.nudge_lock(&id);
        true
    }

    /// An edit of a locked tab tried: its lock grows and blinks a moment.
    pub fn nudge_lock(&mut self, tab: &str) {
        let now = Instant::now();
        let rt = self.rt.entry(tab.to_string()).or_default();
        // (Typed on: it goes on, not from the start at each key.)
        let since = rt.lock_nudge.filter(|(_, last)| last.elapsed().as_secs_f32() < crate::outline_ui::NUDGE).map_or(now, |x| x.0);
        rt.lock_nudge = Some((since, now));
        self.ctx.request_repaint();
    }

    /// The caret to a place of the current tab (`other`: of the package's
    /// other part, shown then).
    pub fn go_place(&mut self, other: bool, at: std::ops::Range<usize>) {
        if other {
            let body = !self.tab().on_body;
            self.show_part(body);
        }
        let id = self.tab().id.clone();
        self.rt.entry(id).or_default().ed.go_to(at);
        self.area = crate::nav::Area::Editor;
        self.ctx.request_repaint();
    }

    /// Shows the package's body (or specification) in the current tab.
    pub fn show_part(&mut self, body: bool) {
        let id = self.tab().id.clone();
        if self.tab_mut().show_part(body) {
            let rt = self.rt.entry(id).or_default();
            rt.issues.clear();
            rt.server_err = None;
            rt.check_key = 0;
            rt.check_due = None;
            rt.ed.popup = None;
            rt.ed.focus = true;
            self.touch();
        }
    }

    /// Commit / Roll back for the current tab's (cell's) session (by hand
    /// only).
    pub fn commit_current(&mut self, commit: bool) {
        // (A table's changes waiting: the commit writes them too.)
        if self.finish_drafts(commit) {
            return;
        }
        let Some((c, sid)) = self.current_seat() else { return };
        let Some(l) = self.live.get(&c) else { return };
        match l.seats.get(&sid) {
            Some(s) if !s.auto => self.finish_seat(&c, &sid, commit),
            Some(_) => self.toast(t("Автокоммит включён — фиксировать нечего", "Auto-commit is on: nothing to commit")),
            None => {}
        }
    }

    /// Disconnecting or reconnecting drops what isn't committed: asks.
    pub fn leave(&mut self, ctx: &egui::Context, conn: &str, then: TxThen) {
        let pending = self.pending_on(conn);
        if !pending.is_empty() {
            self.tx_ask = Some((pending, then));
        } else if then == TxThen::Reconnect {
            self.reconnect(ctx, conn);
        } else {
            self.disconnect(conn);
        }
    }

    /// The answer to `tx_ask`: Some(commit?) or None (cancel).
    pub fn tx_answer(&mut self, ctx: &egui::Context, seats: Vec<(String, String)>, then: TxThen, commit: bool) {
        let op = if commit { TxOp::Commit } else { TxOp::Rollback };
        for (c, sid) in &seats {
            if let Some(s) = self.live.get(c).and_then(|l| l.seats.get(sid)) {
                s.worker.send(Req::Tx(op));
            }
        }
        let mut conns: Vec<&String> = seats.iter().map(|(c, _)| c).collect();
        conns.dedup();
        match then {
            // (The worker does them in order: the commit first.)
            TxThen::AutoOn => {
                for (c, sid) in &seats {
                    if let Some(s) = self.live.get_mut(c).and_then(|l| l.seats.get_mut(sid)) {
                        s.auto = true;
                        s.pending = false;
                        s.worker.send(Req::Tx(TxOp::Auto(true)));
                    }
                }
            }
            TxThen::Disconnect => conns.iter().for_each(|c| self.disconnect(c)),
            TxThen::Reconnect => conns.iter().for_each(|c| self.reconnect(ctx, c)),
            TxThen::Quit => self.quitting = Some(Instant::now()),
        }
    }

    /// The runs in a session ended from the window's side (`why` said).
    pub fn end_runs(&mut self, conn: &str, sid: &str, why: &str) {
        for k in self.seat_runs(conn, sid) {
            let Some(rt) = self.rt.get_mut(&k) else { continue };
            let Some(r) = rt.run.take() else { continue };
            self.runs.remove(&r.run);
            rt.ed.ran.over(r.run, true);
            rt.last_run = Some((r.since.elapsed(), true));
            if let Some(f) = rt.flag.as_mut() {
                f.kind = Flag::Warn;
                f.quiet = None;
            }
            rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Note, text: why.into(), at: None });
        }
        // Their cursors are gone with the session.
        let run_seats = &self.run_seats;
        for v in self.rt.values_mut().flat_map(|r| r.results.iter_mut()) {
            if v.cursor.as_ref().is_some_and(|(run, c)| c == conn && run_seats.get(run).map(String::as_str) == Some(sid)) {
                self.cursors.remove(&v.cursor.as_ref().map_or(0, |c| c.0));
                v.cursor = None;
                v.loading = None;
                v.exporting = None;
            }
        }
    }

    pub fn disconnect(&mut self, conn: &str) {
        self.live.remove(conn);
        self.mark_stale(conn, &[]);
        self.tree_refreshing.retain(|(c, _)| c != conn);
        self.tree.retain(|(c, _), n| c != conn || matches!(n, Node::Ready(_)));
        self.open_nodes.retain(|(c, _)| c != conn);
        for rt in self.rt.values_mut() {
            if rt.run.as_ref().is_some_and(|r| r.conn == conn) {
                rt.run = None;
                rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Note, text: t("Отключено", "Disconnected").into(), at: None });
            }
        }
    }

    pub fn reconnect(&mut self, ctx: &egui::Context, conn: &str) {
        let pw = self.live.get(conn).map(|l| l.pass.given());
        self.disconnect(conn);
        match pw {
            Some(p) if !p.is_empty() => {
                if let Some(spec) = self.spec(conn).cloned() {
                    self.start_live(ctx, spec, p);
                }
            }
            _ => {
                self.ensure_live(ctx, conn, None);
            }
        }
    }

    pub fn request_children(&mut self, conn: &str, path: Vec<String>) {
        if let Some(l) = self.live.get(conn) {
            let key = (conn.to_string(), path.clone());
            self.tree_stale.remove(&key);
            // A list already there stays shown till the new one comes.
            if matches!(self.tree.get(&key), Some(Node::Ready(_))) {
                if !self.tree_refreshing.insert(key) {
                    return;
                }
            } else {
                self.tree.insert(key, Node::Loading);
            }
            l.meta.send(Req::Children { path });
        }
    }

    /// The tree's nodes of `conn` under `path` (all: empty) to be looked at
    /// again; what they show stays meanwhile.
    pub fn mark_stale(&mut self, conn: &str, path: &[String]) {
        let keys: Vec<(String, Vec<String>)> = self.tree.keys().filter(|(c, p)| c == conn && p.starts_with(path)).cloned().collect();
        self.tree_stale.extend(keys);
    }

    /// The tree as last seen, from the disk: shown at once, refreshed when
    /// drawn with its connection up.
    fn load_tree(&mut self) {
        let path = config::data_dir().join("tree.json");
        let Ok(s) = std::fs::read_to_string(path) else { return };
        let Ok(v) = serde_json::from_str::<Vec<(String, Vec<String>, Vec<crate::db::Obj>)>>(&s) else { return };
        for (c, p, items) in v {
            if self.spec(&c).is_some() {
                self.tree_stale.insert((c.clone(), p.clone()));
                self.tree.insert((c, p), Node::Ready(items));
            }
        }
    }

    /// The hints' cache of every connection, from the disk.
    pub fn load_hints(&mut self) {
        let ids: Vec<String> = self.conns.list.iter().map(|c| c.id.clone()).collect();
        for id in ids {
            let Ok(s) = std::fs::read_to_string(hints_file(&id)) else { continue };
            if let Ok(h) = serde_json::from_str::<HintsFile>(&s) {
                let routines = crate::sql::builtins::with_own(h.routines, self.dialect_of(Some(&id)));
                self.hint_cache.insert(id, Hints { rels: Arc::new(h.rels), routines: Arc::new(routines), keys: Arc::new(h.keys), parts: Arc::default(), values: Arc::default(), about: Arc::default() });
            }
        }
    }

    /// Kept for later (written off the UI's thread).
    fn keep_hints(&mut self, conn: &str, rels: Option<Arc<Vec<Relation>>>, routines: Option<Arc<Vec<crate::db::Routine>>>, keys: Option<Arc<Vec<crate::db::Constraint>>>) {
        let h = self.hint_cache.entry(conn.to_string()).or_default();
        if let Some(r) = rels {
            h.rels = r;
        }
        if let Some(r) = routines {
            h.routines = r;
        }
        if let Some(k) = keys {
            h.keys = k;
        }
        let h = h.clone();
        let path = hints_file(conn);
        // (Several in a row: an older one, late, mustn't write over a newer.)
        static LAST: std::sync::Mutex<std::collections::BTreeMap<std::path::PathBuf, u64>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
        let turn = {
            let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            let n = last.entry(path.clone()).or_default();
            *n += 1;
            *n
        };
        std::thread::spawn(move || {
            let last = LAST.lock().unwrap_or_else(|e| e.into_inner());
            if last.get(&path) != Some(&turn) {
                return;
            }
            let f = HintsFile { rels: (*h.rels).clone(), routines: (*h.routines).clone(), keys: (*h.keys).clone() };
            if let Ok(s) = serde_json::to_string(&f) {
                config::write_changed(&path, s.as_bytes()).ok();
            }
        });
    }

    /// The snippets for `conn`'s code, and its user.
    pub fn snippets_of(&self, conn: Option<&str>) -> (Vec<crate::snippets::Snip>, String) {
        let user = conn.and_then(|c| self.spec(c)).map(|s| s.user.clone()).unwrap_or_default();
        (crate::snippets::offered(&self.settings.snippets, self.dialect_of(conn)), user)
    }

    /// What hints know of `conn`'s database: the live connection's, else
    /// (not connected, still loading) the last seen.
    pub fn hints_of(&self, conn: Option<&str>) -> Hints {
        let Some(c) = conn else { return Hints::default() };
        let live = self.live.get(c);
        let cached = self.hint_cache.get(c);
        let rels = live.map(|l| l.rels.clone()).filter(|r| !r.is_empty()).or_else(|| cached.map(|h| h.rels.clone())).unwrap_or_default();
        let routines = live.map(|l| l.routines.clone()).filter(|r| !r.is_empty()).or_else(|| cached.map(|h| h.routines.clone())).filter(|r| !r.is_empty()).unwrap_or_else(|| crate::sql::builtins::of(self.dialect_of(Some(c))));
        let keys = live.map(|l| l.keys.clone()).filter(|r| !r.is_empty()).or_else(|| cached.map(|h| h.keys.clone())).unwrap_or_default();
        let parts = live.map(|l| l.parts.clone()).unwrap_or_default();
        let values = live.map(|l| l.values.clone()).unwrap_or_default();
        let about = live.map(|l| l.about.clone()).unwrap_or_default();
        Hints { rels, routines, keys, parts, values, about }
    }

    /// Partitions hints asked for (see editor::want_parts), from the
    /// current tab's database: again after five minutes (new ones come).
    fn ask_parts(&mut self, ctx: &egui::Context) {
        let want = crate::editor::take_wanted_parts(ctx);
        if want.is_empty() {
            return;
        }
        let Some(conn) = self.tab_conn(self.ws(), self.tab()) else { return };
        let Some(l) = self.live.get_mut(&conn) else { return };
        for (schema, table) in want {
            let key = (schema.to_lowercase(), table.to_lowercase());
            if l.parts_asked.get(&key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(300)) {
                continue;
            }
            l.parts_asked.insert(key, std::time::Instant::now());
            l.meta.send(Req::Partitions { schema, table });
        }
    }

    /// Columns' values hints asked for (see editor::want_values): again
    /// after five minutes.
    fn ask_values(&mut self, ctx: &egui::Context) {
        let want = crate::editor::take_wanted_values(ctx);
        if want.is_empty() {
            return;
        }
        let Some(conn) = self.tab_conn(self.ws(), self.tab()) else { return };
        let Some(l) = self.live.get_mut(&conn) else { return };
        let d = l.spec.kind.dialect();
        for (schema, table, column) in want {
            let key = crate::sql::complete::values_key(&schema, &table, &column);
            if l.values_asked.get(&key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(300)) {
                continue;
            }
            l.values_asked.insert(key, std::time::Instant::now());
            let sql = crate::sql::complete::values_query(&schema, &table, &column, d);
            l.meta.send(Req::Values { schema, table, column, sql });
        }
    }

    /// Tables whose cards are shown (see editor::want_about): asked of the
    /// server, again after five minutes.
    fn ask_about(&mut self, ctx: &egui::Context) {
        let want = crate::card::take_wanted(ctx);
        if want.is_empty() {
            return;
        }
        let Some(conn) = self.tab_conn(self.ws(), self.tab()) else { return };
        let Some(l) = self.live.get_mut(&conn) else { return };
        for (schema, table) in want {
            let key = (schema.to_lowercase(), table.to_lowercase());
            if l.about_asked.get(&key).is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(300)) {
                continue;
            }
            l.about_asked.insert(key, std::time::Instant::now());
            l.meta.send(Req::About { schema, table });
        }
    }

    fn save_tree(&mut self) {
        if !self.tree_dirty {
            return;
        }
        let v: Vec<(&String, &Vec<String>, &Vec<crate::db::Obj>)> = self
            .tree
            .iter()
            .filter_map(|((c, p), n)| match n {
                Node::Ready(items) if self.spec(c).is_some() => Some((c, p, items)),
                _ => None,
            })
            .collect();
        if config::save(&config::data_dir().join("tree.json"), &v).is_ok() {
            self.tree_dirty = false;
        }
    }

    pub fn refresh_relations(&mut self, conn: &str) {
        if let Some(l) = self.live.get_mut(conn) {
            if !l.rels_loading {
                l.rels_loading = true;
                l.about_asked.clear();
                l.meta.send(Req::Relations { schemas: Vec::new() });
            }
        }
    }

    /// A new tab right after the current one (its id).
    pub fn new_tab_next(&mut self, title: Option<String>, text: String, conn: Option<String>) -> String {
        let ws = self.ws_mut();
        let n = ws.tabs.len() + 1;
        let tab = Tab { title: title.unwrap_or_else(|| format!("{} {n}", t("Скрипт", "Script"))), text, conn, ..Default::default() };
        let id = tab.id.clone();
        let at = (ws.active + 1).min(ws.tabs.len());
        ws.tabs.insert(at, tab);
        ws.active = at;
        self.rt.entry(id.clone()).or_default().ed.focus = true;
        self.touch();
        id
    }

    /// The object's code into tab `into`.
    pub fn load_source(&mut self, conn: &str, path: &[String], kind: crate::db::ObjKind, into: &str) {
        let ctx = self.ctx.clone();
        if self.ensure_live(&ctx, conn, None) {
            if let Some(l) = self.live.get(conn) {
                l.meta.send(Req::Source { path: path.to_vec(), kind, open_as: String::new(), into: Some(into.to_string()) });
            }
        }
    }

    /// The object's code in a tab beside the current one.
    pub fn open_source_next(&mut self, conn: &str, path: Vec<String>, kind: crate::db::ObjKind, title: String) {
        let id = self.new_tab_next(Some(title), String::new(), Some(conn.to_string()));
        self.tab_mut().lock = Some(true);
        self.load_source(conn, &path, kind, &id);
    }

    /// A table or a job in a tab beside the current one: its designer
    /// (its code a switch away).
    pub fn open_object(&mut self, conn: &str, path: Vec<String>, kind: crate::db::ObjKind, title: String) {
        // Already open: there.
        let wi = self.session.active;
        if let Some(i) = self.session.workspaces[wi].tabs.iter().position(|tb| tb.object.as_ref().is_some_and(|o| o.conn == conn && o.path == path)) {
            self.session.workspaces[wi].active = i;
            self.touch();
            return;
        }
        let id = self.new_tab_next(Some(format!("{} {title}", kind.icon())), String::new(), Some(conn.to_string()));
        self.tab_mut().object = Some(config::ObjRef { conn: conn.to_string(), path: path.clone(), kind, code: false });
        self.tab_mut().lock = Some(true);
        self.load_source(conn, &path, kind, &id);
    }

    /// A name Ctrl+clicked in the code: looked up on the tab's connection
    /// (opened when found).
    pub fn locate(&mut self, ctx: &egui::Context, schema: Option<String>, name: String, call: bool) {
        let ws = self.ws().clone();
        let Some(conn) = self.tab_conn(&ws, self.tab()) else {
            self.toast(t("У вкладки нет подключения", "The tab has no connection"));
            return;
        };
        if self.ensure_live(ctx, &conn, None) {
            if let Some(l) = self.live.get(&conn) {
                l.meta.send(Req::Locate { schema, name, call });
            }
        }
    }

    /// A new job's tab (its designer), to be made in `folder`.
    pub fn new_job(&mut self, conn: &str, folder: Vec<String>) {
        self.new_tab_next(Some(format!("⏱ {}", t("Новый джоб", "New job"))), String::new(), Some(conn.to_string()));
        self.tab_mut().object = Some(config::ObjRef { conn: conn.to_string(), path: folder, kind: crate::db::ObjKind::Job, code: false });
    }

    pub fn new_tab(&mut self, title: Option<String>, text: String, conn: Option<String>) {
        let ws = self.ws_mut();
        let n = ws.tabs.len() + 1;
        let tab = Tab { title: title.unwrap_or_else(|| format!("{} {n}", t("Скрипт", "Script"))), text, conn, ..Default::default() };
        let id = tab.id.clone();
        ws.tabs.push(tab);
        ws.active = ws.tabs.len() - 1;
        self.rt.entry(id).or_default().ed.focus = true;
        self.touch();
    }

    /// Tabs closed by the user: asked first when a dashboard takes its
    /// query from one of them.
    pub fn ask_close_tabs(&mut self, wi: usize, ids: Vec<String>) {
        if ids.iter().any(|id| self.drafts_in_tab(id) > 0) {
            self.edit_ask.push(crate::edit_ui::Then::Close { wi, ids });
            return;
        }
        if ids.iter().any(|id| self.dashes.uses.contains_key(id)) {
            self.close_ask = Some(crate::dash_ui::CloseAsk::Tabs { wi, ids });
        } else {
            self.close_tabs_now(wi, &ids);
        }
    }

    pub fn close_tabs_now(&mut self, wi: usize, ids: &[String]) {
        for id in ids {
            if let Some(ti) = self.session.workspaces.get(wi).and_then(|w| w.tabs.iter().position(|tb| tb.id == *id)) {
                match self.archive_tab(wi, ti) {
                    Ok(true) => self.toast_archived(t("Вкладка в архиве, вернуть её:", "The tab is in the archive, bring it back:")),
                    Ok(false) => {}
                    Err(()) => continue,
                }
                self.close_tab(wi, ti);
            }
        }
    }

    /// A tab gone, it and its notebook's cells: what runs stops.
    pub fn stop_tab(&mut self, id: &str) {
        let prefix = format!("{id}#");
        let keys: Vec<String> = self.rt.keys().filter(|k| *k == id || k.starts_with(&prefix)).cloned().collect();
        for k in keys {
            if let Some(r) = self.rt.remove(&k).and_then(|rt| rt.run)
                && let Some(s) = self.live.get(&r.conn).and_then(|l| l.seats.get(&r.seat))
            {
                s.worker.cancel_run(r.run);
            }
        }
    }

    pub fn close_tab(&mut self, wi: usize, ti: usize) {
        if ti >= self.session.workspaces[wi].tabs.len() {
            return;
        }
        let ws = &mut self.session.workspaces[wi];
        let tab = ws.tabs.remove(ti);
        self.stop_tab(&tab.id);
        let ws = &mut self.session.workspaces[wi];
        if ws.tabs.is_empty() {
            ws.tabs.push(Tab { title: format!("{} 1", t("Скрипт", "Script")), ..Default::default() });
        }
        if ws.active >= ti && ws.active > 0 {
            ws.active -= 1;
        }
        ws.active = ws.active.min(ws.tabs.len() - 1);
        self.touch();
    }

    /// A board in its tab (the one it has in this workspace, or a new one
    /// beside the current).
    pub fn open_board(&mut self, id: &str) {
        let wi = self.session.active;
        if let Some(i) = self.session.workspaces[wi].tabs.iter().position(|tb| tb.board.as_deref() == Some(id)) {
            self.session.workspaces[wi].active = i;
            self.touch();
            return;
        }
        let name = self.boards.name(id);
        // An untouched empty tab gives way.
        let ws = self.ws();
        let blank = ws.tabs.len() == 1 && ws.tabs[0].blank();
        if blank {
            let tab = self.tab_mut();
            tab.title = name;
            tab.board = Some(id.to_string());
        } else {
            self.new_tab_next(Some(name), String::new(), None);
            self.tab_mut().board = Some(id.to_string());
        }
        self.boards.last = Some(id.to_string());
        self.touch();
    }

    pub fn new_board(&mut self) -> String {
        let n = self.boards.list.len() + 1;
        let id = self.boards.create(&format!("{} {n}", t("Доска", "Board")));
        self.open_board(&id);
        id
    }

    pub fn rename_board(&mut self, id: &str, name: &str) {
        self.boards.rename(id, name);
        for ws in &mut self.session.workspaces {
            for tb in ws.tabs.iter_mut().filter(|tb| tb.board.as_deref() == Some(id)) {
                tb.title = name.to_string();
            }
        }
        self.touch();
    }

    /// A dashboard in its tab (the one it has in this workspace, or a new
    /// one beside the current).
    pub fn open_dash(&mut self, id: &str) {
        let wi = self.session.active;
        if let Some(i) = self.session.workspaces[wi].tabs.iter().position(|tb| tb.dash.as_deref() == Some(id)) {
            self.session.workspaces[wi].active = i;
            self.touch();
            return;
        }
        let name = self.dashes.name(id);
        let ws = self.ws();
        let blank = ws.tabs.len() == 1 && ws.tabs[0].blank();
        if blank {
            let tab = self.tab_mut();
            tab.title = name;
            tab.dash = Some(id.to_string());
        } else {
            self.new_tab_next(Some(name), String::new(), None);
            self.tab_mut().dash = Some(id.to_string());
        }
        self.touch();
    }

    pub fn new_dash(&mut self) -> String {
        let n = self.dashes.list.len() + 1;
        let id = self.dashes.create(&format!("{} {n}", t("Дашборд", "Dashboard")));
        self.open_dash(&id);
        id
    }

    pub fn rename_dash(&mut self, id: &str, name: &str) {
        self.dashes.rename(id, name);
        for ws in &mut self.session.workspaces {
            for tb in ws.tabs.iter_mut().filter(|tb| tb.dash.as_deref() == Some(id)) {
                tb.title = name.to_string();
            }
        }
        self.touch();
    }

    /// A dashboard deleted, its tabs closed.
    pub fn delete_dash(&mut self, id: &str) {
        // (One that's a card stays, an empty script.)
        for tb in self.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).filter(|x| x.dash.as_deref() == Some(id) && x.card != Default::default()) {
            tb.dash = None;
        }
        for wi in 0..self.session.workspaces.len() {
            while let Some(ti) = self.session.workspaces[wi].tabs.iter().position(|tb| tb.dash.as_deref() == Some(id)) {
                self.close_tab(wi, ti);
            }
        }
        self.dashes.remove(id);
    }

    /// A board deleted, its tabs closed.
    pub fn delete_board(&mut self, id: &str) {
        for tb in self.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).filter(|x| x.board.as_deref() == Some(id) && x.card != Default::default()) {
            tb.board = None;
        }
        for wi in 0..self.session.workspaces.len() {
            while let Some(ti) = self.session.workspaces[wi].tabs.iter().position(|tb| tb.board.as_deref() == Some(id)) {
                self.close_tab(wi, ti);
            }
        }
        self.boards.remove(id);
    }

    /// Opens a file (or the tab that has it).
    pub fn open_file(&mut self, path: &std::path::Path) {
        for (wi, ws) in self.session.workspaces.iter_mut().enumerate() {
            if let Some(ti) = ws.tabs.iter().position(|t| t.path.as_deref() == Some(path)) {
                ws.active = ti;
                self.session.active = wi;
                return;
            }
        }
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n");
                let title = path.file_name().map(|n| n.to_string_lossy().into_owned());
                // An untouched empty tab gives way.
                let ws = self.ws_mut();
                if ws.tabs.len() == 1 && ws.tabs[0].blank() {
                    ws.tabs.clear();
                }
                self.new_tab(title, text, None);
                self.tab_mut().path = Some(path.to_path_buf());
                // Saved as a notebook (its -- %% marks): opened as one.
                if sql::notebook::is_notebook(&self.tab().text) {
                    let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
                    self.tab_mut().set_notebook(true, d);
                } else {
                    self.tab_mut().split_package();
                }
            }
            Err(e) => self.toast(format!("{}: {e}", path.display())),
        }
    }

    pub fn save_tab(&mut self, wi: usize, ti: usize) {
        let tab = &self.session.workspaces[wi].tabs[ti];
        // (A board keeps itself.)
        if tab.board.is_some() || tab.dash.is_some() || tab.kanban {
            return;
        }
        match tab.path.clone() {
            Some(p) => match std::fs::write(&p, tab.full_text()) {
                Ok(()) => {
                    self.session.workspaces[wi].tabs[ti].modified = false;
                    if let Some(dir) = p.parent() {
                        self.files.remove(dir);
                    }
                    self.toast(format!("{} {}", t("Сохранено:", "Saved:"), p.display()));
                    self.touch();
                }
                Err(e) => self.toast(format!("{}: {e}", p.display())),
            },
            None => {
                let dir = self.session.project.clone().or_else(dirs::home_dir).unwrap_or_default();
                let name = format!("{}.sql", tab.title.replace(['/', ' '], "_"));
                self.save_as = Some((tab.id.clone(), dir.join(name).to_string_lossy().into_owned()));
            }
        }
    }

    /// Statements to run: the selection, or the statement at the cursor, or all.
    fn pick(&self, all: bool) -> Option<(String, Vec<Stmt>, Dialect)> {
        let ws = self.ws();
        let tab = self.tab();
        let conn = self.tab_conn(ws, tab)?;
        let d = self.dialect_of(Some(&conn));
        let rt = self.rt.get(&tab.id);
        let text = &tab.text;
        let (base, part) = match rt.and_then(|r| editor::selection(&r.ed)) {
            Some(r) => (r.start, &text[r]),
            None if all => (0, text.as_str()),
            None => {
                let at = rt.and_then(|r| r.ed.cursor).map_or(0, |c| c.0);
                let r = sql::statement_at(text, at, d, self.settings.blank_line_splits)?;
                (r.start, &text[r])
            }
        };
        let stmts: Vec<Stmt> = sql::split(part, d, self.settings.blank_line_splits && all).into_iter().map(|r| Stmt { sql: sql::runnable(&part[r.clone()], d), at: base + r.start }).filter(|s| !s.sql.is_empty()).collect();
        (!stmts.is_empty()).then_some((conn, stmts, d))
    }

    /// A notebook cell's own state (results, editor…), apart from its tab's.
    pub fn cell_key(tab: &str, cell: &str) -> String {
        format!("{tab}#{cell}")
    }

    /// Runs notebook cells of the current tab (None: all of them, in
    /// order); each statement gets the CTEs it uses from WITH cells above.
    pub fn run_cells(&mut self, ctx: &egui::Context, only: Option<String>) {
        self.run_cells_as(ctx, only, false);
    }

    /// As `run_cells`; `explain`: the cell's plan instead (its last
    /// statement, with the CTEs it uses).
    pub fn run_cells_as(&mut self, ctx: &egui::Context, only: Option<String>, explain: bool) {
        let tab = self.tab().clone();
        let Some(nb) = tab.notebook.as_ref() else { return };
        let Some(conn) = self.tab_conn(self.ws(), &tab) else {
            self.toast(t("Выберите подключение для вкладки", "Pick a connection for the tab"));
            return;
        };
        let d = self.dialect_of(Some(&conn));
        // Directives in some cell: every cell runs as a script, the
        // variables shared down the notebook.
        let is_sql = |c: &&crate::config::Cell| c.kind == crate::config::CellKind::Sql;
        if !explain && nb.cells.iter().filter(is_sql).any(|c| crate::script::has_directives(&c.text, d)) {
            let mut known = sql::notebook::Known::default();
            let mut progs = Vec::new();
            for c in nb.cells.iter().filter(is_sql) {
                let key = Self::cell_key(&tab.id, &c.id);
                match crate::script::parse(&c.text, 0, &c.text, d, false) {
                    Ok(mut prog) => {
                        for s in prog.sql_mut() {
                            let raw = s.sql.clone();
                            s.sql = sql::notebook::glue(&raw, &known, d);
                            known.learn(&raw, d);
                        }
                        progs.push((c.id.clone(), key, Some(prog)));
                    }
                    Err(m) => {
                        progs.push((c.id.clone(), key.clone(), None));
                        if only.as_ref().is_none_or(|o| *o == c.id) {
                            self.script_mistake(&key, m);
                        }
                    }
                }
                if only.as_ref().is_some_and(|o| *o == c.id) {
                    break;
                }
            }
            let all_names: Vec<String> = progs.iter().filter_map(|(_, _, p)| p.as_ref()).flat_map(|p| p.names()).collect();
            for (cell, key, prog) in progs {
                if only.as_ref().is_some_and(|o| *o != cell) {
                    continue;
                }
                // A cell that can't run: the ones below wait for it.
                let Some(prog) = prog else { break };
                if prog.nodes.is_empty() || self.rt.get(&key).is_some_and(|r| r.run.is_some()) {
                    continue;
                }
                self.rt.entry(key.clone()).or_default().output.clear();
                self.dispatch_script(ctx, key, prog, Some(tab.id.clone()), all_names.clone(), &conn);
            }
            return;
        }
        let mut known = sql::notebook::Known::default();
        let mut todo: Vec<(String, Vec<Stmt>)> = Vec::new();
        for c in nb.cells.iter().filter(|c| c.kind == crate::config::CellKind::Sql) {
            let mut stmts = Vec::new();
            for r in sql::split(&c.text, d, false) {
                let s = sql::runnable(&c.text[r.clone()], d);
                if s.is_empty() {
                    continue;
                }
                let only_with = sql::notebook::parse_with(&s, d).is_some_and(|w| w.main.is_empty());
                // A WITH cell run on its own shows its last CTE; run with
                // the rest, it only lends its CTEs to the cells below.
                if only.is_some() || !only_with {
                    stmts.push(Stmt { sql: sql::notebook::glue(&s, &known, d), at: r.start });
                }
                known.learn(&s, d);
            }
            let wanted = only.as_ref().is_none_or(|o| *o == c.id);
            if wanted && !stmts.is_empty() {
                todo.push((c.id.clone(), stmts));
            }
            if only.as_ref().is_some_and(|o| *o == c.id) {
                break;
            }
        }
        if todo.is_empty() {
            if only.is_some() {
                self.toast(t("Нечего выполнять", "Nothing to run"));
            }
            return;
        }
        for (cell, mut stmts) in todo {
            if explain {
                stmts = explain_stmts(stmts.split_off(stmts.len() - 1), d);
            }
            let key = Self::cell_key(&tab.id, &cell);
            if self.rt.get(&key).is_some_and(|r| r.run.is_some()) {
                continue;
            }
            self.rt.entry(key.clone()).or_default().output.clear();
            self.dispatch(ctx, key, stmts, &conn);
        }
    }

    /// The cell's results and output, kept in the notebook (written to
    /// disk with the session).
    pub fn pin_cell(&mut self, cell: &str) {
        let key = Self::cell_key(&self.tab().id, cell);
        let Some(rt) = self.rt.get(&key) else { return };
        let saved = crate::config::Saved {
            when: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(),
            tables: rt
                .results
                .iter()
                .map(|v| crate::config::SavedTable {
                    sql: v.sql.clone(),
                    cols: v.table.cols.iter().map(|c| (c.name.clone(), c.ty.clone(), c.numeric)).collect(),
                    rows: v.table.rows.clone(),
                    more: v.table.more,
                })
                .collect(),
            output: rt.output.iter().map(|l| l.text.clone()).collect(),
        };
        if let Some(c) = self.tab_mut().notebook.as_mut().and_then(|n| n.cells.iter_mut().find(|c| c.id == cell)) {
            c.saved = Some(saved);
        }
        self.touch();
        self.toast(t("Вывод блока сохранён", "The cell's output is kept"));
    }

    /// A cell's saved output, shown when nothing's been run there yet.
    pub fn restore_cell(&mut self, tab: &str, cell: &crate::config::Cell) {
        let key = Self::cell_key(tab, &cell.id);
        if self.rt.contains_key(&key) {
            return;
        }
        let mut rt = TabRt::default();
        if let Some(s) = &cell.saved {
            for tb in &s.tables {
                let table = Table { cols: tb.cols.iter().map(|(name, ty, numeric)| crate::db::Col { name: name.clone(), ty: ty.clone(), numeric: *numeric }).collect(), rows: tb.rows.clone(), more: tb.more };
                rt.results.push(ResultView::new(tb.sql.clone(), table, Duration::ZERO, None));
            }
            rt.output = s.output.iter().map(|o| LogLine { err: None, when: s.when.clone(), kind: LogKind::Note, text: o.clone(), at: None }).collect();
            rt.log.push(LogLine { err: None, when: s.when.clone(), kind: LogKind::Note, text: t("Сохранённый вывод", "Saved output").into(), at: None });
            rt.shown = if rt.results.is_empty() { if rt.output.is_empty() { Pane::Messages } else { Pane::Output } } else { Pane::Result(0) };
        }
        self.rt.insert(key, rt);
    }

    /// The notebook as plain SQL, in a new tab.
    pub fn export_notebook(&mut self, standalone: bool) {
        let tab = self.tab().clone();
        let Some(nb) = tab.notebook.as_ref() else { return };
        let d = self.dialect_of(self.tab_conn(self.ws(), &tab).as_deref());
        let text = sql::notebook::export(&nb.pieces(), d, standalone);
        let title = format!("{} (SQL)", if tab.title.is_empty() { t("блокнот", "notebook") } else { tab.title.as_str() });
        self.new_tab(Some(title), text, tab.conn.clone());
        self.tab_mut().session = tab.session.clone();
    }

    /// Whether the current tab may be turned into a notebook (or back).
    pub fn can_notebook(&self) -> bool {
        self.tab().lock.is_none() || self.tab().is_notebook()
    }

    /// The current tab as a notebook or as one text.
    pub fn toggle_notebook(&mut self) {
        // An object's code stays one text (one made a notebook before can
        // still be turned back).
        if !self.can_notebook() {
            self.toast(t("Код объекта базы блокнотом не показывается", "An object's code isn't shown as a notebook"));
            return;
        }
        let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
        let on = !self.tab().is_notebook();
        self.tab_mut().set_notebook(on, d);
        self.touch();
    }

    pub fn run(&mut self, ctx: &egui::Context, all: bool, explain: bool) {
        // A notebook: the cell being edited, or every cell.
        if self.tab().is_notebook() {
            let focus = self.rt.get(&self.tab().id).and_then(|r| r.cell_focus.clone());
            match (all, focus) {
                (false, Some(c)) => self.run_cells_as(ctx, Some(c), explain),
                (false, None) => self.toast(t("Выберите блок", "Pick a cell")),
                (true, _) => self.run_cells(ctx, None),
            }
            return;
        }
        // Directives in it: run as a script.
        if !explain && let Some((conn, base, part)) = self.script_pick(all) {
            let tab_id = self.tab().id.clone();
            if self.rt.get(&tab_id).is_some_and(|r| r.run.is_some()) {
                self.toast(t("Вкладка ещё выполняет запрос", "The tab is still running"));
                return;
            }
            let d = self.dialect_of(Some(&conn));
            let full = self.tab().text.clone();
            match crate::script::parse(&full, base, &part, d, self.settings.blank_line_splits && all) {
                Ok(prog) => self.dispatch_script(ctx, tab_id, prog, None, Vec::new(), &conn),
                Err(m) => self.script_mistake(&tab_id, m),
            }
            return;
        }
        let Some((conn, mut stmts, d)) = self.pick(all) else {
            if self.tab_conn(self.ws(), self.tab()).is_none() {
                self.toast(t("Выберите подключение для вкладки", "Pick a connection for the tab"));
            } else {
                self.toast(t("Нечего выполнять", "Nothing to run"));
            }
            return;
        };
        if explain {
            stmts.truncate(1);
            stmts = explain_stmts(stmts, d);
        }
        let tab_id = self.tab().id.clone();
        if self.rt.get(&tab_id).is_some_and(|r| r.run.is_some()) {
            self.toast(t("Вкладка ещё выполняет запрос", "The tab is still running"));
            return;
        }
        // Problems found before running: ask first.
        let errors: Vec<String> = {
            let rt = self.rt.get(&tab_id);
            let text = &self.tab().text;
            stmts.iter().flat_map(|s| {
                let r = s.at..s.at + s.sql.len();
                rt.into_iter().flat_map(|rt| rt.issues.iter()).filter(move |i| i.sev == Sev::Error && i.range.start >= r.start && i.range.start < r.end).map(|i| format!("{}: {}", line_of(text, i.range.start), i.msg)).collect::<Vec<_>>()
            }).collect()
        };
        let unsafe_dml: Vec<&Stmt> = stmts.iter().filter(|s| check::check(&s.sql, d, None).iter().any(|i| i.sev == Sev::Warning && i.range.start == 0 && matches!(sql::first_word(&s.sql).to_ascii_uppercase().as_str(), "UPDATE" | "DELETE"))).collect();
        if !errors.is_empty() || (self.settings.confirm_unsafe && !unsafe_dml.is_empty()) {
            let mut text = String::new();
            if !errors.is_empty() {
                text += t("В запросе есть ошибки:\n", "The script has errors:\n");
                for e in errors.iter().take(8) {
                    text += &format!("  • {} {e}\n", t("строка", "line"));
                }
            }
            if !unsafe_dml.is_empty() {
                text += t("UPDATE / DELETE без WHERE изменит все строки таблицы.\n", "UPDATE / DELETE without WHERE changes every row.\n");
            }
            text += t("Всё равно выполнить?", "Run anyway?");
            self.confirm = Some(Confirm { text, tab: tab_id, stmts });
            return;
        }
        self.dispatch(ctx, tab_id, stmts, &conn);
    }

    /// The text to run as a script (the whole or what's picked), when it
    /// has directives: (connection, where it starts, the text).
    fn script_pick(&self, all: bool) -> Option<(String, usize, String)> {
        let tab = self.tab();
        let conn = self.tab_conn(self.ws(), tab)?;
        let d = self.dialect_of(Some(&conn));
        let (base, part) = match self.rt.get(&tab.id).and_then(|r| editor::selection(&r.ed)) {
            Some(r) => (r.start, &tab.text[r]),
            None if all => (0, tab.text.as_str()),
            None => return None,
        };
        crate::script::has_directives(part, d).then(|| (conn, base, part.to_string()))
    }

    /// A script that can't run as written: said in its messages.
    fn script_mistake(&mut self, key: &str, m: crate::script::Mistake) {
        let rt = self.rt.entry(key.to_string()).or_default();
        let text = format!("{} {}: {}", t("Скрипт не запущен — строка", "The script didn't run: line"), m.line, m.msg);
        rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Error, text: text.clone(), at: None });
        rt.shown = Pane::Messages;
        self.toast(text);
    }

    /// Runs a script; `:name` / `&name` its directives don't give values
    /// to are asked for first. `scope`: whose variables it shares (a
    /// notebook's cells).
    pub fn dispatch_script(&mut self, ctx: &egui::Context, key: String, prog: crate::script::Program, scope: Option<String>, also: Vec<String>, conn: &str) {
        let mut prog = prog;
        let lines: Vec<String> = prog.sql_mut().into_iter().filter_map(|s| sql::garble::writes_lost(&s.sql)).collect();
        if !lines.is_empty() {
            self.lost_ask.push(LostAsk { tab: key, conn: conn.to_string(), lines, what: LostRun::Script(Box::new(prog), scope, also) });
            return;
        }
        self.dispatch_script_seen(ctx, key, prog, scope, also, conn);
    }

    /// As `dispatch_script`, "�" in it agreed to.
    pub fn dispatch_script_seen(&mut self, ctx: &egui::Context, key: String, prog: crate::script::Program, scope: Option<String>, also: Vec<String>, conn: &str) {
        let d = self.dialect_of(Some(conn));
        let mut given = prog.names();
        given.extend(also);
        let mut prog = prog;
        let sqls: Vec<String> = prog.sql_mut().into_iter().map(|s| s.sql.clone()).collect();
        let params: Vec<sql::params::Param> = sql::params::names(sqls.iter().map(String::as_str), d).into_iter().filter(|p| !given.contains(&p.name.to_lowercase())).collect();
        if !params.is_empty() {
            let stmts = prog.sql_mut().into_iter().map(|s| s.clone()).collect();
            self.param_ask.push(crate::dialogs::ParamAsk { tab: key, stmts, conn: conn.to_string(), params, d, script: Some((Box::new(prog), scope)) });
            return;
        }
        self.dispatch_script_now(ctx, key, prog, scope, conn);
    }

    pub fn dispatch_script_now(&mut self, ctx: &egui::Context, key: String, prog: crate::script::Program, scope: Option<String>, conn: &str) {
        if self.drafts_of(&key) > 0 {
            self.edit_ask.push(crate::edit_ui::Then::Script { key, prog: Box::new(prog), scope, conn: conn.to_string() });
            return;
        }
        if !self.ensure_live(ctx, conn, None) {
            return;
        }
        let Some((prog, scope)) = crate::drift::gate_script(self, &key, prog, scope, conn) else { return };
        let sid = self.seat_of(&key, conn);
        let run = self.next_run;
        self.next_run += 1;
        self.runs.insert(run, key.clone());
        self.run_seats.insert(run, sid.clone());
        let limit = self.batch(conn);
        let rt = self.rt.entry(key).or_default();
        rt.results.clear();
        rt.shown = Pane::Messages;
        rt.server_err = None;
        rt.ed.ran.begin();
        rt.run = Some(Running { run, conn: conn.to_string(), seat: sid.clone(), since: Instant::now(), stop_asked: None, progress: None });
        rt.flag = Some(CellFlag { kind: Flag::Running, quiet: None, from: rt.log.len(), warn: false });
        let go_on = self.settings.continue_on_error;
        if let Some(s) = self.ensure_seat(conn, &sid) {
            s.worker.send(Req::Script { run, prog: Box::new(prog), vars: Box::default(), scope, limit, go_on });
        }
    }

    /// Runs statements; with `:name` / `&name` in them, asks for their
    /// values first.
    pub fn dispatch(&mut self, ctx: &egui::Context, tab_id: String, stmts: Vec<Stmt>, conn: &str) {
        let lines: Vec<String> = stmts.iter().filter_map(|s| sql::garble::writes_lost(&s.sql)).collect();
        if !lines.is_empty() {
            self.lost_ask.push(LostAsk { tab: tab_id, conn: conn.to_string(), lines, what: LostRun::Stmts(stmts) });
            return;
        }
        self.dispatch_seen(ctx, tab_id, stmts, conn);
    }

    /// As `dispatch`, "�" in it agreed to.
    pub fn dispatch_seen(&mut self, ctx: &egui::Context, tab_id: String, stmts: Vec<Stmt>, conn: &str) {
        let d = self.dialect_of(Some(conn));
        let params = sql::params::names(stmts.iter().map(|s| s.sql.as_str()), d);
        if !params.is_empty() {
            self.param_ask.push(crate::dialogs::ParamAsk { tab: tab_id, stmts, conn: conn.to_string(), params, d, script: None });
            return;
        }
        self.dispatch_now(ctx, tab_id, stmts, conn);
    }

    pub fn dispatch_now(&mut self, ctx: &egui::Context, tab_id: String, stmts: Vec<Stmt>, conn: &str) {
        if self.drafts_of(&tab_id) > 0 {
            self.edit_ask.push(crate::edit_ui::Then::Run { tab: tab_id, stmts, conn: conn.to_string() });
            return;
        }
        if !self.ensure_live(ctx, conn, Some((tab_id.clone(), stmts.clone()))) {
            return;
        }
        let Some(stmts) = crate::drift::gate_run(self, &tab_id, stmts, conn) else { return };
        let sid = self.seat_of(&tab_id, conn);
        let run = self.next_run;
        self.next_run += 1;
        self.runs.insert(run, tab_id.clone());
        self.run_seats.insert(run, sid.clone());
        let limit = self.batch(conn);
        let rt = self.rt.entry(tab_id).or_default();
        rt.results.clear();
        rt.shown = Pane::Messages;
        rt.server_err = None;
        rt.ed.ran.begin();
        rt.run = Some(Running { run, conn: conn.to_string(), seat: sid.clone(), since: Instant::now(), stop_asked: None, progress: None });
        rt.flag = Some(CellFlag { kind: Flag::Running, quiet: None, from: rt.log.len(), warn: false });
        let go_on = self.settings.continue_on_error;
        if let Some(s) = self.ensure_seat(conn, &sid) {
            s.worker.send(Req::Run { run, stmts, limit, go_on });
        }
    }

    /// Rows a batch takes.
    pub fn batch(&self, conn: &str) -> usize {
        self.spec(conn).map(|s| s.row_limit).filter(|&n| n > 0).unwrap_or(self.settings.row_limit).max(1)
    }

    /// More rows of a result whose cursor's open (`all`: to the end).
    pub fn fetch_more(&mut self, tab: &str, i: usize, all: bool) {
        let Some((run, conn)) = self.rt.get(tab).and_then(|r| r.results.get(i)).and_then(|v| v.cursor.clone()) else { return };
        let n = self.batch(&conn);
        let Some(s) = self.run_seat(run, &conn) else { return };
        s.worker.send(Req::More { run, n, all });
        if let Some(v) = self.rt.get_mut(tab).and_then(|r| r.results.get_mut(i)) {
            v.loading = Some(all);
            v.loading_since = Some(Instant::now());
        }
    }

    /// The rest of a result's open cursor written to the file `sink`
    /// (holding the rows shown so far) as it comes, kept out of the table.
    pub fn drain_to(&mut self, tab: &str, i: usize, sink: crate::export::Sink) {
        let Some((run, conn)) = self.rt.get(tab).and_then(|r| r.results.get(i)).and_then(|v| v.cursor.clone()) else { return };
        let Some(s) = self.run_seat(run, &conn) else { return };
        s.worker.send(Req::Drain { run, sink: Box::new(sink) });
        if let Some(v) = self.rt.get_mut(tab).and_then(|r| r.results.get_mut(i)) {
            v.loading = Some(true);
            v.loading_since = Some(Instant::now());
            v.exporting = Some(0);
        }
    }

    /// The result's cursor closes (what's loaded stays).
    pub fn fetch_stop(&mut self, tab: &str, i: usize) {
        let Some((run, conn)) = self.rt.get(tab).and_then(|r| r.results.get(i)).and_then(|v| v.cursor.clone()) else { return };
        if let Some(s) = self.run_seat(run, &conn) {
            s.worker.send(Req::StopFetch);
        }
    }

    /// The session a run went to.
    fn run_seat(&self, run: u64, conn: &str) -> Option<&Seat> {
        let sid = self.run_seats.get(&run)?;
        self.live.get(conn)?.seats.get(sid)
    }

    pub fn cancel(&mut self) {
        let id = self.tab().id.clone();
        // A notebook's cells: each one running stops.
        if self.tab().is_notebook() {
            let prefix = format!("{id}#");
            let running: Vec<String> = self.rt.iter().filter(|(k, r)| k.starts_with(&prefix) && r.run.is_some()).map(|(k, _)| k.clone()).collect();
            // Each of its own: the others' runs in the same session go on.
            for k in &running {
                self.cancel_key(k);
            }
            if running.is_empty() {
                let loading: Vec<(String, usize)> = self.rt.iter().filter(|(k, _)| k.starts_with(&prefix)).flat_map(|(k, r)| r.results.iter().enumerate().filter(|(_, v)| v.loading.is_some()).map(|(i, _)| (k.clone(), i)).collect::<Vec<_>>()).collect();
                for (k, i) in loading {
                    self.fetch_stop(&k, i);
                }
            }
            return;
        }
        self.cancel_key(&id);
    }

    /// Stops what runs under `id` (a tab or a notebook's cell): its
    /// statement, or else the rows being loaded.
    pub fn cancel_key(&mut self, id: &str) {
        let id = id.to_string();
        // Nothing running: rows being loaded stop.
        if self.rt.get(&id).is_some_and(|r| r.run.is_none()) {
            let loading: Vec<usize> = self.rt[&id].results.iter().enumerate().filter(|(_, v)| v.loading.is_some()).map(|(i, _)| i).collect();
            for i in loading {
                self.fetch_stop(&id, i);
            }
            return;
        }
        // Asked again once it hangs: ended by force.
        if self.rt.get(&id).and_then(|r| r.run.as_ref()).is_some_and(Running::hung) {
            self.force_key(&id);
            return;
        }
        let Some(r) = self.rt.get_mut(&id).and_then(|r| r.run.as_mut()) else { return };
        r.stop_asked.get_or_insert_with(Instant::now);
        let (run, conn, sid) = (r.run, r.conn.clone(), r.seat.clone());
        let Some(s) = self.live.get(&conn).and_then(|l| l.seats.get(&sid)) else { return };
        // Still waiting its turn (another tab's run is on): it's over now.
        if !s.worker.cancel_run(run) {
            self.tx.send(crate::db::Event { conn, generation: s.worker.generation, what: What::Finished { run, cancelled: true } }).ok();
            self.ctx.request_repaint();
        }
    }

    /// Ends by force what runs under `id`, the server not answering the
    /// stop: the session's given up on and made anew (what else waited in
    /// it ends too), and the server's end of it ended from the other one.
    pub fn force_key(&mut self, id: &str) {
        let Some((run, conn, sid)) = self.rt.get(id).and_then(|r| r.run.as_ref()).map(|r| (r.run, r.conn.clone(), r.seat.clone())) else { return };
        let Some(l) = self.live.get_mut(&conn) else { return };
        let Some(seat) = l.seats.get_mut(&sid) else { return };
        // Not the one that hangs (it waits its turn): only its turn ends.
        if seat.worker.current() != run {
            if !seat.worker.cancel_run(run) {
                self.tx.send(crate::db::Event { conn, generation: seat.worker.generation, what: What::Finished { run, cancelled: true } }).ok();
            }
            return;
        }
        let server = seat.worker.server_id();
        seat.worker.abandon();
        let fresh = Worker::spawn_sharing(l.spec.clone(), l.pass.clone(), self.tx.clone(), self.ctx.clone(), l.scopes.clone());
        fresh.take_over(&seat.worker);
        seat.worker = fresh;
        seat.up = false;
        let lost_tx = std::mem::take(&mut seat.pending);
        if let Some(sid) = &server {
            l.meta.send(Req::Kill { id: sid.clone() });
        }
        // This run only: the ones queued behind it go on in the new session.
        let mut dropped = Vec::new();
        for k in [id.to_string()] {
            let Some(rt) = self.rt.get_mut(&k) else { continue };
            let Some(r) = rt.run.take() else { continue };
            self.runs.remove(&r.run);
            rt.ed.ran.over(r.run, true);
            dropped.push(r.run);
            rt.last_run = Some((r.since.elapsed(), true));
            if let Some(f) = rt.flag.as_mut() {
                f.kind = Flag::Warn;
                f.quiet = None;
            }
            for v in rt.results.iter_mut().filter(|v| v.cursor.as_ref().is_some_and(|c| c.0 == r.run)) {
                v.cursor = None;
                v.loading = None;
            }
            let text = t("Запрос прерван принудительно: сервер не ответил на остановку, сессия закрыта и открыта заново", "Run ended by force: the server didn't answer the stop, the session was closed and opened anew");
            rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Error, text: text.into(), at: None });
            if lost_tx {
                rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Note, text: t("Незафиксированные изменения той сессии потеряны", "That session's uncommitted changes are lost").into(), at: None });
            }
        }
        self.cursors.retain(|run, _| !dropped.contains(run));
        if server.is_none() {
            self.toast(t("Сессия брошена; на сервере запрос может ещё доработать сам", "Session given up on; on the server the query may still run its course"));
        }
    }

    /// A notebook's SQL cells laid out, each on its own (Markdown stays).
    pub fn format_all_cells(&mut self) {
        let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
        let o = self.settings.format;
        if let Some(nb) = self.tab_mut().notebook.as_mut() {
            for c in nb.cells.iter_mut().filter(|c| c.kind == crate::config::CellKind::Sql && !c.text.trim().is_empty()) {
                c.text = sql::fmt::format(&c.text, d, o).trim_end().to_string();
            }
        }
        self.touch();
    }

    /// One cell laid out.
    pub fn format_cell(&mut self, i: usize) {
        let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
        let o = self.settings.format;
        if let Some(c) = self.tab_mut().notebook.as_mut().and_then(|n| n.cells.get_mut(i)).filter(|c| c.kind == crate::config::CellKind::Sql) {
            c.text = sql::fmt::format(&c.text, d, o).trim_end().to_string();
        }
        self.touch();
    }

    /// Stretches of the tab read in the wrong encoding that can be read
    /// back (both parts of a split package, every cell of a notebook).
    pub fn garbled(&self) -> usize {
        let tab = self.tab();
        let n = |s: &str| sql::garble::find(s).iter().filter(|g| g.fixed.is_some()).count();
        match tab.notebook.as_ref().filter(|nb| nb.on) {
            Some(nb) => nb.cells.iter().map(|c| n(&c.text)).sum(),
            None => n(&tab.text) + tab.other.as_deref().map_or(0, n),
        }
    }

    /// Stretches of letters lost ("�") in the tab, where the bytes its object
    /// has in the database can be looked at (Oracle's PL/SQL).
    pub fn lost_letters(&self) -> usize {
        use crate::db::ObjKind::*;
        let tab = self.tab();
        let Some(o) = tab.origin.as_ref().filter(|o| matches!(o.kind, Function | Procedure | Package | Type | Trigger)) else { return 0 };
        if tab.is_notebook() || self.dialect_of(Some(&o.conn)) != Dialect::Oracle {
            return 0;
        }
        sql::garble::lost_count(&tab.text) + tab.other.as_deref().map_or(0, sql::garble::lost_count)
    }

    /// `garbled()` and `lost_letters()` for the toolbar, drawn each frame:
    /// counted anew only once the text's been still for a moment.
    pub fn marks_seen(&mut self) -> (usize, usize) {
        let tab = self.tab();
        let key = egui::Id::new((&tab.id, &tab.text, &tab.other, tab.is_notebook(), tab.origin.is_some(), tab.notebook.as_ref().map(|nb| nb.cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>())));
        let same_tab = self.marks.tab == tab.id;
        if self.marks.counted == Some(key) {
            return self.marks.n;
        }
        if !same_tab {
            self.marks = Marks { tab: tab.id.clone(), ..Default::default() };
        } else if self.marks.seen.is_none_or(|(k, _)| k != key) {
            self.marks.seen = Some((key, Instant::now()));
        }
        let still = std::time::Duration::from_millis(300);
        if let Some(since) = self.marks.seen.map(|s| s.1.elapsed()).filter(|d| *d < still) {
            self.ctx.request_repaint_after(still - since);
            return self.marks.n;
        }
        self.marks.n = (self.garbled(), self.lost_letters());
        self.marks.counted = Some(key);
        self.marks.n
    }

    /// Asks the database for the bytes of the tab's object.
    pub fn check_bytes(&mut self) {
        if self.refuse_locked() {
            return;
        }
        if self.tab_held_elsewhere() {
            return;
        }
        let tab = self.tab();
        let (id, Some(o)) = (tab.id.clone(), tab.origin.clone()) else { return };
        let ctx = self.ctx.clone();
        if self.ensure_live(&ctx, &o.conn, None)
            && let Some(l) = self.live.get(&o.conn)
        {
            l.meta.send(crate::db::Req::Bytes { tab: id, path: o.path });
        }
    }

    /// The bytes came: letters whole there put in place of "�" here.
    fn bytes_came(&mut self, id: &str, text: Result<[String; 2], String>) {
        let whole = match text {
            Ok(w) => w,
            Err(e) => {
                self.toast(format!("{}: {e}", t("Не удалось прочитать байты", "Couldn't read the bytes")));
                return;
            }
        };
        let Some(tab) = self.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|x| x.id == id) else { return };
        if tab.lock == Some(true) {
            return;
        }
        let mut n = 0;
        let mut left = 0;
        let ctx = self.ctx.clone();
        let mut fix = |s: &mut String, whole: &str, body: bool| {
            let (f, k) = sql::garble::fill(s, whole);
            if k > 0 {
                editor::replacing(&ctx, id, body, s);
                *s = f;
                n += k;
            }
            left += sql::garble::lost_count(s);
        };
        match tab.other.as_mut() {
            Some(o) => {
                let body = tab.on_body;
                fix(&mut tab.text, &whole[body as usize], body);
                fix(o, &whole[!body as usize], !body);
            }
            None => fix(&mut tab.text, &whole.concat(), tab.on_body),
        }
        if n > 0 {
            tab.modified = tab.path.is_some();
            self.touch();
        }
        let there = whole.iter().any(|w| sql::garble::lost(w));
        let rest = if there { t("Буквы потеряны и в базе: нужен целый исходник", "The letters are lost in the database too: a whole source is needed") } else { t("Эти строки в базе не нашлись: сверьте текст с базой", "These lines weren't found in the database: compare the text with it") };
        self.toast(match (n, left) {
            (0, _) => rest.to_string(),
            (_, 0) => format!("{}: {n}. {}", t("Восстановлено мест", "Places read back"), t("Выполните скрипт, чтобы исправить объект в базе", "Run the script to mend the object in the database")),
            _ => format!("{}: {n}, {}: {left}. {rest}", t("Восстановлено мест", "Places read back"), t("осталось потерянных", "still lost")),
        });
    }

    /// Reads back all the tab's text in the wrong encoding.
    pub fn fix_encoding(&mut self) {
        if self.refuse_locked() {
            return;
        }
        if self.tab_held_elsewhere() {
            self.toast(t("Эту вкладку сейчас правят в другом окне", "This tab is being edited in another window"));
            return;
        }
        let mut n = 0;
        let ctx = self.ctx.clone();
        let tab = self.tab_mut();
        let (id, body) = (tab.id.clone(), tab.on_body);
        // (`part`: whose undo takes it back; a cell's isn't kept.)
        let mut fix = |s: &mut String, part: Option<bool>| {
            let (f, k) = sql::garble::fix_all(s);
            if k > 0 {
                if let Some(b) = part {
                    editor::replacing(&ctx, &id, b, s);
                }
                *s = f;
                n += k;
            }
        };
        match tab.notebook.as_mut().filter(|nb| nb.on) {
            Some(nb) => nb.cells.iter_mut().for_each(|c| fix(&mut c.text, None)),
            None => {
                fix(&mut tab.text, Some(body));
                if let Some(o) = tab.other.as_mut() {
                    fix(o, Some(!body));
                }
            }
        }
        if n == 0 {
            self.toast(t("Текста в неверной кодировке не найдено", "No text in the wrong encoding found"));
            return;
        }
        let tab = self.tab_mut();
        tab.modified = tab.path.is_some();
        self.touch();
        self.toast(format!("{}: {n}", t("Восстановлено мест", "Places read back")));
    }

    pub fn format(&mut self) {
        if self.refuse_locked() {
            return;
        }
        if self.tab_held_elsewhere() {
            self.toast(t("Эту вкладку сейчас правят в другом окне", "This tab is being edited in another window"));
            return;
        }
        if self.tab().is_notebook() {
            let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
            let o = self.settings.format;
            let focus = self.rt.get(&self.tab().id).and_then(|r| r.cell_focus.clone());
            if let Some(c) = self.tab_mut().notebook.as_mut().and_then(|n| n.cells.iter_mut().find(|c| Some(&c.id) == focus.as_ref() && c.kind == crate::config::CellKind::Sql)) {
                c.text = sql::fmt::format(&c.text, d, o).trim_end().to_string();
            }
            self.touch();
            return;
        }
        let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
        let o = self.settings.format;
        let id = self.tab().id.clone();
        let sel = self.rt.get(&id).and_then(|r| editor::selection(&r.ed));
        let tab = self.tab_mut();
        match sel {
            Some(r) => {
                let f = sql::fmt::format(&tab.text[r.clone()], d, o);
                tab.text.replace_range(r.clone(), &f);
            }
            None => tab.text = sql::fmt::format(&tab.text, d, o),
        }
        tab.modified = tab.path.is_some();
        self.touch();
    }

    fn take_events(&mut self, ctx: &egui::Context) {
        self.ask_parts(ctx);
        self.ask_values(ctx);
        self.ask_about(ctx);
        while let Ok(ev) = self.rx.try_recv() {
            let Some(l) = self.live.get_mut(&ev.conn) else { continue };
            let from_meta = ev.generation == l.meta.generation;
            // The session it's from (none: the tree's).
            let from = l.seats.iter().find(|(_, s)| s.worker.generation == ev.generation).map(|(sid, _)| sid.clone());
            if !from_meta && from.is_none() {
                continue;
            }
            // A named session's troubles are its own: the connection's state
            // follows the common one and the tree's.
            let named = from.as_ref().is_some_and(|s| !s.is_empty());
            match ev.what {
                What::Killed(r) => {
                    let name = l.spec.title();
                    match r {
                        Ok(()) => self.toast(format!("{name}: {}", t("зависшая сессия завершена на сервере", "the hung session was ended on the server"))),
                        Err(m) => self.toast(format!("{name}: {} ({m})", t("не удалось завершить зависшую сессию на сервере — она закроется, когда запрос вернётся", "couldn't end the hung session on the server; it closes once the query returns"))),
                    }
                }
                What::Connecting => {
                    if !named && (from_meta || l.state != ConnState::Ready) {
                        l.state = ConnState::Connecting;
                    }
                }
                What::Connected { version } => {
                    if let Some(s) = from.as_ref().and_then(|s| l.seats.get_mut(s)) {
                        s.up = true;
                    }
                    let first = l.state != ConnState::Ready;
                    l.state = ConnState::Ready;
                    l.version = version;
                    if from_meta {
                        self.tree_search.connected(&ev.conn);
                    }
                    if from_meta && first {
                        let conn = ev.conn.clone();
                        self.request_children(&conn, Vec::new());
                        self.refresh_relations(&conn);
                        self.open_nodes.insert((conn, Vec::new()));
                    }
                }
                What::Password(i) => {
                    l.pw = i;
                    l.pw_until = i.left.map(|s| chrono::Utc::now().timestamp() + s);
                }
                What::ConnectFailed(m) => {
                    if !named {
                        l.state = ConnState::Failed(m.clone());
                    }
                    if let Some(s) = from.as_ref().and_then(|s| l.seats.get_mut(s)) {
                        s.up = false;
                    }
                    let conn = ev.conn.clone();
                    // Runs waiting on it end.
                    for rt in self.rt.values_mut() {
                        if rt.run.as_ref().is_some_and(|r| r.conn == conn && from.as_ref() == Some(&r.seat)) {
                            rt.run = None;
                            rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Error, text: format!("{}: {m}", t("Нет подключения", "Not connected")), at: None });
                            rt.shown = Pane::Messages;
                        }
                    }
                    if from_meta && crate::pw::expired(&m) {
                        self.live.remove(&conn);
                        // (One window at a time: the other's asked for
                        // once it's connected again.)
                        if self.pw_change.is_none() {
                            self.change_password(&conn, true);
                        }
                        self.tree.insert((conn, Vec::new()), Node::Failed(m));
                    } else if from_meta && auth_failed(&m) && self.ask.is_none() {
                        let save = self.spec(&conn).is_some_and(|s| s.save_password);
                        self.live.remove(&conn);
                        self.ask = Some(PasswordAsk { conn, password: String::new(), save, error: Some(m), then: None });
                    } else if from_meta {
                        self.tree.insert((conn, Vec::new()), Node::Failed(m));
                    }
                }
                What::Lost(m) => {
                    let conn = ev.conn.clone();
                    let seat = from.as_ref().and_then(|s| l.seats.get_mut(s));
                    let mut dropped = false;
                    if let Some(s) = seat {
                        dropped = std::mem::take(&mut s.pending);
                        s.up = false;
                    }
                    if !named {
                        l.state = ConnState::Failed(m.clone());
                    }
                    let mut text = format!("{}: {m}", t("Связь потеряна, переподключусь при следующем запросе", "Link lost, will reconnect on the next request"));
                    if named {
                        let sid = from.clone().unwrap_or_default();
                        text = format!("{}: {text}", self.seat_name(&sid));
                    }
                    if dropped {
                        text += &format!("\n{}", t("Незафиксированные изменения потеряны.", "Uncommitted changes are lost."));
                    }
                    let _ = conn;
                    self.toast(text);
                }
                What::Tx { auto, pending } => {
                    if let Some(s) = from.as_ref().and_then(|s| l.seats.get_mut(s)) {
                        s.auto = auto;
                        s.pending = pending;
                    }
                }
                What::EditTarget { id, target } => self.took_target(id, target),
                What::Edited { id, result } => self.edited(id, result),
                What::TxDone { op, result } => {
                    let mut name = l.spec.title();
                    if named {
                        let sid = from.clone().unwrap_or_default();
                        name = format!("{name} · {}", self.seat_name(&sid));
                    }
                    if result.is_ok() {
                        crate::drift::ended(self, &ev.conn, from.as_deref().unwrap_or_default(), op == TxOp::Rollback);
                    }
                    match result {
                        Ok(()) => match op {
                            TxOp::Commit => self.toast(format!("{name}: {}", t("изменения зафиксированы", "changes committed"))),
                            TxOp::Rollback => self.toast(format!("{name}: {}", t("изменения откачены", "changes rolled back"))),
                            TxOp::Auto(_) => {}
                        },
                        Err(m) => {
                            self.quitting = None;
                            self.toast(format!("{name}: {m}"));
                        }
                    }
                }
                What::Started { run, index: _, at, sql } => {
                    let d = self.dialect_of(Some(&ev.conn));
                    if let Some(rt) = self.runs.get(&run).and_then(|t| self.rt.get_mut(t)) {
                        rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Run, text: head(&sql, 200), at: Some(at) });
                        rt.ed.ran.started(run, at, &sql, d);
                    }
                }
                What::Progress { run, text } => {
                    if let Some(r) = self.runs.get(&run).and_then(|t| self.rt.get_mut(t)).and_then(|rt| rt.run.as_mut()) {
                        r.progress = Some(text);
                    }
                }
                What::ScriptError { run, line, msg } => {
                    if let Some(rt) = self.runs.get(&run).and_then(|t| self.rt.get_mut(t)) {
                        let text = format!("{} {line}: {msg}", t("Директива, строка", "Directive, line"));
                        rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Error, text, at: None });
                        rt.shown = Pane::Messages;
                        if let Some(f) = rt.flag.as_mut() {
                            f.warn = true;
                        }
                    }
                }
                What::Note { run, text } => {
                    if let Some(rt) = self.runs.get(&run).and_then(|t| self.rt.get_mut(t)) {
                        if let Some(f) = rt.flag.as_mut().filter(|_| is_warning(&text)) {
                            f.warn = true;
                        }
                        rt.output.push(LogLine { err: None, when: now(), kind: LogKind::Note, text, at: None });
                    }
                }
                What::Page { run, at, sql, table, took } => {
                    let conn = ev.conn.clone();
                    if let Some(tab) = self.runs.get(&run).cloned() {
                        let rt = self.rt.entry(tab.clone()).or_default();
                        rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Ok, text: format!("{} {} ({}) · {}", table.rows.len(), t("строк", "rows"), t("есть ещё — догружаются по запросу", "more to load on demand"), fmt_took(took)), at: Some(at) });
                        rt.ed.ran.ended(run, How::Rows(table.rows.len(), true), took, now());
                        let seat = self.run_seats.get(&run).cloned().unwrap_or_default();
                        let mut v = ResultView::new(sql, table, took, Some((run, conn.clone())));
                        v.from = Some((conn, seat));
                        v.arrange(&rt.col_orders);
                        rt.results.push(v);
                        if rt.shown == Pane::Messages {
                            rt.shown = Pane::Result(rt.results.len() - 1);
                        }
                        self.cursors.insert(run, tab);
                    }
                }
                What::Rows { run, rows, more, open, error } => {
                    let Some(tab) = self.cursors.get(&run).cloned() else { continue };
                    if !open {
                        self.cursors.remove(&run);
                    }
                    let Some(rt) = self.rt.get_mut(&tab) else { continue };
                    if let Some(e) = error {
                        rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Error, text: e, at: None });
                    }
                    if let Some(v) = rt.results.iter_mut().find(|v| v.cursor.as_ref().is_some_and(|c| c.0 == run)) {
                        let from = v.table.rows.len();
                        v.table.rows.extend(rows);
                        v.table.more = more;
                        rt.ed.ran.rows(run, v.table.rows.len(), more);
                        v.totals_stale = true;
                        if !v.sort.is_empty() || !v.filter.is_empty() {
                            crate::results::reorder(v);
                        } else {
                            v.order.extend(from..v.table.rows.len());
                        }
                        if !open {
                            v.cursor = None;
                            v.loading = None;
                        } else if v.loading == Some(false) {
                            v.loading = None;
                        }
                    }
                }
                What::Exporting { run, rows } => {
                    if let Some(v) = self.cursors.get(&run).and_then(|t| self.rt.get_mut(t)).and_then(|rt| rt.results.iter_mut().find(|v| v.cursor.as_ref().is_some_and(|c| c.0 == run))) {
                        v.exporting = Some(rows);
                    }
                }
                What::Exported { run, msg } => {
                    if let Some(v) = self.cursors.get(&run).and_then(|t| self.rt.get_mut(t)).and_then(|rt| rt.results.iter_mut().find(|v| v.cursor.as_ref().is_some_and(|c| c.0 == run))) {
                        v.exporting = None;
                    }
                    match msg {
                        Ok(m) => self.toast(m),
                        Err(e) => self.toast(format!("{}: {e}", t("Не сохранить", "Can't save"))),
                    }
                }
                What::Result { run, index: _, at, sql, outcome, took } => {
                    let dialect = self.dialect_of(Some(&ev.conn));
                    let rels = self.live.get(&ev.conn).map(|l| l.rels.clone()).unwrap_or_default();
                    let keys = self.live.get(&ev.conn).map(|l| l.keys.clone()).unwrap_or_default();
                    let ddl = matches!(sql::first_word(&sql).to_ascii_uppercase().as_str(), "CREATE" | "DROP" | "ALTER" | "RENAME" | "TRUNCATE" | "COMMENT");
                    if ddl && let Some(tab) = self.runs.get(&run).cloned() {
                        let seat = self.run_seats.get(&run).cloned().unwrap_or_default();
                        crate::drift::ran(self, &tab, &ev.conn, &seat, &sql, outcome.as_ref().err());
                    }
                    if let Some(rt) = self.runs.get(&run).and_then(|t| self.rt.get_mut(t)) {
                        let ms = fmt_took(took);
                        let how = match &outcome {
                            Ok(Outcome::Rows(t)) => How::Rows(t.rows.len(), t.more),
                            Ok(Outcome::Done(n)) => How::Done(*n),
                            Err(f) => How::Failed(crate::db::errors::understand(&f.message, f.at, &sql, &rels, &keys, dialect).0.sentence()),
                        };
                        rt.ed.ran.ended(run, how, took, now());
                        match outcome {
                            Ok(Outcome::Rows(table)) => {
                                let more = if table.more { format!(" ({})", t("есть ещё", "more exist")) } else { String::new() };
                                rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Ok, text: format!("{} {}{more} · {ms}", table.rows.len(), t("строк", "rows")), at: Some(at) });
                                let mut v = ResultView::new(sql, table, took, None);
                                v.from = Some((ev.conn.clone(), self.run_seats.get(&run).cloned().unwrap_or_default()));
                                v.arrange(&rt.col_orders);
                                v.at = Some(at);
                                // A loop's next pass: in place of the last one's.
                                if let Some(old) = rt.results.iter_mut().find(|r| r.at == Some(at) && r.cursor.is_none()) {
                                    *old = v;
                                } else {
                                    rt.results.push(v);
                                }
                                if rt.shown == Pane::Messages {
                                    rt.shown = Pane::Result(rt.results.len() - 1);
                                }
                            }
                            Ok(Outcome::Done(n)) => {
                                // UPDATE / DELETE that changed nothing.
                                if n == Some(0) {
                                    if let Some(f) = rt.flag.as_mut() {
                                        f.warn = true;
                                    }
                                }
                                let what = match n {
                                    Some(n) => format!("{} {n}", t("Готово, строк затронуто:", "Done, rows affected:")),
                                    None => t("Готово", "Done").to_string(),
                                };
                                rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Ok, text: format!("{what} · {ms}"), at: Some(at) });
                            }
                            Err(f) => {
                                // In plain words, the name it's about underlined.
                                let (plain, place) = crate::db::errors::understand(&f.message, f.at, &sql, &rels, &keys, dialect);
                                let place = place.map(|r| at + r.start..at + r.end);
                                let tip = match &plain.hint {
                                    Some(h) => format!("{}\n{h}", plain.sentence()),
                                    None => plain.sentence(),
                                };
                                rt.server_err = Some((place.clone().unwrap_or(at..at + sql.len().min(1)), tip));
                                let text = plain.sentence();
                                let err = crate::app::ErrInfo { code: plain.code, raw: f.message, hint: plain.hint };
                                rt.log.push(LogLine { err: Some(Box::new(err)), when: now(), kind: LogKind::Error, text, at: place.map(|r| r.start).or(f.at.map(|p| at + p)).or(Some(at)) });
                                rt.shown = Pane::Messages;
                            }
                        }
                    }
                    if ddl {
                        let conn = ev.conn.clone();
                        self.refresh_relations(&conn);
                        // Open folders get looked at again.
                        let open: Vec<Vec<String>> = self.tree.keys().filter(|(c, _)| *c == conn).map(|(_, p)| p.clone()).collect();
                        for p in open {
                            if self.open_nodes.contains(&(conn.clone(), p.clone())) {
                                self.request_children(&conn, p);
                            } else {
                                self.tree_stale.insert((conn.clone(), p));
                            }
                        }
                    }
                }
                What::Finished { run, cancelled } => {
                    if let Some(tab) = self.runs.remove(&run) {
                        if let Some(rt) = self.rt.get_mut(&tab) {
                            rt.drift.due = true;
                            if rt.run.as_ref().is_some_and(|r| r.run == run) {
                                let took = rt.run.take().map(|r| r.since.elapsed()).unwrap_or_default();
                                rt.last_run = Some((took, cancelled));
                                rt.ed.ran.over(run, cancelled);
                                if let Some(f) = rt.flag.as_mut() {
                                    let failed = rt.log.get(f.from..).is_some_and(|l| l.iter().any(|l| l.kind == LogKind::Error));
                                    // (Stopped by hand: a warning, whatever the server said about it.)
                                    f.kind = if cancelled || (!failed && f.warn) { Flag::Warn } else if failed { Flag::Error } else { Flag::Ok };
                                    f.quiet = None;
                                }
                                if cancelled {
                                    rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Note, text: t("Отменено", "Cancelled").into(), at: None });
                                } else {
                                    rt.log.push(LogLine { err: None, when: now(), kind: LogKind::Note, text: format!("{} · {}", t("Завершено", "Finished"), fmt_took(took)), at: None });
                                }
                            }
                        }
                    }
                }
                What::Children { path, items } => {
                    let key = (ev.conn.clone(), path);
                    let refreshed = self.tree_refreshing.remove(&key);
                    match items {
                        Ok(v) => {
                            // The new list in place of the old: what's new comes in,
                            // what's gone goes.
                            self.tree.insert(key, Node::Ready(v));
                            self.tree_dirty = true;
                        }
                        // A refresh that failed: the old list stays.
                        Err(e) if refreshed && matches!(self.tree.get(&key), Some(Node::Ready(_))) => self.toast(format!("{}: {e}", t("Не удалось обновить дерево", "Couldn't refresh the tree"))),
                        Err(e) => {
                            self.tree.insert(key, Node::Failed(e));
                        }
                    }
                }
                What::Source { path, kind, open_as: _, into: Some(into), text } => {
                    let origin = text.as_ref().ok().and_then(|s| crate::drift::origin(&ev.conn, path, kind, s, self.settings.format.bare_names, self.dialect_of(Some(&ev.conn))));
                    let bare = self.settings.format.bare_names;
                    let d = self.dialect_of(Some(&ev.conn));
                    let s = match text {
                        Ok(s) if bare => crate::sql::complete::bare_names(&s, d),
                        Ok(s) => s,
                        Err(e) => format!("-- {}\n", e.replace('\n', "\n-- ")),
                    };
                    if let Some(tb) = self.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == into) {
                        tb.text = s;
                        tb.other = None;
                        if tb.object.is_none() {
                            tb.split_package();
                        }
                        tb.origin = origin;
                        // Opened from a search: what was looked for, picked.
                        let text = tb.text.clone();
                        if let Some(rt) = self.rt.get_mut(&into) {
                            rt.drift = Default::default();
                            if let Some(q) = rt.find_after_load.take() {
                                if let Some(r) = crate::search::find_in(&text, &q, false, false).into_iter().next() {
                                    rt.ed.select = Some((r.start, r.end));
                                }
                            }
                        }
                        self.touch();
                    }
                }
                What::Searched { q, code, found } => {
                    if code {
                        if self.find.db_asked.as_ref().is_some_and(|(c, aq)| *c == ev.conn && *aq == q) {
                            self.find.db_hits = Some(found);
                        }
                    } else {
                        self.tree_search.answered(&ev.conn, &q, found);
                    }
                }
                What::Located { name, found } => match found {
                    Ok(Some((path, kind))) => {
                        let conn = ev.conn.clone();
                        let title = path.last().cloned().unwrap_or(name).split('(').next().unwrap_or_default().to_string();
                        match kind {
                            crate::db::ObjKind::Table | crate::db::ObjKind::Job => self.open_object(&conn, path, kind, title),
                            k if k.has_source() || k == crate::db::ObjKind::Synonym => self.open_source_next(&conn, path, k, title),
                            _ => {}
                        }
                    }
                    Ok(None) => self.toast(format!("«{name}» — {}", t("в базе не найдено", "not found in the database"))),
                    Err(e) => self.toast(e),
                },
                What::Described { key, def } => {
                    if let Some(d) = self.rt.get_mut(&key).and_then(|r| r.design.as_mut()) {
                        d.take(def);
                    }
                }
                What::ImportStep { done, total, .. } => crate::import_ui::step(self, done, total),
                What::Imported { result, .. } => crate::import_ui::finished(self, result),
                What::Applied { key, result } => {
                    let conn = ev.conn.clone();
                    let ctx = self.ctx.clone();
                    let msg = |n: usize| format!("{}: {n}", t("Готово, выполнено команд", "Done, statements run"));
                    if let Some(mut d) = self.rt.get_mut(&key).and_then(|r| r.design.take()) {
                        d.busy = false;
                        match result {
                            Ok(n) => {
                                d.status = Some(Ok(msg(n)));
                                // A new job: from now on the one made (by the name given).
                                let mut folder = None;
                                if let crate::design_ui::Loaded::Job(je) = &d.loaded {
                                    if je.orig.is_none() {
                                        let name = if d.kind == Kind::Oracle { je.cur.name.to_uppercase() } else { je.cur.name.clone() };
                                        folder = Some(d.path.clone());
                                        d.path.push(name.clone());
                                        if let Some(tb) = self.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == key) {
                                            tb.title = format!("⏱ {name}");
                                            if let Some(o) = tb.object.as_mut() {
                                                o.path = d.path.clone();
                                            }
                                        }
                                    }
                                }
                                if let Some(f) = folder {
                                    self.request_children(&conn, f);
                                }
                                crate::design_ui::reload(self, &ctx, &mut d, &key);
                                let (path, obj) = (d.path.clone(), d.obj);
                                self.load_source(&conn, &path, obj, &key);
                                // The tree's columns and the hints.
                                self.mark_stale(&conn, &path);
                                self.refresh_relations(&conn);
                            }
                            Err(e) => d.status = Some(Err(e)),
                        }
                        if let Some(r) = self.rt.get_mut(&key) {
                            r.design = Some(d);
                        }
                    }
                }
                What::Bytes { tab, text } => self.bytes_came(&tab, text),
                What::Checked { tab, path, stamp, text } => crate::drift::checked(self, ctx, &tab, &path, stamp, text),
                What::Source { path, kind, open_as, into: None, text } => match text {
                    Ok(s) => {
                        let conn = ev.conn.clone();
                        let origin = crate::drift::origin(&conn, path, kind, &s, self.settings.format.bare_names, self.dialect_of(Some(&conn)));
                        let s = if self.settings.format.bare_names { crate::sql::complete::bare_names(&s, self.dialect_of(Some(&conn))) } else { s };
                        self.new_tab(Some(open_as), s, Some(conn));
                        // A package: specification and body apart.
                        self.tab_mut().split_package();
                        self.tab_mut().lock = Some(true);
                        self.tab_mut().origin = origin;
                    }
                    Err(e) => self.toast(e),
                },
                What::Routines(r) => {
                    // The database's own (Oracle's packages) with them.
                    l.routines = Arc::new(crate::sql::builtins::with_own(r, l.spec.kind.dialect()));
                    let r = l.routines.clone();
                    self.keep_hints(&ev.conn, None, Some(r), None);
                }
                What::Values { schema, table, column, values } => {
                    Arc::make_mut(&mut l.values).insert(crate::sql::complete::values_key(&schema, &table, &column), values);
                    ctx.request_repaint();
                }
                What::About { schema, table, about } => {
                    Arc::make_mut(&mut l.about).insert((schema.to_lowercase(), table.to_lowercase()), about);
                    ctx.request_repaint();
                }
                What::Partitions { schema, table, parts } => {
                    Arc::make_mut(&mut l.parts).insert((schema.to_lowercase(), table.to_lowercase()), parts);
                    ctx.request_repaint();
                }
                What::Keys(k) => {
                    l.keys = Arc::new(k);
                    let k = l.keys.clone();
                    self.keep_hints(&ev.conn, None, None, Some(k));
                }
                What::Relations(r) => {
                    l.rels_loading = false;
                    match r {
                        Ok(v) => {
                            l.known = Arc::new(Known::new(&v));
                            l.rels = Arc::new(v);
                            l.rels_version += 1;
                            let r = l.rels.clone();
                            self.keep_hints(&ev.conn, Some(r), None, None);
                        }
                        Err(e) => {
                            let m = format!("{}: {e}", t("Не загрузить список таблиц", "Can't load the tables"));
                            self.toast(m);
                        }
                    }
                }
            }
        }
        let _ = ctx;
    }

    /// Re-checks tabs whose text changed (a moment after typing stops).
    fn checks(&mut self) {
        let ids: Vec<(String, String, Option<String>)> = self.session.workspaces.iter().flat_map(|ws| ws.tabs.iter().map(move |t| (t.id.clone(), t.text.clone(), t.conn.clone().or_else(|| ws.conn.clone())))).collect();
        let active = self.tab().id.clone();
        for (id, text, conn) in ids {
            if id != active {
                // (Left before its check came: done when it's shown again.)
                if let Some(rt) = self.rt.get_mut(&id) {
                    rt.check_due = None;
                }
                continue;
            }
            let d = self.dialect_of(conn.as_deref());
            let live = conn.as_deref().and_then(|c| self.live.get(c));
            let known = live.filter(|_| self.settings.check_names).map(|l| l.known.clone());
            let ver = live.map_or(0, |l| l.rels_version);
            let key = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                (&text, d, ver, self.settings.check, self.settings.check_names).hash(&mut h);
                h.finish()
            };
            let rt = self.rt.entry(id).or_default();
            if rt.check_key == key {
                continue;
            }
            match rt.check_due {
                None => {
                    rt.check_due = Some(Instant::now() + Duration::from_millis(if rt.check_key == 0 { 0 } else { 250 }));
                }
                Some(due) if Instant::now() >= due => {
                    rt.check_due = None;
                    rt.check_key = key;
                    rt.issues = if self.settings.check && text.len() < 2_000_000 { check::check(&text, d, known.as_deref()) } else { Vec::new() };
                }
                Some(_) => {}
            }
        }
    }

    fn apply_theme(&mut self, ctx: &egui::Context) {
        // Fonts changed (or none yet): put in, sizes with them.
        if self.fonts_applied.as_ref() != Some(&self.settings.fonts) || self.fonts_lang != crate::i18n::current() {
            self.fonts_lang = crate::i18n::current();
            let f = self.settings.fonts.clone();
            let bad = crate::fonts::install(ctx, &f);
            if !bad.is_empty() {
                self.toast = Some((format!("{}: {}", t("Шрифт не читается, взят системный", "Can't use this font, the system's is taken"), bad.join(", ")), Instant::now()));
            }
            ctx.all_styles_mut(|s| crate::fonts::sizes(s, &f));
            self.fonts_applied = Some(f);
        }
        // A new scale waits while the settings are open (the slider would
        // run away from under the pointer): it comes when they're closed.
        let scale = match &self.applied {
            Some(a) if self.settings_open => f32::from_bits(a.1),
            _ => self.settings.ui_scale,
        };
        let want = (self.settings.theme, scale.to_bits(), self.settings.scheme.clone());
        if self.applied.as_ref() == Some(&want) {
            return;
        }
        self.applied = Some(want);
        // A scheme: its own colours, dark or light as it is.
        match crate::themes::find(&self.settings.scheme) {
            Some(s) => {
                let theme = if s.dark { egui::Theme::Dark } else { egui::Theme::Light };
                ctx.set_visuals_of(theme, crate::themes::visuals(s));
                ctx.set_theme(theme);
                let back = Some(egui::Color32::from_rgb(s.back[0], s.back[1], s.back[2]));
                if s.dark { crate::themes::set_back(back, None) } else { crate::themes::set_back(None, back) }
            }
            None => {
                ctx.set_visuals_of(egui::Theme::Dark, crate::themes::standard(true));
                ctx.set_visuals_of(egui::Theme::Light, crate::themes::standard(false));
                crate::themes::set_back(None, None);
                ctx.set_theme(match self.settings.theme {
                    ThemePref::System => egui::ThemePreference::System,
                    ThemePref::Dark => egui::ThemePreference::Dark,
                    ThemePref::Light => egui::ThemePreference::Light,
                });
            }
        }
        ctx.set_zoom_factor(scale.clamp(0.5, 3.0));
        ctx.all_styles_mut(crate::ui::standard);
        let f = self.settings.fonts.clone();
        ctx.all_styles_mut(|s| crate::fonts::sizes(s, &f));
    }

    /// The active tab's connection starts in the background (when no
    /// password needs asking), so hints and checks know its tables.
    fn auto_connect(&mut self, ctx: &egui::Context) {
        let Some(conn) = self.tab_conn(self.ws(), self.tab()) else { return };
        if self.live.contains_key(&conn) || self.auto_tried.contains(&conn) {
            return;
        }
        let Some(spec) = self.spec(&conn).cloned() else { return };
        self.auto_tried.insert(conn);
        if spec.save_password || spec.kind == Kind::Sqlite {
            self.start_live(ctx, spec, String::new());
        }
    }

    /// The window closing with changes uncommitted: asks first; once the
    /// commits are through (or 10 s gone), closes.
    fn closing(&mut self, ctx: &egui::Context) {
        if let Some(since) = self.quitting {
            let busy = self.live.values().any(|l| l.pending() || l.seats.values().any(|s| s.worker.busy_since().is_some()));
            if !busy || since.elapsed() > Duration::from_secs(10) {
                self.quitting = None;
                self.save_session();
                self.force_close = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            } else {
                ctx.request_repaint_after(Duration::from_millis(100));
            }
            return;
        }
        match self.quit_ask {
            Some(QuitAsk::Waiting(_)) if self.running() == (0, 0) => self.quit_after_runs(ctx),
            Some(QuitAsk::Stopping(t)) if self.running().0 == 0 || t.elapsed() > STOP_WAIT => self.quit_after_runs(ctx),
            Some(QuitAsk::Waiting(_) | QuitAsk::Stopping(_)) => ctx.request_repaint_after(Duration::from_millis(200)),
            _ => {}
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.force_close {
            if self.running() != (0, 0) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.quit_ask = Some(QuitAsk::Ask);
                return;
            }
            if self.drafts_all() > 0 {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.edit_ask.push(crate::edit_ui::Then::Quit);
                return;
            }
            let pending = self.all_pending();
            if !pending.is_empty() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                self.tx_ask = Some((pending, TxThen::Quit));
            }
        }
    }

    /// What's still going: (queries running or waiting their turn, exports).
    pub fn running(&self) -> (usize, usize) {
        let runs = self.rt.values().filter(|r| r.run.is_some()).count();
        let exports = self.rt.values().flat_map(|r| &r.results).filter(|v| v.exporting.is_some()).count();
        (runs, exports)
    }

    /// The connections the running queries are on (their names).
    pub fn running_on(&self) -> Vec<String> {
        let mut conns: Vec<&String> = self.rt.values().filter_map(|r| r.run.as_ref()).map(|r| &r.conn).collect();
        conns.sort();
        conns.dedup();
        conns.iter().map(|c| self.spec(c).map(|s| s.title()).unwrap_or_else(|| c.to_string())).collect()
    }

    /// Closing: every query running or queued is stopped first.
    pub fn quit_stopping(&mut self) {
        let keys: Vec<String> = self.rt.iter().filter(|(_, r)| r.run.is_some()).map(|(k, _)| k.clone()).collect();
        for k in keys {
            self.cancel_key(&k);
        }
        self.quit_ask = Some(QuitAsk::Stopping(Instant::now()));
    }

    /// Closing once everything running has ended by itself.
    pub fn quit_waiting(&mut self) {
        self.quit_ask = Some(QuitAsk::Waiting(Instant::now()));
    }

    /// Closing at once, the queries left to the servers.
    pub fn quit_now(&mut self, ctx: &egui::Context) {
        self.quit_ask = None;
        self.close_now(ctx);
    }

    /// The runs are over (or stopped): uncommitted changes asked about,
    /// else closed.
    pub fn quit_after_runs(&mut self, ctx: &egui::Context) {
        self.quit_ask = None;
        if self.drafts_all() > 0 {
            self.edit_ask.push(crate::edit_ui::Then::Quit);
            return;
        }
        let pending = self.all_pending();
        if pending.is_empty() {
            self.close_now(ctx);
        } else {
            self.tx_ask = Some((pending, TxThen::Quit));
        }
    }

    fn close_now(&mut self, ctx: &egui::Context) {
        self.save_session();
        self.force_close = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn global_keys(&mut self, ctx: &egui::Context) {
        crate::nav::keys(self, ctx);
    }
}

pub fn line_of(text: &str, at: usize) -> usize {
    text[..crate::editor::floor(text, at)].matches('\n').count() + 1
}

pub fn head(s: &str, n: usize) -> String {
    let one: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() > n { format!("{}…", one.chars().take(n).collect::<String>()) } else { one }
}

/// A running query's stopwatch: 0:03.4, 12:05.0, 1:02:03.
pub fn stopwatch(d: Duration) -> String {
    let t = d.as_millis() / 100;
    let (tenths, s) = (t % 10, t / 10);
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}.{tenths}", s / 60, s % 60) }
}

/// The stopwatch beside a spinner (digits that don't jump about).
pub fn stopwatch_label(ui: &mut egui::Ui, since: Instant, small: bool) {
    let mut t = egui::RichText::new(stopwatch(since.elapsed())).monospace();
    if small {
        t = t.small();
    }
    ui.label(t.color(ui.visuals().weak_text_color())).on_hover_text(crate::i18n::t("Сколько уже идёт", "How long it's been running"));
}

/// The last run's time, where its stopwatch was.
/// The plan of the first statement, each database's way.
pub fn explain_stmts(stmts: Vec<Stmt>, d: Dialect) -> Vec<Stmt> {
    let Some(first) = stmts.first() else { return stmts };
    let q = first.sql.trim_end_matches(';');
    let at = first.at;
    match d {
        Dialect::Oracle => vec![Stmt { sql: format!("EXPLAIN PLAN FOR {q}"), at }, Stmt { sql: "SELECT plan_table_output AS plan FROM TABLE(DBMS_XPLAN.DISPLAY())".into(), at }],
        Dialect::Sqlite => vec![Stmt { sql: format!("EXPLAIN QUERY PLAN {q}"), at }],
        Dialect::ClickHouse => vec![Stmt { sql: format!("EXPLAIN indexes = 1 {q}"), at }],
        // (Its tree, with costs; MariaDB's session asks the plain one.)
        Dialect::MySql => vec![Stmt { sql: format!("EXPLAIN FORMAT=TREE {q}"), at }],
        _ => vec![Stmt { sql: format!("EXPLAIN {q}"), at }],
    }
}

pub fn last_run_label(ui: &mut egui::Ui, took: Duration, cancelled: bool) {
    let c = if cancelled { egui::Color32::from_rgb(230, 160, 40) } else { ui.visuals().weak_text_color() };
    if let Some(img) = crate::icons::image(crate::icons::Ic::Done, 13.0, c).filter(|_| !cancelled) {
        ui.add(img);
    }
    let tip = if cancelled { crate::i18n::t("Последний запуск отменён через", "The last run was cancelled after") } else { crate::i18n::t("Последний запуск занял", "The last run took") };
    ui.label(egui::RichText::new(stopwatch(took)).monospace().small().color(c)).on_hover_text(format!("{tip} {}", fmt_took(took)));
}

pub fn fmt_took(d: Duration) -> String {
    let ms = d.as_millis();
    if ms < 1000 { format!("{ms} ms") } else if ms < 60_000 { format!("{:.2} s", d.as_secs_f32()) } else { format!("{}m {}s", ms / 60_000, (ms / 1000) % 60) }
}

impl eframe::App for App {
    /// A touchpad's scrolling sped up (the wheel's lines stay as they are;
    /// with Ctrl it's zooming, left alone too).
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw: &mut egui::RawInput) {
        scale_touchpad(raw, self.settings.touchpad_scroll);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        // At most ~120 frames a second when they come back to back (a
        // caret, a running query's clock): without vsync nothing else holds them.
        const FRAME: Duration = Duration::from_micros(8_333);
        if let Some(t) = self.last_frame {
            if let Some(rest) = FRAME.checked_sub(t.elapsed()) {
                std::thread::sleep(rest);
            }
        }
        self.last_frame = Some(Instant::now());
        let ctx = ui.ctx().clone();
        self.apply_theme(&ctx);
        self.sync_in();
        self.take_events(&ctx);
        self.tidy_seats();
        self.auto_connect(&ctx);
        self.checks();
        self.global_keys(&ctx);
        // Ticking clocks of running queries; checks waiting to happen.
        let busy = self.rt.values().any(|r| r.run.is_some()) || self.live.values().any(|l| l.state == ConnState::Connecting);
        // (A tenth of a second: the stopwatches by the spinners tick.)
        let busy = busy || self.rt.values().any(|r| r.results.iter().any(|v| v.loading.is_some()));
        if busy {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        if self.rt.values().any(|r| r.check_due.is_some()) {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
        self.closing(&ctx);
        crate::icons::set_pack(&self.settings.icons);
        // The title bar switched: the window's frame follows; without the
        // desktop's, the window's edges resize it.
        if self.decorations != Some(self.settings.system_titlebar) {
            if self.decorations.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Decorations(self.settings.system_titlebar));
            }
            self.decorations = Some(self.settings.system_titlebar);
        }
        if !self.settings.system_titlebar {
            crate::titlebar::resize_edges(&ctx);
        }
        // The backdrop's gradient, under the panels (they leave it bare).
        crate::themes::set_gradient(self.settings.backdrop.on);
        if self.settings.backdrop.on {
            let base = crate::ui::chrome(ui.visuals());
            self.settings.backdrop.paint(ui.painter(), ui.max_rect(), base);
        }
        crate::search::tree_tick(self, &ctx);
        crate::side::panel(self, ui);
        crate::ui::status(self, ui);
        crate::ai_ui::tick(self, &ctx);
        crate::ai_ui::panel(self, ui);
        let mut actions = crate::ui::center(self, ui);
        actions.append(&mut self.queued);
        for a in actions {
            match a {
                Action::RunStatement => self.run(&ctx, false, false),
                Action::RunScript => self.run(&ctx, true, false),
                Action::Explain => self.run(&ctx, false, true),
                Action::Format => self.format(),
                Action::Commit => self.commit_current(true),
                Action::Rollback => self.commit_current(false),
                Action::Cancel => self.cancel(),
                Action::Save => {
                    let (wi, ti) = (self.session.active, self.ws().active);
                    self.save_tab(wi, ti);
                }
                Action::Open { schema, name, call } => self.locate(&ctx, schema, name, call),
                Action::Help { entry, at } => self.help = Some((entry, at)),
                Action::Compare(text) => crate::diff_ui::open_with(self, text),
                Action::Part(at) => self.go_place(true, at),
                Action::CheckBytes => self.check_bytes(),
                Action::Snippet(Some(text)) => {
                    let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
                    self.snip_edit = Some(crate::snippets_ui::SnipEdit::new(text, d));
                }
                Action::Snippet(None) => {
                    self.settings_open = true;
                    self.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), crate::dialogs::SNIPPETS_PAGE));
                }
                Action::Star { cols, range, editor, qualify, at } => {
                    let d = self.dialect_of(self.tab_conn(self.ws(), self.tab()).as_deref());
                    self.star = Some(crate::dialogs::StarWin { on: vec![true; cols.len()], cols, range, editor, qualify, at, d });
                }
            }
        }
        crate::dialogs::all(self, &ctx);
        crate::drift::tick(self, &ctx);
        crate::drift::window(self, &ctx);
        crate::dash_ui::close_ask_window(self, &ctx);
        crate::kanban_ui::windows(self, &ctx);
        crate::nav::palette(self, &ctx);
        crate::nav::goto_line(self, &ctx);
        crate::results::export_window(self, &ctx);
        crate::blob::window(self, &ctx);
        crate::import_ui::show(self, &ctx);
        if let Some((m, at)) = &self.toast {
            if at.elapsed() > Duration::from_secs(5) {
                self.toast = None;
            } else {
                let m = m.clone();
                egui::Area::new(egui::Id::new("toast")).anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -40.0)).order(egui::Order::Tooltip).show(&ctx, |ui| {
                    egui::Frame::popup(ui.style()).show(ui, |ui| {
                        ui.set_max_width(560.0);
                        ui.label(m);
                    });
                });
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }
        crate::spot::paint(self, &ctx);
        crate::ui::hand_cursor(&ctx);
        // Other windows open: changes go out at once (they're merged there),
        // theirs are looked for often.
        self.sync.heartbeat();
        let every = if self.sync.others > 0 { Duration::from_millis(400) } else { Duration::from_secs(self.settings.autosave_secs.max(1)) };
        if self.dirty && self.last_save.elapsed() > every {
            self.save_session();
        }
        if self.dirty {
            ctx.request_repaint_after(every);
        }
        ctx.request_repaint_after(if self.sync.others > 0 { Duration::from_millis(300) } else { Duration::from_secs(2) });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_tree();
        self.sync.leave(&mut self.session);
    }
}

/// Touchpad scrolling (points, not lines) times `k`, but under Ctrl/Cmd.
pub fn scale_touchpad(raw: &mut egui::RawInput, k: f32) {
    let k = if k.is_finite() && k > 0.0 { k.clamp(0.5, 16.0) } else { crate::config::TOUCHPAD_SCROLL };
    for e in &mut raw.events {
        if let egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers, .. } = e {
            if !modifiers.command {
                *delta *= k;
            }
        }
    }
}

#[cfg(test)]
mod touchpad_tests {
    #[test]
    fn touchpad_scroll_sped_up_wheel_and_zoom_not() {
        let ev = |unit, command| egui::Event::MouseWheel { unit, delta: egui::vec2(0.0, -4.0), phase: egui::TouchPhase::Move, modifiers: egui::Modifiers { command, ctrl: command, ..Default::default() } };
        let mut raw = egui::RawInput { events: vec![ev(egui::MouseWheelUnit::Point, false), ev(egui::MouseWheelUnit::Line, false), ev(egui::MouseWheelUnit::Point, true)], ..Default::default() };
        super::scale_touchpad(&mut raw, 3.0);
        let d: Vec<f32> = raw.events.iter().map(|e| if let egui::Event::MouseWheel { delta, .. } = e { delta.y } else { 0.0 }).collect();
        assert_eq!(d, [-12.0, -4.0, -4.0]);
        // (A broken setting: the default.)
        let mut raw = egui::RawInput { events: vec![ev(egui::MouseWheelUnit::Point, false)], ..Default::default() };
        super::scale_touchpad(&mut raw, f32::NAN);
        assert!(matches!(raw.events[0], egui::Event::MouseWheel { delta, .. } if delta.y == -4.0 * crate::config::TOUCHPAD_SCROLL));
    }
}
