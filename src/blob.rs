//! What's in a BLOB (bytea, RAW, BINARY…): the bytes behind the hex a
//! cell holds, what they are (a picture, a PDF, text…), a short label for
//! the cell and a window to look at them, save them or open them in their
//! program.

use std::sync::Arc;

use eframe::egui;
use egui::{Color32, RichText};

use crate::i18n::t;

/// Bytes kept of one value (the rest is told of, not fetched).
pub const MAX: usize = 16 << 20;

/// A column's type that holds bytes.
pub fn binary_type(ty: &str) -> bool {
    let t = ty.trim().to_ascii_lowercase();
    let base = t.split(['(', ' ']).next().unwrap_or("");
    matches!(base, "bytea" | "blob" | "tinyblob" | "mediumblob" | "longblob" | "binary" | "varbinary" | "raw" | "image" | "bfile") || t.starts_with("long raw")
}

/// How the bytes are written in the cell: "\x…" (PostgreSQL), "0x…"
/// (MySQL, SQLite), bare hex (Oracle's RAW and BLOB). The hex's range.
fn hex_part<'a>(val: &'a str, ty: &str) -> Option<&'a str> {
    let h = if let Some(h) = val.strip_prefix("\\x") {
        h
    } else if let Some(h) = val.strip_prefix("0x") {
        h
    } else if binary_type(ty) {
        val
    } else {
        return None;
    };
    // (Cut ones end in "… (N bytes)".)
    let h = h.split('…').next().unwrap_or(h);
    let hex = |c: u8| c.is_ascii_hexdigit();
    (h.len() % 2 == 0 && h.bytes().all(hex)).then_some(h)
}

/// The value's whole length in bytes, cut or not.
fn total_of(val: &str, hex: &str) -> usize {
    // "… (1234 bytes)"
    val.rsplit_once('(').and_then(|(_, r)| r.trim_end_matches(')').split_whitespace().next()?.parse().ok()).filter(|_| val.contains('…')).unwrap_or(hex.len() / 2)
}

/// Bytes as upper case hex.
pub fn hex(b: &[u8]) -> String {
    const D: &[u8; 16] = b"0123456789ABCDEF";
    let mut s = String::with_capacity(b.len() * 2);
    for &x in b {
        s.push(D[(x >> 4) as usize] as char);
        s.push(D[(x & 15) as usize] as char);
    }
    s
}

fn decode(hex: &str, n: usize) -> Vec<u8> {
    let b = hex.as_bytes();
    let v = |c: u8| match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => c - b'A' + 10,
    };
    b.chunks_exact(2).take(n).map(|p| v(p[0]) << 4 | v(p[1])).collect()
}

/// The cell's bytes when it holds some (in a column of bytes, or written
/// as such), and their whole length.
pub fn bytes(val: &str, ty: &str) -> Option<(Vec<u8>, usize)> {
    let hex = hex_part(val, ty)?;
    Some((decode(hex, MAX), total_of(val, hex)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Gif,
    Bmp,
    Webp,
    Ico,
    Tiff,
    Svg,
    Pdf,
    Zip,
    Gzip,
    Json,
    Xml,
    Sql,
    Text,
    Other,
}

impl Kind {
    pub fn picture(self) -> bool {
        matches!(self, Kind::Png | Kind::Jpeg | Kind::Gif | Kind::Bmp | Kind::Webp | Kind::Ico | Kind::Tiff | Kind::Svg)
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Png => "PNG",
            Kind::Jpeg => "JPEG",
            Kind::Gif => "GIF",
            Kind::Bmp => "BMP",
            Kind::Webp => "WebP",
            Kind::Ico => "ICO",
            Kind::Tiff => "TIFF",
            Kind::Svg => "SVG",
            Kind::Pdf => "PDF",
            Kind::Zip => "ZIP",
            Kind::Gzip => "GZIP",
            Kind::Json => "JSON",
            Kind::Xml => "XML",
            Kind::Sql => "SQL",
            Kind::Text => t("текст", "text"),
            Kind::Other => t("байты", "bytes"),
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Kind::Png => "png",
            Kind::Jpeg => "jpg",
            Kind::Gif => "gif",
            Kind::Bmp => "bmp",
            Kind::Webp => "webp",
            Kind::Ico => "ico",
            Kind::Tiff => "tiff",
            Kind::Svg => "svg",
            Kind::Pdf => "pdf",
            Kind::Zip => "zip",
            Kind::Gzip => "gz",
            Kind::Json => "json",
            Kind::Xml => "xml",
            Kind::Sql => "sql",
            Kind::Text => "txt",
            Kind::Other => "bin",
        }
    }
}

/// What the bytes are, by how they begin.
pub fn kind(b: &[u8]) -> Kind {
    let starts = |m: &[u8]| b.starts_with(m);
    if starts(b"\x89PNG\r\n\x1a\n") {
        return Kind::Png;
    }
    if starts(b"\xff\xd8\xff") {
        return Kind::Jpeg;
    }
    if starts(b"GIF87a") || starts(b"GIF89a") {
        return Kind::Gif;
    }
    if starts(b"BM") && b.len() > 14 {
        return Kind::Bmp;
    }
    if starts(b"RIFF") && b.get(8..12) == Some(b"WEBP") {
        return Kind::Webp;
    }
    if starts(&[0, 0, 1, 0]) && b.len() > 6 {
        return Kind::Ico;
    }
    if starts(b"II*\0") || starts(b"MM\0*") {
        return Kind::Tiff;
    }
    if starts(b"%PDF") {
        return Kind::Pdf;
    }
    if starts(b"PK\x03\x04") || starts(b"PK\x05\x06") {
        return Kind::Zip;
    }
    if starts(&[0x1f, 0x8b]) {
        return Kind::Gzip;
    }
    // Text: UTF-8 (a cut one may end mid-letter) without control bytes.
    let head = &b[..b.len().min(64 << 10)];
    let s = match std::str::from_utf8(head) {
        Ok(s) => s,
        Err(e) if e.valid_up_to() + 4 > head.len() && e.valid_up_to() > 0 => std::str::from_utf8(&head[..e.valid_up_to()]).unwrap_or(""),
        Err(_) => return Kind::Other,
    };
    if s.is_empty() || s.chars().any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t')) {
        return Kind::Other;
    }
    let lead = s.trim_start_matches('\u{feff}').trim_start();
    if lead.starts_with("<svg") || (lead.starts_with("<?xml") && s.contains("<svg")) {
        return Kind::Svg;
    }
    if lead.starts_with('<') {
        return Kind::Xml;
    }
    if (lead.starts_with('{') || lead.starts_with('[')) && serde_json::from_str::<serde_json::Value>(s).is_ok() {
        return Kind::Json;
    }
    Kind::Text
}

/// "1,2 МБ"
pub fn size(n: usize) -> String {
    let (ru, en) = (["Б", "КБ", "МБ", "ГБ"], ["B", "KB", "MB", "GB"]);
    let names = if crate::i18n::is_ru() { ru } else { en };
    let (mut v, mut u) = (n as f64, 0);
    while v >= 1024.0 && u < 3 {
        v /= 1024.0;
        u += 1;
    }
    let s = if u == 0 || v >= 100.0 { format!("{v:.0}") } else { format!("{v:.1}") };
    let s = if crate::i18n::is_ru() { s.replace('.', ",") } else { s };
    format!("{s} {}", names[u])
}

/// The cell's short label for bytes worth one (a known format, or more
/// than a few bytes): "PNG · 34 КБ". Short ones (a RAW(16) id) stay hex.
pub fn label(val: &str, ty: &str) -> Option<String> {
    let hex = hex_part(val, ty)?;
    let total = total_of(val, hex);
    let k = kind(&decode(&hex[..hex.len().min(1024)], 512));
    if total <= 64 && matches!(k, Kind::Other | Kind::Text) {
        return None;
    }
    Some(format!("{} · {}", k.name(), size(total)))
}

/// Where the value goes back: a result's row and column.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub key: String,
    pub i: usize,
    pub r: usize,
    pub c: usize,
}

/// A cell's window asked for.
#[derive(Clone, Default)]
pub struct Want {
    pub title: String,
    pub val: Option<String>,
    pub ty: String,
    pub cell: Option<Cell>,
    /// A text (CLOB…), not bytes.
    pub text: bool,
}

/// What's put back in the cell.
enum Put {
    Text(String),
    Bytes(Vec<u8>),
    Null,
}

/// The window's bytes (or text) and what's been done with them.
pub struct View {
    pub title: String,
    pub data: Arc<Vec<u8>>,
    pub total: usize,
    pub kind: Kind,
    /// Where it's saved (typed or the default), what came of it.
    pub path: String,
    pub told: Option<Result<String, String>>,
    /// A picture's size in pixels.
    pub dims: Option<(u32, u32)>,
    pub id: u64,
    pub cell: Option<Cell>,
    /// A text cell's text (typed into when it can be changed), and as it
    /// was given.
    pub text: Option<String>,
    was: String,
    /// Bytes loaded from a file, not put in the cell yet.
    pub loaded: bool,
    /// A picture's scale (None: fitted to the window).
    pub zoom: Option<f32>,
    /// A file to load in place of the bytes.
    pub load: String,
    pub dialect: crate::sql::Dialect,
}

fn next_id() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn dims_of(kind: Kind, data: &[u8]) -> Option<(u32, u32)> {
    if kind.picture() && kind != Kind::Svg { image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok()) } else { None }
}

/// A text's kind: JSON, XML, SQL or plain.
pub fn text_kind(s: &str) -> Kind {
    match kind(s.as_bytes()) {
        Kind::Text | Kind::Other => {
            let first = s.trim_start().split(|c: char| !c.is_ascii_alphabetic()).next().unwrap_or("").to_ascii_uppercase();
            if matches!(first.as_str(), "SELECT" | "WITH" | "INSERT" | "UPDATE" | "DELETE" | "MERGE" | "CREATE" | "ALTER" | "DROP" | "BEGIN" | "DECLARE" | "GRANT" | "TRUNCATE") { Kind::Sql } else { Kind::Text }
        }
        k => k,
    }
}

impl View {
    pub fn new(w: Want, dir: &std::path::Path, dialect: crate::sql::Dialect) -> Option<Self> {
        let (data, total, text) = if w.text {
            let s = w.val.clone().unwrap_or_default();
            let n = s.len();
            (s.clone().into_bytes(), n, Some(s))
        } else {
            match w.val.as_deref() {
                Some(v) => {
                    let (d, n) = bytes(v, &w.ty)?;
                    (d, n, None)
                }
                // (NULL: empty, for a file to be loaded into.)
                None if w.cell.is_some() => (Vec::new(), 0, None),
                None => return None,
            }
        };
        let kind = match &text {
            Some(s) => text_kind(s),
            None if data.is_empty() => Kind::Other,
            None => kind(&data),
        };
        let stem: String = w.title.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let path = dir.join(format!("{stem}.{}", kind.ext())).display().to_string();
        let was = text.clone().unwrap_or_default();
        Some(View { title: w.title, dims: dims_of(kind, &data), data: Arc::new(data), total, kind, path, told: None, id: next_id(), cell: w.cell, text, was, loaded: false, zoom: None, load: String::new(), dialect })
    }

    fn whole(&self) -> bool {
        self.data.len() >= self.total
    }

    /// New bytes in it (loaded from a file).
    fn take_bytes(&mut self, ctx: &egui::Context, data: Vec<u8>) {
        ctx.forget_image(&uri(self));
        self.kind = if data.is_empty() { Kind::Other } else { kind(&data) };
        self.dims = dims_of(self.kind, &data);
        self.total = data.len();
        self.data = Arc::new(data);
        self.id = next_id();
        self.zoom = None;
        if let Some(stem) = std::path::Path::new(&self.path).file_stem().map(|s| s.to_string_lossy().into_owned()) {
            let dir = std::path::Path::new(&self.path).parent().map(|d| d.to_path_buf()).unwrap_or_default();
            self.path = dir.join(format!("{stem}.{}", self.kind.ext())).display().to_string();
        }
    }
}

fn want_id() -> egui::Id {
    egui::Id::new("blob-want")
}

/// A cell asks for its window.
pub fn ask(ctx: &egui::Context, w: Want) {
    ctx.data_mut(|d| d.insert_temp(want_id(), w));
}

/// Columns whose texts open in the window (a double click): long texts,
/// documents.
pub fn wide_text(ty: &str, val: Option<&str>) -> bool {
    let t = ty.trim().to_ascii_lowercase();
    let base = t.split(['(', ' ']).next().unwrap_or("");
    matches!(base, "clob" | "nclob" | "longtext" | "mediumtext" | "json" | "jsonb" | "xml" | "xmltype") || t.starts_with("long") && !t.starts_with("long raw") || val.is_some_and(|v| v.contains('\n') || v.chars().count() > 300)
}

/// Whether the cell can be changed now (the table open for changes).
fn can_put(app: &crate::app::App, cell: &Cell) -> bool {
    app.rt.get(&cell.key).and_then(|r| r.results.get(cell.i)).and_then(|v| v.edit.as_ref()).is_some_and(|e| e.open() && e.can(cell.c, false) && !e.drafts.gone.contains(&cell.r))
}

/// Bytes as a cell of that server shows them.
pub fn cell_hex(kind: crate::db::Kind, b: &[u8]) -> String {
    match kind {
        crate::db::Kind::Postgres => format!("\\x{}", hex(b).to_lowercase()),
        crate::db::Kind::Oracle => hex(b),
        _ => format!("0x{}", hex(b)),
    }
}

/// Puts the value in the cell's changes.
fn put(app: &mut crate::app::App, cell: &Cell, what: Put) -> Result<(), String> {
    use crate::edit::Place;
    let v = app.rt.get_mut(&cell.key).and_then(|r| r.results.get_mut(cell.i)).ok_or_else(|| t("Результата уже нет", "The result is gone").to_string())?;
    let kind = v.edit.as_ref().and_then(|e| e.fit.as_ref()).map(|f| f.kind).ok_or_else(|| t("Таблица закрыта от изменений", "The table's locked against changes").to_string())?;
    let at = Place::Old(cell.r, cell.c);
    match what {
        Put::Text(s) => crate::edit_ui::set_text(v, at, &s),
        Put::Null => crate::edit_ui::set(v, at, None),
        Put::Bytes(b) => crate::edit_ui::set(v, at, Some(cell_hex(kind, &b))),
    }
    Ok(())
}

/// The window, when a cell asked for it or it's open.
pub fn window(app: &mut crate::app::App, ctx: &egui::Context) {
    if let Some(w) = ctx.data_mut(|d| d.remove_temp::<Want>(want_id())) {
        let dir = app.session.project.clone().or_else(dirs::download_dir).or_else(dirs::home_dir).unwrap_or_default();
        let dialect = w.cell.as_ref().and_then(|c| app.rt.get(&c.key)?.results.get(c.i)?.edit.as_ref()?.fit.as_ref().map(|f| f.kind.dialect())).unwrap_or_else(|| app.dialect_of(app.tab_conn(app.ws(), app.tab()).as_deref()));
        let editable = w.cell.as_ref().is_some_and(|c| can_put(app, c));
        match View::new(w, &dir, dialect) {
            // In its own program: saved to a temporary folder, opened there
            // (bytes only, nothing to change).
            Some(v) if app.settings.blob_outside && v.text.is_none() && !editable && !v.data.is_empty() => match outside(&v) {
                Ok(p) => app.toast(format!("{} {}", t("Открыто:", "Opened:"), p.display())),
                Err(e) => app.toast(e),
            },
            Some(v) => app.blob = Some(v),
            None => app.toast(t("В ячейке нет двоичных данных", "The cell holds no bytes")),
        }
    }
    let Some(mut v) = app.blob.take() else { return };
    let editable = v.cell.as_ref().is_some_and(|c| can_put(app, c));
    let mut open = true;
    let at = ctx.content_rect().center();
    let max = ctx.content_rect().size() * 0.85;
    let mut out: Option<Put> = None;
    let look = Look { settings: &app.settings, dark: ctx.global_style().visuals.dark_mode };
    egui::Window::new(format!("{} — {}", t("Содержимое", "Contents"), v.title))
        .id(egui::Id::new(("blob-window", v.title.clone())))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(at)
        .default_size(egui::vec2(760.0_f32.min(max.x), 540.0_f32.min(max.y)))
        .max_size(max)
        .show(ctx, |ui| out = body(ui, &mut v, editable, &look));
    if let (Some(what), Some(cell)) = (out, v.cell.clone()) {
        let text = matches!(what, Put::Text(_));
        v.told = Some(put(app, &cell, what).map(|_| t("Записано в ячейку — осталось зафиксировать изменения таблицы", "Put in the cell: the table's changes are left to commit").to_string()));
        if text {
            v.was = v.text.clone().unwrap_or_default();
        }
        v.loaded = false;
    }
    if open {
        app.blob = Some(v);
    } else {
        ctx.forget_image(&uri(&v));
    }
}

struct Look<'a> {
    settings: &'a crate::config::Settings,
    dark: bool,
}

fn uri(v: &View) -> String {
    format!("bytes://blob/{}.{}", v.id, v.kind.ext())
}

fn body(ui: &mut egui::Ui, v: &mut View, editable: bool, look: &Look) -> Option<Put> {
    let weak = ui.visuals().weak_text_color();
    let mut out = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(if v.data.is_empty() && v.text.is_none() { "NULL" } else { v.kind.name() }).strong());
        let mut facts = vec![size(v.total)];
        if let Some((w, h)) = v.dims {
            facts.push(format!("{w} × {h}"));
        }
        ui.label(RichText::new(facts.join(" · ")).color(weak));
        if !v.whole() {
            ui.label(RichText::new(format!("{} {}", t("получено только", "only got"), size(v.data.len()))).color(Color32::from_rgb(230, 160, 40)));
        }
        if editable {
            ui.label(RichText::new(t("· можно менять", "· can be changed")).color(Color32::from_rgb(90, 180, 110)));
        }
    });
    // Save, open.
    ui.horizontal(|ui| {
        ui.label(t("Файл", "File"));
        let w = (ui.available_width() - 260.0).max(160.0);
        ui.add(egui::TextEdit::singleline(&mut v.path).desired_width(w));
        let data: Arc<Vec<u8>> = match &v.text {
            Some(s) => Arc::new(s.clone().into_bytes()),
            None => v.data.clone(),
        };
        if ui.button(t("Сохранить", "Save")).clicked() {
            v.told = Some(save(&v.path, &data).map(|_| format!("{} {}", t("Сохранено:", "Saved:"), v.path)));
        }
        if ui.button(t("Открыть в программе", "Open in its program")).on_hover_text(t("Сохраняет во временную папку и открывает программой по умолчанию", "Saves it to a temporary folder and opens it with the default program")).clicked() {
            let file = std::env::temp_dir().join("zapros-blobs").join(std::path::Path::new(&v.path).file_name().unwrap_or_default());
            v.told = Some(save(&file.display().to_string(), &data).map(|_| {
                if !cfg!(test) {
                    crate::ai_ui::open_path(&file);
                }
                format!("{} {}", t("Открыто:", "Opened:"), file.display())
            }));
        }
    });
    // Bytes from a file (typed, or dropped on the window).
    if editable && v.text.is_none() {
        ui.horizontal(|ui| {
            ui.label(t("Загрузить", "Load"));
            let w = (ui.available_width() - 330.0).max(160.0);
            ui.add(egui::TextEdit::singleline(&mut v.load).hint_text(t("путь к файлу или перетащите его сюда", "a file's path, or drop it here")).desired_width(w));
            let dropped = ui.ctx().input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).find(|p| !p.as_os_str().is_empty()));
            if let Some(p) = &dropped {
                v.load = p.display().to_string();
            }
            if ui.button(t("Загрузить", "Load")).clicked() || dropped.is_some() {
                let p = crate::config::expand(v.load.trim());
                match std::fs::metadata(&p) {
                    Ok(m) if m.len() as usize > MAX => v.told = Some(Err(format!("{} {}", t("Файл больше предела", "The file is over the limit of"), size(MAX)))),
                    _ => match std::fs::read(&p) {
                        Ok(b) => {
                            v.take_bytes(ui.ctx(), b);
                            v.loaded = true;
                            v.told = None;
                        }
                        Err(e) => v.told = Some(Err(format!("{}: {e}", p.display()))),
                    },
                }
            }
            if ui.add_enabled(v.loaded, egui::Button::new(RichText::new(t("Записать в ячейку", "Put in the cell")).strong())).clicked() {
                out = Some(Put::Bytes(v.data.to_vec()));
            }
            if ui.button("NULL").on_hover_text(t("Сделать NULL", "Make it NULL")).clicked() {
                out = Some(Put::Null);
                v.take_bytes(ui.ctx(), Vec::new());
            }
        });
    }
    match &v.told {
        Some(Ok(s)) => {
            ui.label(RichText::new(s).small().color(weak));
        }
        Some(Err(e)) => {
            ui.label(RichText::new(e).small().color(Color32::from_rgb(230, 90, 90)));
        }
        None => {}
    }
    ui.separator();
    if v.text.is_some() {
        if let Some(p) = text_body(ui, v, editable, look) {
            out = Some(p);
        }
        return out;
    }
    if v.kind.picture() {
        picture(ui, v);
        return out;
    }
    if v.data.is_empty() {
        return out;
    }
    let text = match v.kind {
        Kind::Json => std::str::from_utf8(&v.data).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(s).ok()).and_then(|j| serde_json::to_string_pretty(&j).ok()),
        Kind::Text | Kind::Xml => Some(String::from_utf8_lossy(&v.data).into_owned()),
        _ => None,
    };
    match text {
        Some(mut s) => {
            if ui.button(t("Копировать текст", "Copy the text")).clicked() {
                ui.ctx().copy_text(s.clone());
            }
            const SHOWN: usize = 512 << 10;
            if s.len() > SHOWN {
                let cut = (0..=SHOWN).rev().find(|&i| s.is_char_boundary(i)).unwrap_or(0);
                s.truncate(cut);
                s.push_str("\n…");
            }
            let job = job(&s, v.kind, v.dialect, look);
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                ui.add(egui::Label::new(job).wrap_mode(egui::TextWrapMode::Extend).selectable(true));
            });
        }
        None => {
            if v.kind != Kind::Other {
                ui.label(RichText::new(t("Посмотреть внутри нельзя — сохраните файл или откройте в программе. Начало:", "Can't be shown here: save it or open it in its program. Its start:")).small().color(weak));
            }
            let rows = dump(&v.data, 4096);
            let n = rows.len();
            egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ui.text_style_height(&egui::TextStyle::Monospace), n, |ui, range| {
                for r in &rows[range] {
                    ui.label(RichText::new(r).monospace());
                }
            });
        }
    }
    out
}

/// A picture: fitted to the window or at a scale of its own (the buttons,
/// Ctrl + the wheel over it).
fn picture(ui: &mut egui::Ui, v: &mut View) {
    let ppp = ui.ctx().pixels_per_point();
    let natural = v.dims.map(|(w, h)| egui::vec2(w as f32, h as f32) / ppp);
    let room = ui.available_size() - egui::vec2(8.0, 40.0);
    let fit = natural.map_or(1.0, |s| (room.x / s.x).min(room.y / s.y).min(1.0));
    let scale = v.zoom.unwrap_or(fit);
    ui.horizontal(|ui| {
        if ui.selectable_label(v.zoom.is_none(), t("Вписать", "Fit")).on_hover_text(t("Целиком в окне (мелкие — как есть)", "Whole in the window (small ones as they are)")).clicked() {
            v.zoom = None;
        }
        if ui.selectable_label(v.zoom == Some(1.0), "1:1").on_hover_text(t("Пиксель в пиксель", "Pixel for pixel")).clicked() {
            v.zoom = Some(1.0);
        }
        if ui.button("−").on_hover_text(t("Мельче   Ctrl+колесо", "Smaller   Ctrl+wheel")).clicked() {
            v.zoom = Some(step(scale, false));
        }
        if ui.button("+").on_hover_text(t("Крупнее   Ctrl+колесо", "Bigger   Ctrl+wheel")).clicked() {
            v.zoom = Some(step(scale, true));
        }
        ui.label(RichText::new(format!("{:.0}%", scale * 100.0)).monospace());
    });
    let img = egui::Image::from_bytes(uri(v), egui::load::Bytes::Shared(Arc::from(v.data.as_slice())));
    let img = match natural {
        Some(s) => img.fit_to_exact_size(s * scale),
        None => img.max_size(room * scale.max(0.05) / fit.max(0.05)).maintain_aspect_ratio(true),
    };
    let r = egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        ui.vertical_centered(|ui| ui.add(img));
    });
    // Ctrl + the wheel over it: the scale.
    let over = ui.rect_contains_pointer(r.inner_rect);
    let z = ui.input(|i| i.zoom_delta());
    if over && z != 1.0 {
        v.zoom = Some((scale * z).clamp(0.05, 32.0));
    }
}

/// The next scale step up or down: 5 … 3200 %.
fn step(now: f32, up: bool) -> f32 {
    const STEPS: [f32; 16] = [0.05, 0.1, 0.25, 0.33, 0.5, 0.67, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0, 8.0, 16.0, 32.0];
    if up { STEPS.iter().copied().find(|&s| s > now * 1.01).unwrap_or(32.0) } else { STEPS.iter().rev().copied().find(|&s| s < now * 0.99).unwrap_or(0.05) }
}

/// A text cell: coloured by what it is (JSON, XML, SQL), typed into when
/// the table's open for changes.
fn text_body(ui: &mut egui::Ui, v: &mut View, editable: bool, look: &Look) -> Option<Put> {
    let mut out = None;
    let kind = v.kind;
    let dialect = v.dialect;
    ui.horizontal(|ui| {
        let s = v.text.clone().unwrap_or_default();
        if ui.button(t("Копировать текст", "Copy the text")).clicked() {
            ui.ctx().copy_text(s.clone());
        }
        if kind == Kind::Json && ui.button(t("Форматировать JSON", "Lay out the JSON")).clicked() {
            if let Some(p) = serde_json::from_str::<serde_json::Value>(&s).ok().and_then(|j| serde_json::to_string_pretty(&j).ok()) {
                v.text = Some(p);
            }
        }
        if editable {
            let changed = v.text.as_deref() != Some(v.was.as_str());
            if ui.add_enabled(changed, egui::Button::new(RichText::new(t("Записать в ячейку", "Put in the cell")).strong())).on_hover_text("Ctrl+Enter").clicked() || changed && ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter)) {
                out = Some(Put::Text(v.text.clone().unwrap_or_default()));
            }
            if ui.add_enabled(changed, egui::Button::new(t("Вернуть", "Undo changes"))).clicked() {
                v.text = Some(v.was.clone());
            }
            if ui.button("NULL").on_hover_text(t("Сделать NULL", "Make it NULL")).clicked() {
                out = Some(Put::Null);
            }
        }
    });
    let text = v.text.get_or_insert_with(String::new);
    // (Kind by what's typed: a text may become JSON.)
    let kind = if text.len() < 64 << 10 { text_kind(text) } else { kind };
    v.kind = kind;
    egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
        if editable {
            let mut layouter = |ui: &egui::Ui, s: &dyn egui::TextBuffer, _w: f32| ui.fonts_mut(|f| f.layout_job(job(s.as_str(), kind, dialect, look)));
            ui.add(egui::TextEdit::multiline(text).id_salt(("blob-text", v.title.as_str())).code_editor().desired_rows(16).desired_width(f32::INFINITY).layouter(&mut layouter));
        } else {
            ui.add(egui::Label::new(job(text, kind, dialect, look)).wrap_mode(egui::TextWrapMode::Extend).selectable(true));
        }
    });
    out
}

/// The text with colours of its kind (the editor's colours); too big a
/// one plain.
fn job(s: &str, kind: Kind, dialect: crate::sql::Dialect, look: &Look) -> egui::text::LayoutJob {
    let size = look.settings.font_size * 0.92;
    let pal = if look.dark { &look.settings.dark } else { &look.settings.light };
    let c = |rgb: crate::config::Rgb| Color32::from_rgb(rgb[0], rgb[1], rgb[2]);
    let font = egui::FontId::monospace(size);
    let mut j = egui::text::LayoutJob::default();
    let put = |j: &mut egui::text::LayoutJob, text: &str, col: Color32| j.append(text, 0.0, egui::TextFormat::simple(font.clone(), col));
    if s.len() > 256 << 10 {
        put(&mut j, s, c(pal.text));
        return j;
    }
    match kind {
        Kind::Sql => {
            let cx = crate::editor::Ctx { dialect, settings: look.settings, dark: look.dark, issues: &[], server_err: None, rels: &[], lent: &[], routines: &[], db: crate::sql::complete::NO_DB, rows: 1, other: None, read_only: false, outer_wheel: false, under: None };
            return crate::editor::layout(s, &cx, None, size, false);
        }
        Kind::Json => {
            for (piece, what) in json_pieces(s) {
                let col = match what {
                    Piece::Key => c(pal.type_),
                    Piece::Str => c(pal.string),
                    Piece::Num => c(pal.number),
                    Piece::Word => c(pal.keyword),
                    Piece::Punct => c(pal.operator),
                    Piece::Plain | Piece::Comment => c(pal.text),
                };
                put(&mut j, piece, col);
            }
        }
        Kind::Xml | Kind::Svg => {
            for (piece, what) in xml_pieces(s) {
                let col = match what {
                    Piece::Key => c(pal.keyword),
                    Piece::Word => c(pal.type_),
                    Piece::Str => c(pal.string),
                    Piece::Comment => c(pal.comment),
                    Piece::Punct => c(pal.operator),
                    Piece::Num | Piece::Plain => c(pal.text),
                };
                put(&mut j, piece, col);
            }
        }
        _ => put(&mut j, s, c(pal.text)),
    }
    j
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Piece {
    Key,
    Str,
    Num,
    Word,
    Punct,
    Comment,
    Plain,
}

/// JSON cut into its pieces (a key is a string before ":").
fn json_pieces(s: &str) -> Vec<(&str, Piece)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let st = i;
        let what = match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    i += if b[i] == b'\\' { 2 } else { 1 };
                }
                i = (i + 1).min(b.len());
                let rest = s[i..].trim_start();
                if rest.starts_with(':') { Piece::Key } else { Piece::Str }
            }
            b'-' | b'0'..=b'9' => {
                while i < b.len() && matches!(b[i], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9') {
                    i += 1;
                }
                Piece::Num
            }
            b'a'..=b'z' => {
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                Piece::Word
            }
            b'{' | b'}' | b'[' | b']' | b':' | b',' => {
                i += 1;
                Piece::Punct
            }
            _ => {
                i += 1;
                while i < b.len() && !matches!(b[i], b'"' | b'-' | b'0'..=b'9' | b'a'..=b'z' | b'{' | b'}' | b'[' | b']' | b':' | b',') {
                    i += 1;
                }
                Piece::Plain
            }
        };
        // (On a letter's boundary: a string may end inside a cut text.)
        while i < s.len() && !s.is_char_boundary(i) {
            i += 1;
        }
        out.push((&s[st..i.min(s.len())], what));
    }
    out
}

/// XML cut into its pieces: tags' names, attributes, their values,
/// comments, the text between.
fn xml_pieces(s: &str) -> Vec<(&str, Piece)> {
    let mut out = Vec::new();
    let mut rest = s;
    while !rest.is_empty() {
        if rest.starts_with("<!--") {
            let e = rest.find("-->").map_or(rest.len(), |k| k + 3);
            out.push((&rest[..e], Piece::Comment));
            rest = &rest[e..];
        } else if rest.starts_with('<') {
            let e = rest.find('>').map_or(rest.len(), |k| k + 1);
            let tag = &rest[..e];
            // "<", the name, then attributes and values.
            let name_end = tag[1..].find(|c: char| c.is_whitespace() || c == '>' || c == '/' && tag.len() > 2 && !tag.starts_with("</")).map_or(tag.len(), |k| k + 1);
            let lead = if tag.starts_with("</") || tag.starts_with("<?") || tag.starts_with("<!") { 2 } else { 1 };
            let name_end = name_end.max(lead);
            out.push((&tag[..lead], Piece::Punct));
            out.push((&tag[lead..name_end], Piece::Key));
            let mut t = &tag[name_end..];
            while !t.is_empty() {
                let q = t.find(['"', '\'']);
                match q {
                    Some(k) => {
                        out.push((&t[..k], Piece::Word));
                        let quote = &t[k..k + 1];
                        let e = t[k + 1..].find(quote).map_or(t.len(), |x| k + 2 + x);
                        out.push((&t[k..e], Piece::Str));
                        t = &t[e..];
                    }
                    None => {
                        out.push((t, Piece::Word));
                        t = "";
                    }
                }
            }
            rest = &rest[e..];
        } else {
            let e = rest.find('<').unwrap_or(rest.len());
            out.push((&rest[..e], Piece::Plain));
            rest = &rest[e..];
        }
    }
    out
}

/// Lines of a hex dump: offset, 16 bytes, their letters (`max` lines).
pub fn dump(b: &[u8], max: usize) -> Vec<String> {
    let mut out: Vec<String> = b
        .chunks(16)
        .take(max)
        .enumerate()
        .map(|(i, c)| {
            let hex: Vec<String> = (0..16).map(|k| c.get(k).map_or("  ".into(), |x| format!("{x:02x}"))).collect();
            let text: String = c.iter().map(|&x| if (0x20..0x7f).contains(&x) { x as char } else { '·' }).collect();
            format!("{:08x}  {}  {}  {text}", i * 16, hex[..8].join(" "), hex[8..].join(" "))
        })
        .collect();
    if b.len() > max * 16 {
        out.push(format!("… {} {}", size(b.len() - max * 16), t("ещё", "more")));
    }
    out
}

/// Saved to a temporary folder and opened in its program.
fn outside(v: &View) -> Result<std::path::PathBuf, String> {
    let p = std::env::temp_dir().join("zapros-blobs").join(std::path::Path::new(&v.path).file_name().unwrap_or_default());
    save(&p.display().to_string(), &v.data)?;
    if !cfg!(test) {
        crate::ai_ui::open_path(&p);
    }
    Ok(p)
}

fn save(path: &str, data: &[u8]) -> Result<(), String> {
    let p = crate::config::expand(path);
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&p, data).map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_ways_and_kinds() {
        let png = "89504e470d0a1a0a0000000d49484452";
        assert_eq!(bytes(&format!("\\x{png}"), "bytea").unwrap().0[..4], *b"\x89PNG");
        assert_eq!(bytes(&format!("0x{}", png.to_uppercase()), "longblob").unwrap().1, 16);
        assert_eq!(bytes(png, "BLOB").unwrap().0.len(), 16);
        assert!(bytes(png, "VARCHAR2(100)").is_none(), "hex-looking text stays text");
        assert_eq!(bytes("0xDEAD… (5000 bytes)", "blob").unwrap(), (vec![0xde, 0xad], 5000));
        assert_eq!(kind(&bytes(png, "raw").unwrap().0), Kind::Png);
        assert_eq!(kind(b"{\"a\": 1}"), Kind::Json);
        assert_eq!(kind(b"<svg xmlns='x'/>"), Kind::Svg);
        assert_eq!(kind("привет".as_bytes()), Kind::Text);
        assert_eq!(kind(&[0, 1, 2, 3, 255]), Kind::Other);
        assert_eq!(label(&format!("\\x{png}"), "bytea").as_deref(), Some("PNG · 16 Б"));
        // A short id stays as it is.
        assert_eq!(label("A1B2C3D4E5F60718293A4B5C6D7E8F90", "RAW(16)"), None);
        assert!(binary_type("LONG RAW") && binary_type("varbinary(16)") && !binary_type("text"));
        assert_eq!(dump(b"AB\x00", 10), vec!["00000000  41 42 00                                          AB·".to_string()]);
    }
}
