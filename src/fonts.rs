//! Fonts: the interface's, the code's (and its bold, for keywords), the
//! tables' — any family the system has (fontconfig on Linux, the font
//! folders read by fontdb on Windows and macOS), the system's sans /
//! monospace by default; egui's own fonts after them for anything they lack.

use std::sync::{Arc, OnceLock};

use egui::FontFamily;

use crate::config::Fonts;

#[cfg(target_os = "linux")]
fn fc_match(pattern: &str) -> Option<(Vec<u8>, u32)> {
    let out = std::process::Command::new("fc-match").args(["-f", "%{file}\t%{index}", pattern]).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (path, index) = text.split_once('\t')?;
    let lower = path.to_lowercase();
    if ![".ttf", ".otf", ".ttc", ".otc"].iter().any(|e| lower.ends_with(e)) {
        return None;
    }
    Some((std::fs::read(path.trim()).ok()?, index.trim().parse().unwrap_or(0)))
}

/// Windows and macOS: the fonts in the system's folders, and what the
/// generic families are there.
#[cfg(not(target_os = "linux"))]
fn db() -> &'static fontdb::Database {
    static DB: OnceLock<fontdb::Database> = OnceLock::new();
    DB.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        if cfg!(windows) {
            db.set_sans_serif_family("Segoe UI");
            db.set_monospace_family("Consolas");
        } else {
            db.set_sans_serif_family("Helvetica Neue");
            db.set_monospace_family("Menlo");
        }
        db
    })
}

/// A fontconfig-like pattern ("Fira Code:bold", "sans-serif",
/// ":charset=…") looked up among the system's fonts.
#[cfg(not(target_os = "linux"))]
fn fc_match(pattern: &str) -> Option<(Vec<u8>, u32)> {
    use fontdb::{Family, Query, Weight};
    let (name, bold) = match pattern.strip_suffix(":bold") {
        Some(n) => (n, true),
        None => (pattern, false),
    };
    let name = name.replace("\\-", "-").replace("\\:", ":");
    // (Symbols: the system's font of them.)
    let symbols = if cfg!(windows) { "Segoe UI Symbol" } else { "Apple Symbols" };
    // (Scripts: the system's font of them.)
    let script = |lang: &str| -> Option<&'static str> {
        Some(match (cfg!(windows), lang) {
            (true, "ja") => "Yu Gothic UI",
            (true, "ko") => "Malgun Gothic",
            (true, "hi") => "Nirmala UI",
            (true, _) => "Microsoft YaHei UI",
            (false, "ja") => "Hiragino Sans",
            (false, "ko") => "Apple SD Gothic Neo",
            (false, "hi") => "Kohinoor Devanagari",
            (false, _) => "PingFang SC",
        })
    };
    let family = match name.as_str() {
        n if n.starts_with("sans-serif:lang=") => Family::Name(script(n["sans-serif:lang=".len()..].split(':').next().unwrap_or(""))?),
        "sans-serif" => Family::SansSerif,
        "monospace" => Family::Monospace,
        n if n.starts_with(":charset=") => Family::Name(symbols),
        n => Family::Name(n),
    };
    let q = Query { families: &[family], weight: if bold { Weight::BOLD } else { Weight::NORMAL }, ..Query::default() };
    let id = db().query(&q)?;
    db().with_face_data(id, |data, index| (data.to_vec(), index))
}

/// The families installed: (name, monospaced), by name.
#[cfg(not(target_os = "linux"))]
pub fn families() -> &'static [(String, bool)] {
    static LIST: OnceLock<Vec<(String, bool)>> = OnceLock::new();
    LIST.get_or_init(|| {
        let mut v: Vec<(String, bool)> = Vec::new();
        for f in db().faces() {
            let Some((name, _)) = f.families.first() else { continue };
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            match v.iter_mut().find(|(n, _)| n == name) {
                Some(e) => e.1 |= f.monospaced,
                None => v.push((name.clone(), f.monospaced)),
            }
        }
        v.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        v
    })
}

/// The families installed: (name, monospaced), by name.
#[cfg(target_os = "linux")]
pub fn families() -> &'static [(String, bool)] {
    static LIST: OnceLock<Vec<(String, bool)>> = OnceLock::new();
    LIST.get_or_init(|| {
        let Ok(out) = std::process::Command::new("fc-list").args(["--format", "%{family[0]}\t%{spacing}\t%{file}\n"]).output() else { return Vec::new() };
        let mut v: Vec<(String, bool)> = Vec::new();
        for l in String::from_utf8_lossy(&out.stdout).lines() {
            let mut p = l.split('\t');
            let (name, spacing, file) = (p.next().unwrap_or("").trim(), p.next().unwrap_or(""), p.next().unwrap_or("").to_lowercase());
            // (Only what egui can load: TrueType / OpenType.)
            if name.is_empty() || name.starts_with('.') || ![".ttf", ".otf", ".ttc", ".otc"].iter().any(|e| file.ends_with(e)) {
                continue;
            }
            let mono = spacing.trim() == "100" || spacing.trim() == "110";
            match v.iter_mut().find(|(n, _)| n == name) {
                Some(e) => e.1 |= mono,
                None => v.push((name.to_string(), mono)),
            }
        }
        v.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
        v
    })
}

/// The pattern for a family ("" — the generic one), bold or not.
fn pattern(family: &str, generic: &str, bold: bool) -> String {
    let base = if family.trim().is_empty() { generic.to_string() } else { family.replace('-', "\\-").replace(':', "\\:") };
    if bold { format!("{base}:bold") } else { base }
}

/// A font's file as egui takes it. None: egui can't (it would panic on
/// it, at every start from then on).
fn load(bytes: Vec<u8>, index: u32, bold: bool) -> Option<egui::FontData> {
    use skrifa::MetadataProvider as _;
    // (fontconfig's index: the face in the file in the low half, a variable
    // font's named instance, counted from 1, in the high one.)
    let (face, instance) = (index & 0xffff, (index >> 16) as usize & 0x7fff);
    let mut coords: Vec<([u8; 4], f32)> = Vec::new();
    {
        let font = skrifa::FontRef::from_index(&bytes, face).ok()?;
        // (Pictures only, an emoji font: letters would come out empty.)
        if let Some(g) = font.charmap().map('a') {
            font.outline_glyphs().get(g)?;
        }
        let axes = font.axes();
        if let Some(inst) = instance.checked_sub(1).and_then(|i| font.named_instances().get(i)) {
            coords = axes.iter().zip(inst.user_coords()).map(|(a, v)| (a.tag().to_be_bytes(), v)).collect();
        } else if bold && let Some(a) = axes.iter().find(|a| a.tag() == skrifa::Tag::new(b"wght")) {
            coords.push((*b"wght", 700f32.clamp(a.min_value(), a.max_value())));
        }
    }
    let mut data = egui::FontData::from_owned(bytes);
    data.index = face;
    data.tweak.coords = egui::epaint::text::VariationCoords::new(coords);
    // Tried apart from the window, some text drawn: what's broken deeper
    // in the file shows here.
    let tried = data.clone();
    std::panic::catch_unwind(move || {
        let mut defs = egui::FontDefinitions::default();
        defs.font_data.insert("tried".into(), Arc::new(tried));
        defs.families.entry(FontFamily::Proportional).or_default().insert(0, "tried".into());
        let mut fonts = egui::epaint::text::Fonts::new(Default::default(), defs);
        fonts.with_pixels_per_point(1.0).layout_no_wrap("Select 0 — Выбор".into(), egui::FontId::proportional(14.0), egui::Color32::WHITE);
    })
    .ok()?;
    Some(data)
}

/// Puts the fonts in; gives back the chosen families that can't be used
/// (the system's are there instead).
pub fn install(ctx: &egui::Context, f: &Fonts) -> Vec<String> {
    let mut defs = egui::FontDefinitions::default();
    let add = |defs: &mut egui::FontDefinitions, key: &str, pat: &str| -> bool {
        let Some(data) = fc_match(pat).and_then(|(bytes, index)| load(bytes, index, pat.ends_with(":bold"))) else { return false };
        defs.font_data.insert(key.into(), Arc::new(data));
        true
    };
    let egui_prop = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let egui_mono = defs.families.get(&FontFamily::Monospace).cloned().unwrap_or_default();
    // A family: the chosen font first, then egui's (and the other fonts'
    // glyphs: symbols, Cyrillic, whatever the first lacks).
    let chain = |defs: &mut egui::FontDefinitions, key: &str, pat: String, rest: &[String]| -> Vec<String> {
        let mut v = Vec::new();
        if add(defs, key, &pat) {
            v.push(key.to_string());
        }
        for r in rest {
            if !v.contains(r) {
                v.push(r.clone());
            }
        }
        v
    };
    // Fallbacks after any chosen font: the system's sans and monospace and
    // a font with the shapes the interface draws (▦ ▸ ● ⋈ ↵ ✓…), so
    // nothing comes out as an empty square whatever font is picked.
    let mut tail: Vec<String> = Vec::new();
    // Chinese, Japanese, Korean (the one of the language in use: their
    // shapes differ) and Devanagari, for the interface and the data.
    // (By the letters they must have: a language alone may bring a font
    // without them, where the system's sans is set firmly.)
    let cjk = match crate::i18n::current() {
        "ja" => "sans-serif:lang=ja:charset=3042 30a2 6f22",
        "ko" => "sans-serif:lang=ko:charset=d55c ae00",
        _ => "sans-serif:lang=zh-cn:charset=4e2d 6587 5b57",
    };
    for (key, pat) in [("sys-sans", "sans-serif".to_string()), ("sys-mono", "monospace".to_string()), ("sys-shapes", ":charset=25a6 25b8 25cf 22c8 21b5 2713 2715 23f1".to_string()), ("sys-cjk", cjk.to_string()), ("sys-deva", "sans-serif:lang=hi:charset=0939 093f 0928".to_string())] {
        if add(&mut defs, key, &pat) {
            tail.push(key.to_string());
        }
    }
    let egui_prop: Vec<String> = egui_prop.into_iter().chain(tail.iter().cloned()).collect();
    let egui_mono: Vec<String> = egui_mono.into_iter().chain(tail.iter().cloned()).collect();
    let ui = chain(&mut defs, "ui", pattern(&f.ui, "sans-serif", false), &egui_prop);
    let ui_bold = chain(&mut defs, "ui-bold", pattern(&f.ui, "sans-serif", true), &ui);
    let mut code = chain(&mut defs, "code", pattern(&f.code, "monospace", false), &egui_mono);
    for k in &ui {
        if !code.contains(k) {
            code.push(k.clone());
        }
    }
    let code_bold = chain(&mut defs, "code-bold", pattern(&f.code, "monospace", true), &code);
    let table = if f.table.trim().is_empty() { code.clone() } else { chain(&mut defs, "table", pattern(&f.table, "monospace", false), &code) };
    let bad = [("ui", &f.ui), ("code", &f.code), ("table", &f.table)].into_iter().filter(|(k, n)| !n.trim().is_empty() && !defs.font_data.contains_key(*k)).map(|(_, n)| n.clone()).collect();
    // Shapes (● ▦ ▸ ⋈) the sans font lacks: the code font has them.
    let mut ui_all = ui.clone();
    if defs.font_data.contains_key("code") && !ui_all.contains(&"code".to_string()) {
        ui_all.push("code".into());
    }
    defs.families.insert(FontFamily::Proportional, ui_all);
    defs.families.insert(FontFamily::Monospace, code);
    defs.families.insert(FontFamily::Name("mono-bold".into()), code_bold);
    defs.families.insert(FontFamily::Name("bold".into()), ui_bold);
    defs.families.insert(FontFamily::Name("table".into()), table);
    ctx.set_fonts(defs);
    bad
}

/// The text styles' sizes from the interface's size; the tables' style.
pub fn sizes(s: &mut egui::Style, f: &Fonts) {
    use egui::{FontId, TextStyle};
    let k = f.ui_size.clamp(8.0, 32.0);
    s.text_styles.insert(TextStyle::Body, FontId::proportional(k));
    s.text_styles.insert(TextStyle::Button, FontId::proportional(k));
    // (egui's own proportions: 9 / 13 / 18.)
    s.text_styles.insert(TextStyle::Small, FontId::proportional((k * 9.0 / 13.0).round()));
    s.text_styles.insert(TextStyle::Heading, FontId::proportional((k * 18.0 / 13.0).round()));
    s.text_styles.insert(TextStyle::Monospace, FontId::monospace(k));
    s.text_styles.insert(TextStyle::Name("table".into()), FontId::new(f.table_size.clamp(7.0, 32.0), FontFamily::Name("table".into())));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every family in the settings' list, either as it is or bold: shown
    /// or refused, never a panic.
    #[test]
    fn any_installed_font_is_safe() {
        let (mut n, mut instances) = (0, 0);
        for (name, _) in families() {
            for bold in [false, true] {
                let Some((bytes, index)) = fc_match(&pattern(name, "sans-serif", bold)) else { continue };
                instances += usize::from(index > 0xffff);
                match load(bytes, index, bold) {
                    Some(d) => {
                        n += 1;
                        assert!(d.index <= 0xffff);
                        assert!(index <= 0xffff || d.tweak.coords != Default::default(), "{name}: its instance's weight");
                    }
                    None => println!("refused: {name} {index}"),
                }
            }
        }
        println!("{n} loaded, {instances} variable instances");
        assert!(load(b"not a font".to_vec(), 0, false).is_none());
        assert!(load(Vec::new(), 0, false).is_none());
    }
}
