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

/// The window's bytes and what's been done with them.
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
}

impl View {
    pub fn new(title: String, val: &str, ty: &str, dir: &std::path::Path) -> Option<Self> {
        let (data, total) = bytes(val, ty)?;
        let kind = kind(&data);
        let dims = if kind.picture() && kind != Kind::Svg { image::ImageReader::new(std::io::Cursor::new(&data)).with_guessed_format().ok().and_then(|r| r.into_dimensions().ok()) } else { None };
        let stem: String = title.chars().map(|c| if c.is_alphanumeric() || c == '_' || c == '-' { c } else { '_' }).collect();
        let path = dir.join(format!("{stem}.{}", kind.ext())).display().to_string();
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Some(View { title, data: Arc::new(data), total, kind, path, told: None, dims, id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) })
    }

    fn whole(&self) -> bool {
        self.data.len() >= self.total
    }
}

fn want_id() -> egui::Id {
    egui::Id::new("blob-want")
}

/// A cell asks for its window: (title, value, column's type).
pub fn ask(ctx: &egui::Context, title: String, val: String, ty: String) {
    ctx.data_mut(|d| d.insert_temp(want_id(), (title, val, ty)));
}

/// The window, when a cell asked for it or it's open.
pub fn window(app: &mut crate::app::App, ctx: &egui::Context) {
    if let Some((title, val, ty)) = ctx.data_mut(|d| d.remove_temp::<(String, String, String)>(want_id())) {
        let dir = app.session.project.clone().or_else(dirs::download_dir).or_else(dirs::home_dir).unwrap_or_default();
        match View::new(title, &val, &ty, &dir) {
            // In its own program: saved to a temporary folder, opened there.
            Some(v) if app.settings.blob_outside => match outside(&v) {
                Ok(p) => app.toast(format!("{} {}", t("Открыто:", "Opened:"), p.display())),
                Err(e) => app.toast(e),
            },
            Some(v) => app.blob = Some(v),
            None => app.toast(t("В ячейке нет двоичных данных", "The cell holds no bytes")),
        }
    }
    let Some(v) = app.blob.as_mut() else { return };
    let mut open = true;
    let at = ctx.content_rect().center();
    let max = ctx.content_rect().size() * 0.85;
    egui::Window::new(format!("{} — {}", t("Содержимое", "Contents"), v.title))
        .id(egui::Id::new(("blob-window", v.id)))
        .open(&mut open)
        .collapsible(false)
        .resizable(true)
        .pivot(egui::Align2::CENTER_CENTER)
        .default_pos(at)
        .default_size(egui::vec2(720.0_f32.min(max.x), 520.0_f32.min(max.y)))
        .max_size(max)
        .show(ctx, |ui| body(ui, v));
    if !open {
        if let Some(v) = app.blob.take() {
            ctx.forget_image(&uri(&v));
        }
    }
}

fn uri(v: &View) -> String {
    format!("bytes://blob/{}.{}", v.id, v.kind.ext())
}

fn body(ui: &mut egui::Ui, v: &mut View) {
    let weak = ui.visuals().weak_text_color();
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(v.kind.name()).strong());
        let mut facts = vec![size(v.total)];
        if let Some((w, h)) = v.dims {
            facts.push(format!("{w} × {h}"));
        }
        ui.label(RichText::new(facts.join(" · ")).color(weak));
        if !v.whole() {
            ui.label(RichText::new(format!("{} {}", t("получено только", "only got"), size(v.data.len()))).color(Color32::from_rgb(230, 160, 40)));
        }
    });
    // Save, open.
    ui.horizontal(|ui| {
        ui.label(t("Файл", "File"));
        let w = (ui.available_width() - 260.0).max(160.0);
        ui.add(egui::TextEdit::singleline(&mut v.path).desired_width(w));
        if ui.button(t("Сохранить", "Save")).clicked() {
            v.told = Some(save(&v.path, &v.data).map(|_| format!("{} {}", t("Сохранено:", "Saved:"), v.path)));
        }
        if ui.button(t("Открыть в программе", "Open in its program")).on_hover_text(t("Сохраняет во временную папку и открывает программой по умолчанию", "Saves it to a temporary folder and opens it with the default program")).clicked() {
            v.told = Some(outside(v).map(|p| format!("{} {}", t("Открыто:", "Opened:"), p.display())));
        }
    });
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
    if v.kind.picture() {
        // As big as it is; a bigger one shrunk to the room.
        let room = ui.available_size() - egui::vec2(8.0, 8.0);
        let mut img = egui::Image::from_bytes(uri(v), egui::load::Bytes::Shared(Arc::from(v.data.as_slice())));
        let shown = v.dims.map(|(w, h)| {
            let s = egui::vec2(w as f32, h as f32) / ui.ctx().pixels_per_point();
            s * (room.x / s.x).min(room.y / s.y).min(1.0)
        });
        img = match shown {
            Some(s) => img.fit_to_exact_size(s),
            None => img.max_size(room).maintain_aspect_ratio(true),
        };
        ui.vertical_centered(|ui| ui.add(img));
        return;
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
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                ui.add(egui::Label::new(RichText::new(s).monospace()).selectable(true));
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
