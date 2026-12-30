//! Settings, connections and the session (workspaces, tabs, their text),
//! as JSON under ~/.config/zapros and ~/.local/share/zapros. Passwords
//! never go here (see secrets.rs).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::db::Spec;
use crate::sql::Case;
use crate::sql::fmt::Options as FmtOptions;

pub fn config_dir() -> PathBuf {
    std::env::var_os("ZAPROS_CONFIG").map(PathBuf::from).unwrap_or_else(|| dirs::config_dir().unwrap_or_else(|| PathBuf::from(".")).join("zapros"))
}

/// The touchpad's scrolling by default (times what it gives).
pub const TOUCHPAD_SCROLL: f32 = 3.0;

pub fn data_dir() -> PathBuf {
    std::env::var_os("ZAPROS_DATA").map(PathBuf::from).unwrap_or_else(|| dirs::data_dir().unwrap_or_else(|| PathBuf::from(".")).join("zapros"))
}

/// ~ at the start → home.
pub fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(p),
    }
}

pub fn load<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

/// Writes through a temporary file, so a crash never leaves half a file.
pub fn save<T: Serialize>(path: &Path, v: &T) -> std::io::Result<()> {
    write_changed(path, serde_json::to_string_pretty(v)?.as_bytes())
}

/// Writes `bytes` to `path` through a temporary file (a crash never leaves
/// half a file); not at all when the file has them already (the disk not
/// worn by the same bytes again).
pub fn write_changed(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(tmp, path)
}

pub type Rgb = [u8; 3];

/// Colours of the editor's words.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Palette {
    pub keyword: Rgb,
    pub function: Rgb,
    pub type_: Rgb,
    pub string: Rgb,
    pub number: Rgb,
    pub comment: Rgb,
    pub quoted: Rgb,
    pub param: Rgb,
    pub operator: Rgb,
    pub text: Rgb,
    /// A table's alias ("orders o", "o.id").
    pub table_alias: Rgb,
    /// A column's alias ("sum(x) AS total", "ORDER BY total").
    pub column_alias: Rgb,
    /// A schema / user before a table's name ("shop.orders").
    pub schema: Rgb,
    /// Script directives (-- @for …): the "--" that keeps them comments
    /// (faint), their words by kind.
    pub directive_mark: Rgb,
    pub directive_loop: Rgb,
    pub directive_cond: Rgb,
    pub directive_var: Rgb,
    pub directive_other: Rgb,
    /// Optimizer hints (/*+ full(t) */): their names, what they're given.
    pub hint: Rgb,
    pub hint_arg: Rgb,
    pub bold_keywords: bool,
    pub italic_comments: bool,
    /// Brackets coloured by depth.
    pub rainbow: bool,
    /// Rainbow bands under the indents, one per construct a line is in.
    pub bands: bool,
    /// A frame round the block (bracket, CASE, BEGIN…END…) at the caret and
    /// under the pointer.
    pub frames: bool,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            keyword: [198, 120, 221],
            function: [97, 175, 239],
            type_: [229, 192, 123],
            string: [152, 195, 121],
            number: [209, 154, 102],
            comment: [110, 118, 129],
            quoted: [86, 182, 194],
            param: [224, 108, 117],
            operator: [171, 178, 191],
            text: [220, 223, 228],
            table_alias: [126, 211, 170],
            column_alias: [240, 160, 200],
            schema: [181, 196, 120],
            directive_mark: [72, 78, 88],
            directive_loop: [255, 140, 100],
            directive_cond: [240, 200, 80],
            directive_var: [170, 150, 255],
            directive_other: [90, 205, 190],
            hint: [120, 200, 150],
            hint_arg: [235, 175, 130],
            bold_keywords: true,
            italic_comments: true,
            rainbow: true,
            bands: true,
            frames: true,
        }
    }

    pub fn light() -> Self {
        Self {
            keyword: [0, 51, 179],
            function: [0, 98, 122],
            type_: [128, 80, 0],
            string: [6, 125, 23],
            number: [23, 80, 235],
            comment: [140, 140, 140],
            quoted: [135, 16, 148],
            param: [190, 30, 60],
            operator: [60, 60, 60],
            text: [30, 30, 30],
            table_alias: [0, 128, 96],
            column_alias: [176, 48, 140],
            schema: [110, 110, 0],
            directive_mark: [195, 195, 195],
            directive_loop: [200, 70, 20],
            directive_cond: [150, 100, 0],
            directive_var: [100, 60, 200],
            directive_other: [0, 120, 120],
            hint: [0, 125, 90],
            hint_arg: [150, 80, 20],
            bold_keywords: true,
            italic_comments: true,
            rainbow: true,
            bands: true,
            frames: true,
        }
    }
}

impl Default for Palette {
    fn default() -> Self {
        Self::dark()
    }
}

/// A code style saved by hand: a palette for a dark or a light window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct CodeStyle {
    pub name: String,
    pub dark: bool,
    pub palette: Palette,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemePref {
    #[default]
    System,
    Dark,
    Light,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Before the languages: Russian or English (read when `language`
    /// isn't set).
    pub russian: Option<bool>,
    /// The interface's language (its code); None: the system's.
    pub language: Option<String>,
    pub theme: ThemePref,
    pub ui_scale: f32,
    pub font_size: f32,
    pub tab_width: usize,
    /// Rows a result loads in one batch (more on demand).
    pub row_limit: usize,
    /// Told of a password this many days before it runs out (0: never).
    pub password_days: u32,
    /// An empty line ends a statement (for "run statement").
    pub blank_line_splits: bool,
    /// Go on after a failed statement when running a script.
    pub continue_on_error: bool,
    /// A BLOB's contents open in their own program (else in a window here).
    pub blob_outside: bool,
    pub check: bool,
    /// Warn about tables and columns the database doesn't have.
    pub check_names: bool,
    pub hints: bool,
    /// Hints pop up while typing (else: Ctrl+Space).
    pub hints_auto: bool,
    pub hint_case: Case,
    /// Schemas put in by hints always in quotes (`"sales".orders`).
    pub hint_quote_schemas: bool,
    /// The hints' first row is the word as typed (picked at first): Enter
    /// then just goes to a new line; a hint is taken by ↓ and Enter / Tab.
    pub hints_typed_first: bool,
    /// The likeliest next words shown dimmed after the cursor (Tab takes them).
    pub ghost_hints: bool,
    /// Oracle Instant Client's folder (one downloaded in the settings);
    /// empty: the system's.
    pub oracle_client: String,
    pub auto_pairs: bool,
    /// SQL inside strings (dynamic SQL, $$ bodies) coloured as SQL.
    pub embedded_sql: bool,
    /// The "-- " before a script's directive hidden (shown on the caret's line).
    pub hide_directive_dashes: bool,
    /// An optimizer hint's "/*" and "*/" hidden (shown on the caret's line).
    pub hide_hint_marks: bool,
    /// Dimmed words in the code: a lower UNION side's column names (the
    /// first side's), a call's parameter names before its arguments.
    pub inlay_union: bool,
    pub inlay_params: bool,
    /// The parameters' names stay by the caret and under the mouse (else
    /// hidden in the call they're in).
    pub inlay_keep: bool,
    /// A card about the table or column under the pointer.
    pub hover_cards: bool,
    /// How each statement's last run went, after its last line.
    pub run_marks: bool,
    /// A lamp by the line where a quick action fits (Ctrl+. always).
    pub quick_lamp: bool,
    /// The first lines of what the top line is in, kept over the text.
    pub sticky_lines: bool,
    pub format: FmtOptions,
    /// Keys set instead of the usual ones (by command).
    pub keys: crate::keys::Keymap,
    pub dark: Palette,
    pub light: Palette,
    /// Code styles saved by hand.
    pub code_styles: Vec<CodeStyle>,
    /// Picking a colour scheme sets the editor's palette too (else it's
    /// left as it is).
    pub scheme_code: bool,
    /// Confirm UPDATE / DELETE without WHERE before running.
    pub confirm_unsafe: bool,
    pub autosave_secs: u64,
    /// Language models (Ollama, services) to talk to; the one in use.
    pub ai_providers: Vec<crate::ai::Provider>,
    pub ai_provider: String,
    /// The model may run queries, changes too (off: it only reads what the
    /// app knows and writes code).
    pub ai_run: bool,
    /// Where the model's documents go (None: Documents/zapros).
    pub ai_docs: Option<PathBuf>,
    /// The model's index (search by meaning) kept and searched.
    pub ai_rag: bool,
    /// Its embedding model: on which provider ("": the chat's), which
    /// ("": nomic-embed-text).
    pub ai_embed_provider: String,
    pub ai_embed_model: String,
    /// Parts taken out of it by hand (keys' prefixes, `rag::parts_of`).
    pub ai_rag_off: Vec<String>,
    /// The script tabs' ✕: always there, or only under the pointer.
    pub close_always: bool,
    /// A touchpad's scrolling (given in points, not wheel lines) times so
    /// much: as it comes it's a few points a move.
    pub touchpad_scroll: f32,
    /// A colour scheme's id ("" — the standard look, by `theme`).
    pub scheme: String,
    /// The backdrop (round the sheet) as a gradient.
    pub backdrop: crate::themes::Backdrop,
    /// The icon pack's id ("" — the font's symbols).
    pub icons: String,
    /// The tree's icons in their kinds' colours (else in the text's).
    pub icon_colors: bool,
    /// Fonts of the interface and of the tables (the code's: `code_font`,
    /// its size `font_size`).
    pub fonts: Fonts,
    /// The desktop's title bar on the window; else the tabs' row is it,
    /// with the window's own buttons (look, order — one of
    /// titlebar::ORDERS — and side).
    pub system_titlebar: bool,
    pub win_style: crate::titlebar::Style,
    pub win_order: u8,
    pub win_left: bool,
    /// The notebook cells' colour labels.
    pub labels: Vec<LabelDef>,
    /// One's own snippets, the program's hidden.
    pub snippets: crate::snippets::Prefs,
}

/// Font families by name as fontconfig knows them ("" — the system's
/// default sans / monospace).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fonts {
    pub ui: String,
    pub ui_size: f32,
    pub code: String,
    /// "" — the code's.
    pub table: String,
    pub table_size: f32,
    /// Extra room between the code's lines (points).
    pub code_spacing: f32,
}

impl Default for Fonts {
    fn default() -> Self {
        Self { ui: String::new(), ui_size: 13.0, code: String::new(), table: String::new(), table_size: 13.0, code_spacing: 0.0 }
    }
}

impl Settings {
    /// The language asked for: its code, None for the system's.
    pub fn lang(&self) -> Option<String> {
        self.language.clone().or_else(|| self.russian.map(|ru| if ru { "ru" } else { "en" }.to_string()))
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            russian: None,
            language: None,
            theme: ThemePref::System,
            keys: Default::default(),
            ui_scale: 1.0,
            font_size: 14.0,
            tab_width: 4,
            row_limit: 500,
            password_days: 14,
            blank_line_splits: true,
            continue_on_error: false,
            blob_outside: false,
            check: true,
            check_names: true,
            hints: true,
            hints_auto: true,
            hint_case: Case::Upper,
            hint_quote_schemas: false,
            hints_typed_first: false,
            ghost_hints: true,
            oracle_client: String::new(),
            auto_pairs: true,
            format: FmtOptions::default(),
            dark: Palette::dark(),
            light: Palette::light(),
            code_styles: Vec::new(),
            scheme_code: true,
            confirm_unsafe: true,
            autosave_secs: 3,
            ai_providers: Vec::new(),
            ai_provider: String::new(),
            ai_run: false,
            ai_docs: None,
            ai_rag: false,
            ai_embed_provider: String::new(),
            ai_embed_model: String::new(),
            ai_rag_off: Vec::new(),
            embedded_sql: true,
            hide_directive_dashes: true,
            hide_hint_marks: true,
            inlay_union: true,
            inlay_params: true,
            inlay_keep: false,
            hover_cards: true,
            run_marks: true,
            quick_lamp: true,
            sticky_lines: true,
            close_always: false,
            touchpad_scroll: TOUCHPAD_SCROLL,
            scheme: String::new(),
            backdrop: crate::themes::Backdrop::default(),
            icons: "lucide".into(),
            icon_colors: true,
            fonts: Fonts::default(),
            system_titlebar: true,
            win_style: crate::titlebar::Style::Auto,
            win_order: 0,
            win_left: false,
            labels: default_labels(),
            snippets: Default::default(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Connections {
    pub list: Vec<Spec>,
}

/// A script tab.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Tab {
    pub id: String,
    pub title: String,
    pub text: String,
    /// Saved in this file (else only in the session).
    pub path: Option<PathBuf>,
    /// The connection it runs on (None: the workspace's).
    pub conn: Option<String>,
    /// The text differs from the file's.
    pub modified: bool,
    /// A package in two parts: the one not on screen (spec or body).
    pub other: Option<String>,
    /// The body is on screen (else the specification).
    pub on_body: bool,
    /// As a notebook (cells), when on.
    pub notebook: Option<Notebook>,
    /// A database object's tab: its designer, or its code (the text).
    pub object: Option<ObjRef>,
    /// A board's tab (its id): the canvas instead of the text.
    pub board: Option<String>,
    /// The session it runs in: `None` the connection's common one, else one
    /// of `Session::db_sessions`.
    pub session: Option<String>,
    /// A comparison's tab: two queries side by side, and what differs.
    pub compare: Option<Compare>,
    /// A dashboard's tab (its id): its tiles instead of the text.
    pub dash: Option<String>,
    /// An object's code from the database: locked against typing (true),
    /// or unlocked by hand. None: a script of one's own, no lock.
    pub lock: Option<bool>,
    /// The object its code is of, and what the code was in the database
    /// (see `crate::drift`).
    pub origin: Option<Origin>,
    /// Its marks as a card on the kanban (a child of its workspace's).
    pub card: crate::kanban::Card,
    /// Its workspace's description (the main card's), kept first.
    pub about: bool,
    /// The kanban's tab: the cards instead of the text.
    pub kanban: bool,
}

/// Where a tab's code came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Origin {
    pub conn: String,
    pub path: Vec<String>,
    pub kind: crate::db::ObjKind,
    /// Marks the database's text as last taken in, word for word.
    #[serde(default)]
    pub mark: u64,
    /// That text as a tab shows it: the specification (or all there is),
    /// the body.
    #[serde(default)]
    pub base: [String; 2],
    /// Run from this tab since: the next change found there is its own.
    #[serde(default)]
    pub applied: [bool; 2],
}

/// Two queries compared: their texts, their plans, their results.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Compare {
    pub left: CompareSide,
    pub right: CompareSide,
    /// What's compared: 0 the texts, 1 the plans, 2 the results.
    pub mode: u8,
    /// The results' rows matched by these columns ("id, day"; "" — by
    /// itself).
    pub key: String,
    /// The results shown as they are, not their differences.
    pub raw: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CompareSide {
    pub text: String,
    /// Its connection (None: the tab's).
    pub conn: Option<String>,
}

/// A database session apart from its connection's common one, named; the
/// tabs and cells that pick it share it (its transaction, its temporary
/// tables).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DbSession {
    pub id: String,
    pub conn: String,
    pub name: String,
}

/// The object a tab shows.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ObjRef {
    pub conn: String,
    /// Its path in the tree.
    pub path: Vec<String>,
    pub kind: crate::db::ObjKind,
    /// The code shown (else the designer).
    #[serde(default)]
    pub code: bool,
}

/// A tab as a notebook: cells of SQL or Markdown.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Notebook {
    /// Shown as cells (off: as one text, the cells kept for their saved
    /// outputs).
    pub on: bool,
    pub cells: Vec<Cell>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CellKind {
    #[default]
    Sql,
    Markdown,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Cell {
    pub id: String,
    pub kind: CellKind,
    pub text: String,
    /// What it gave, kept by hand (the pin button) — nothing else is
    /// written to disk.
    pub saved: Option<Saved>,
    /// Shown as its first line only.
    pub collapsed: bool,
    /// Its output's height (0: the usual).
    pub out_h: f32,
    /// When it was made (local "YYYY-MM-DD HH:MM"; "" — before there was
    /// such a thing).
    #[serde(default)]
    pub created: String,
    /// Its colour labels (indexes into the settings' labels).
    pub labels: Vec<u8>,
    /// The session it runs in: `None` its tab's, "" the common one, else
    /// one of `Session::db_sessions`.
    pub session: Option<String>,
}

impl Default for Cell {
    fn default() -> Self {
        Self { id: crate::db::new_id(), kind: CellKind::Sql, text: String::new(), saved: None, collapsed: false, out_h: 0.0, created: chrono::Local::now().format("%Y-%m-%d %H:%M").to_string(), labels: Vec::new(), session: None }
    }
}

/// A cell label as set: its name ("" — the default one's) and colour.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LabelDef {
    pub name: String,
    pub color: Rgb,
}

pub fn default_labels() -> Vec<LabelDef> {
    LABELS.iter().map(|l| LabelDef { name: String::new(), color: l.0 }).collect()
}

/// A label's name as shown.
pub fn label_name(labels: &[LabelDef], k: usize) -> String {
    match labels.get(k) {
        Some(l) if !l.name.trim().is_empty() => l.name.clone(),
        _ => LABELS.get(k).map_or(format!("#{}", k + 1), |l| crate::i18n::t(l.1, l.2).to_string()),
    }
}

/// The cells' colour labels to start with: colour and name.
pub const LABELS: [(Rgb, &str, &str); 8] = [
    ([229, 57, 53], "Красная", "Red"),
    ([239, 108, 0], "Оранжевая", "Orange"),
    ([253, 216, 53], "Жёлтая", "Yellow"),
    ([76, 175, 80], "Зелёная", "Green"),
    ([0, 172, 193], "Бирюзовая", "Teal"),
    ([92, 140, 230], "Синяя", "Blue"),
    ([171, 71, 188], "Фиолетовая", "Purple"),
    ([120, 144, 156], "Серая", "Grey"),
];

/// Which schemas / databases a connection's tree shows: all but those
/// named (`only` false), or only those.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SchemaFilter {
    pub only: bool,
    pub names: Vec<String>,
}

impl SchemaFilter {
    pub fn shows(&self, name: &str) -> bool {
        let named = self.names.iter().any(|n| n == name);
        if self.only { named } else { !named }
    }

    pub fn active(&self) -> bool {
        self.only || !self.names.is_empty()
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub when: String,
    pub tables: Vec<SavedTable>,
    pub output: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedTable {
    pub sql: String,
    /// (name, type, numeric).
    pub cols: Vec<(String, String, bool)>,
    pub rows: Vec<Vec<Option<String>>>,
    pub more: bool,
}

impl Notebook {
    /// Cells sharing an id (from before it was fixed) get ids of their own.
    pub fn fix_ids(&mut self) -> bool {
        let mut seen = std::collections::HashSet::new();
        let mut fixed = false;
        for c in self.cells.iter_mut() {
            if !seen.insert(c.id.clone()) {
                c.id = crate::db::new_id();
                seen.insert(c.id.clone());
                fixed = true;
            }
        }
        fixed
    }

    pub fn pieces(&self) -> Vec<crate::sql::notebook::Piece> {
        use crate::sql::notebook::{Kind, Piece};
        self.cells.iter().map(|c| Piece { kind: if c.kind == CellKind::Markdown { Kind::Markdown } else { Kind::Sql }, text: c.text.clone() }).collect()
    }

    /// Cells from a text (by its marks; without them one cell); saved
    /// outputs of cells with the same text kept.
    pub fn from_text(text: &str, d: crate::sql::Dialect, old: &[Cell]) -> Self {
        use crate::sql::notebook::Kind;
        // Each old cell lends its id (and output, labels…) once: two cells
        // alike (two empty ones) must not end up one.
        let mut used = std::collections::HashSet::new();
        let cells = crate::sql::notebook::parse(text, d)
            .into_iter()
            .map(|p| {
                let kind = if p.kind == Kind::Markdown { CellKind::Markdown } else { CellKind::Sql };
                let was = old.iter().find(|c| c.kind == kind && c.text == p.text && !used.contains(&c.id));
                if let Some(c) = was {
                    used.insert(c.id.clone());
                }
                Cell { id: was.map_or_else(crate::db::new_id, |c| c.id.clone()), kind, saved: was.and_then(|c| c.saved.clone()), collapsed: was.is_some_and(|c| c.collapsed), out_h: was.map_or(0.0, |c| c.out_h), created: was.map_or_else(|| Cell::default().created, |c| c.created.clone()), labels: was.map(|c| c.labels.clone()).unwrap_or_default(), session: was.and_then(|c| c.session.clone()), text: p.text }
            })
            .collect();
        Self { on: true, cells }
    }
}

impl Default for Tab {
    fn default() -> Self {
        Self { id: crate::db::new_id(), title: String::new(), text: String::new(), path: None, conn: None, modified: false, other: None, on_body: false, notebook: None, object: None, board: None, session: None, compare: None, dash: None, lock: None, origin: None, card: Default::default(), about: false, kanban: false }
    }
}

/// A PL/SQL unit with the "/" that ends it in a script.
fn slashed(s: &str) -> String {
    let t = s.trim_end();
    if t.ends_with("\n/") || t == "/" { format!("{t}\n") } else { format!("{t}\n/\n") }
}

/// A part shown apart: without the "/" (sessions from before kept it).
pub fn unslashed(s: &str) -> String {
    let t = s.trim_end();
    match t.strip_suffix("\n/") {
        Some(rest) => format!("{}\n", rest.trim_end()),
        None => s.to_string(),
    }
}

impl Tab {
    /// Both parts of a package, specification first (as saved / run whole).
    pub fn full_text(&self) -> String {
        if let Some(nb) = self.notebook.as_ref().filter(|n| n.on) {
            return crate::sql::notebook::render(&nb.pieces());
        }
        match self.parts() {
            None => self.text.clone(),
            Some((spec, body)) => format!("{}\n{}", slashed(spec), slashed(body)),
        }
    }

    /// The (specification, body) texts, when split.
    pub fn parts(&self) -> Option<(&str, &str)> {
        let o = self.other.as_deref()?;
        Some(if self.on_body { (o, &self.text) } else { (&self.text, o) })
    }

    /// Splits a package's text in two (the specification shown).
    pub fn split_package(&mut self) -> bool {
        if self.other.is_some() {
            return false;
        }
        match crate::sql::outline::split_package(&self.text) {
            Some((spec, body)) => {
                self.text = spec;
                self.other = Some(body);
                self.on_body = false;
                true
            }
            None => false,
        }
    }

    pub fn join_parts(&mut self) {
        if self.other.is_some() {
            self.text = self.full_text();
            self.other = None;
            self.on_body = false;
        }
    }

    /// An untouched empty tab: another opened gives way to nothing.
    pub fn blank(&self) -> bool {
        self.text.is_empty() && self.path.is_none() && self.board.is_none() && self.dash.is_none() && self.object.is_none() && self.notebook.is_none() && self.compare.is_none() && !self.kanban && !self.about && !self.card.on
    }

    /// Whether it's shown as a notebook.
    pub fn is_notebook(&self) -> bool {
        self.notebook.as_ref().is_some_and(|n| n.on)
    }

    /// As a notebook (on) or as one text (off).
    pub fn set_notebook(&mut self, on: bool, d: crate::sql::Dialect) {
        if on == self.is_notebook() {
            return;
        }
        if on {
            self.join_parts();
            let old = self.notebook.take().map(|n| n.cells).unwrap_or_default();
            self.notebook = Some(Notebook::from_text(&self.text, d, &old));
        } else {
            self.text = self.full_text();
            if let Some(n) = self.notebook.as_mut() {
                n.on = false;
            }
        }
    }

    /// Shows the body (or the specification).
    pub fn show_part(&mut self, body: bool) -> bool {
        if body == self.on_body {
            return false;
        }
        let Some(o) = self.other.as_mut() else { return false };
        std::mem::swap(&mut self.text, o);
        self.on_body = body;
        true
    }
}

/// A workspace: a named, coloured group of tabs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub id: String,
    pub name: String,
    pub color: Rgb,
    /// The connection its tabs use unless they pick one.
    pub conn: Option<String>,
    pub tabs: Vec<Tab>,
    pub active: usize,
    /// (Of old: its marks as a card; now they're its tabs', see
    /// `kanban::upgrade`.)
    #[serde(skip_serializing)]
    pub card: crate::kanban::Card,
}

impl Default for Workspace {
    fn default() -> Self {
        Self { id: crate::db::new_id(), name: String::new(), color: [92, 140, 230], conn: None, tabs: vec![Tab::default()], active: 0, card: Default::default() }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub workspaces: Vec<Workspace>,
    pub active: usize,
    pub project: Option<PathBuf>,
    pub results_height: f32,
    pub side_width: f32,
    /// The side panel shows the project's files (else the database's objects).
    pub side_files: bool,
    /// The side panel put away (its menus beside the workspaces then).
    pub side_hidden: bool,
    /// The side panel shows the boards (before side_files).
    pub side_boards: bool,
    /// The structure panel beside the editor.
    pub outline: bool,
    pub outline_width: f32,
    /// The cells' panel beside a notebook.
    pub nb_outline: bool,
    /// Per connection: the schemas its tree shows.
    pub schema_filters: std::collections::BTreeMap<String, SchemaFilter>,
    pub db_sessions: Vec<DbSession>,
    /// The side panel shows the sessions (before side_boards).
    pub side_sessions: bool,
    /// Per connection: the day its password's notice was put off.
    pub pw_later: std::collections::BTreeMap<String, String>,
    /// The kanban's columns.
    pub columns: Vec<crate::kanban::Column>,
    /// Its grades of urgency, from the least.
    pub urgency: Vec<crate::kanban::Urgency>,
    /// The cards are tabs (else see `kanban::upgrade`).
    pub tab_cards: bool,
}

impl Default for Session {
    fn default() -> Self {
        Self { workspaces: vec![Workspace { name: "Main".into(), ..Default::default() }], active: 0, project: None, results_height: 260.0, side_width: 280.0, side_files: false, side_hidden: false, side_boards: false, outline: true, outline_width: 250.0, nb_outline: false, schema_filters: Default::default(), db_sessions: Vec::new(), side_sessions: false, pw_later: Default::default(), columns: crate::kanban::default_columns(), urgency: crate::kanban::default_urgency(), tab_cards: false }
    }
}

pub const COLORS: &[Rgb] = &[[92, 140, 230], [76, 175, 80], [239, 108, 0], [229, 57, 53], [171, 71, 188], [0, 172, 193], [253, 216, 53], [141, 110, 99], [120, 144, 156], [236, 64, 122]];
