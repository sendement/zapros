//! Files put to the chat (dropped on it): pictures as they are, documents
//! as their text.

use super::Image;
use base64::Engine;
use std::io::Read;
use std::path::Path;

/// A picture bigger than this isn't taken (the services' own limits are
/// about as much).
const IMAGE_MAX: u64 = 20 << 20;
/// A document's text past this is cut (said so to the model).
pub const TEXT_MAX: usize = 60_000;
/// Rows of a sheet given.
const SHEET_ROWS: usize = 300;

#[derive(Clone, Debug, PartialEq)]
pub enum Got {
    Image(Image),
    Text { name: String, text: String, cut: bool },
}

impl Got {
    pub fn name(&self) -> &str {
        match self {
            Got::Image(i) => &i.name,
            Got::Text { name, .. } => name,
        }
    }
}

pub fn image_mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "webp" => Some("image/webp"),
        "gif" => Some("image/gif"),
        _ => None,
    }
}

/// A file read for the chat (a long text cut).
pub fn read(path: &Path) -> Result<Got, String> {
    Ok(match read_whole(path)? {
        Got::Text { name, text, .. } => {
            let (text, cut) = cut(text);
            Got::Text { name, text, cut }
        }
        g => g,
    })
}

/// A file read, its text whole (for the index).
pub fn read_whole(path: &Path) -> Result<Got, String> {
    use crate::i18n::t;
    let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.is_dir() {
        return Err(t("это папка", "it's a folder").into());
    }
    if let Some(mime) = image_mime(path) {
        if meta.len() > IMAGE_MAX {
            return Err(t("картинка больше 20 МБ", "the picture is over 20 MB").into());
        }
        let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
        return Ok(Got::Image(Image { name, mime: mime.into(), data: base64::engine::general_purpose::STANDARD.encode(bytes) }));
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let text = match ext.as_str() {
        "xlsx" | "xlsm" | "xlsb" | "xls" | "ods" => sheets(path)?,
        "docx" => xml_text(&zipped(path, "word/document.xml")?, "w:p"),
        "odt" => xml_text(&zipped(path, "content.xml")?, "text:p"),
        "pptx" => slides(path)?,
        "pdf" => pdf(path)?,
        _ => {
            let mut bytes = Vec::new();
            std::fs::File::open(path).and_then(|f| f.take(4 << 20).read_to_end(&mut bytes)).map_err(|e| e.to_string())?;
            // (Not text: NULs, or mostly not letters.)
            if bytes.iter().take(8192).any(|&b| b == 0) {
                return Err(t("не текст и не знакомый документ (читаю текст, PDF, Word, Excel, картинки)", "not text nor a known document (text, PDF, Word, Excel, pictures are read)").into());
            }
            crate::import::decode(&bytes).0
        }
    };
    Ok(Got::Text { name, text, cut: false })
}

fn cut(text: String) -> (String, bool) {
    if text.chars().count() <= TEXT_MAX {
        return (text, false);
    }
    (text.chars().take(TEXT_MAX).collect(), true)
}

fn sheets(path: &Path) -> Result<String, String> {
    use calamine::Reader;
    let mut wb = calamine::open_workbook_auto(path).map_err(|e| e.to_string())?;
    let mut out = String::new();
    for name in wb.sheet_names().to_vec() {
        let Ok(range) = wb.worksheet_range(&name) else { continue };
        out.push_str(&format!("## {name}\n"));
        let rows: Vec<String> = range.rows().filter(|r| r.iter().any(|c| crate::import::cell(c).is_some())).map(|r| r.iter().map(|c| crate::import::cell(c).unwrap_or_default()).collect::<Vec<_>>().join("\t")).collect();
        let n = rows.len();
        for r in rows.iter().take(SHEET_ROWS) {
            out.push_str(r);
            out.push('\n');
        }
        if n > SHEET_ROWS {
            out.push_str(&format!("… ({} of {n} rows)\n", SHEET_ROWS));
        }
        out.push('\n');
    }
    Ok(out)
}

fn zipped(path: &Path, inner: &str) -> Result<String, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut s = String::new();
    z.by_name(inner).map_err(|e| e.to_string())?.read_to_string(&mut s).map_err(|e| e.to_string())?;
    Ok(s)
}

fn slides(path: &Path) -> Result<String, String> {
    let f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipArchive::new(f).map_err(|e| e.to_string())?;
    let mut names: Vec<(usize, String)> = z.file_names().filter_map(|n| n.ok().map(|n| n.to_string())).filter_map(|n| n.strip_prefix("ppt/slides/slide").and_then(|r| r.strip_suffix(".xml")).and_then(|k| k.parse().ok()).map(|k| (k, n.clone()))).collect();
    names.sort();
    let mut out = String::new();
    for (k, n) in names {
        let mut s = String::new();
        if z.by_name(&n).ok().and_then(|mut e| e.read_to_string(&mut s).ok()).is_some() {
            out.push_str(&format!("## Slide {k}\n{}\n\n", xml_text(&s, "a:p")));
        }
    }
    Ok(out)
}

/// PDF's text by poppler's pdftotext, when there is one.
fn pdf(path: &Path) -> Result<String, String> {
    use crate::i18n::t;
    let out = std::process::Command::new("pdftotext").arg("-layout").args(["-enc", "UTF-8"]).arg(path).arg("-").output().map_err(|_| t("для PDF нужна программа pdftotext (пакет poppler)", "PDF needs the pdftotext program (poppler)").to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    let s = String::from_utf8_lossy(&out.stdout).to_string();
    if s.trim().is_empty() {
        return Err(t("в PDF нет текста (скан?) — пришлите страницы картинками", "the PDF has no text (a scan?): send its pages as pictures").into());
    }
    Ok(s)
}

/// An office XML's text: a line per paragraph (`para`, e.g. "w:p"), tabs
/// and breaks kept, tags gone, entities read.
pub fn xml_text(xml: &str, para: &str) -> String {
    let mut out = String::new();
    let mut rest = xml;
    let end = format!("</{para}>");
    while let Some(lt) = rest.find('<') {
        out.push_str(&unescape(&rest[..lt]));
        let Some(gt) = rest[lt..].find('>') else { break };
        let tag = &rest[lt + 1..lt + gt];
        let name = tag.trim_start_matches('/').split([' ', '/']).next().unwrap_or("");
        // (A paragraph's end, or an empty one.)
        if format!("<{tag}>") == end || tag.trim_end_matches('/').trim() == para && tag.ends_with('/') {
            out.push('\n');
        } else if matches!(name, "w:tab" | "text:tab") {
            out.push('\t');
        } else if matches!(name, "w:br" | "text:line-break" | "a:br") {
            out.push('\n');
        }
        rest = &rest[lt + gt + 1..];
    }
    out.push_str(&unescape(rest));
    // (Runs of empty lines: one.)
    let mut tidy = String::new();
    let mut blank = 0;
    for l in out.lines() {
        if l.trim().is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        tidy.push_str(l.trim_end());
        tidy.push('\n');
    }
    tidy.trim().to_string()
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::new();
    let mut rest = s;
    while let Some(a) = rest.find('&') {
        out.push_str(&rest[..a]);
        let Some(e) = rest[a..].find(';').filter(|e| *e < 12) else {
            out.push('&');
            rest = &rest[a + 1..];
            continue;
        };
        let ent = &rest[a + 1..a + e];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") => u32::from_str_radix(&ent[2..], 16).ok().and_then(char::from_u32),
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&rest[a..a + e + 1]),
        }
        rest = &rest[a + e + 1..];
    }
    out.push_str(rest);
    out
}

/// A document's text as put in the user's message.
pub fn as_message(name: &str, text: &str, cut: bool) -> String {
    format!("--- {name}{} ---\n{text}\n--- end of {name} ---", if cut { format!(" (first {TEXT_MAX} characters)") } else { String::new() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn office_xml_to_text() {
        let x = r#"<w:body><w:p><w:r><w:t>Отчёт &amp; итоги</w:t></w:r></w:p><w:p><w:r><w:t>a</w:t><w:tab/><w:t>b &#1046;</w:t></w:r></w:p><w:p/><w:p/><w:p><w:r><w:t>end</w:t></w:r></w:p></w:body>"#;
        assert_eq!(xml_text(x, "w:p"), "Отчёт & итоги\na\tb Ж\n\nend");
    }

    #[test]
    fn files_read() {
        let d = std::env::temp_dir().join(format!("zapros-attach-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        // A picture: as it is.
        let png = d.join("p.PNG");
        std::fs::write(&png, b"\x89PNG\r\n\x1a\nxx").unwrap();
        match read(&png).unwrap() {
            Got::Image(i) => assert_eq!((i.mime.as_str(), i.name.as_str()), ("image/png", "p.PNG")),
            g => panic!("{g:?}"),
        }
        // Text, in cp1251 too.
        let sql = d.join("q.sql");
        std::fs::write(&sql, b"select '\xcf\xf0\xe8\xe2\xe5\xf2';").unwrap();
        assert_eq!(read(&sql).unwrap(), Got::Text { name: "q.sql".into(), text: "select 'Привет';".into(), cut: false });
        // Not text.
        let bin = d.join("x.bin");
        std::fs::write(&bin, [0u8, 1, 2, 3]).unwrap();
        assert!(read(&bin).is_err());
        // Word and Excel, as the AI writes them.
        let blocks = crate::ai::docs::blocks("# Заголовок\n\nтекст абзаца\n\n| a | b |\n|---|---|\n| 1 | 2 |\n");
        let docx = d.join("d.docx");
        crate::ai::docs::write_docx("T", &blocks, &docx).unwrap();
        let Got::Text { text, .. } = read(&docx).unwrap() else { panic!() };
        assert!(text.contains("Заголовок") && text.contains("текст абзаца"), "{text}");
        let xlsx = d.join("s.xlsx");
        crate::ai::docs::write_xlsx(&[crate::ai::docs::Sheet { name: "Лист".into(), rows: vec![vec!["a".into(), "b".into()], vec!["1".into(), "2".into()]] }], &xlsx).unwrap();
        let Got::Text { text, .. } = read(&xlsx).unwrap() else { panic!() };
        assert!(text.contains("## Лист\na\tb\n1\t2"), "{text}");
        // PDF, when pdftotext is there.
        if std::process::Command::new("pdftotext").arg("-v").output().is_ok() {
            let pdf = d.join("d.pdf");
            crate::ai::docs::write_pdf("T", &blocks, &pdf).unwrap();
            let Got::Text { text, .. } = read(&pdf).unwrap() else { panic!() };
            assert!(text.contains("Заголовок") && text.contains("текст абзаца"), "{text}");
        }
        // Long: cut.
        let long = d.join("l.txt");
        std::fs::write(&long, "я".repeat(TEXT_MAX + 5)).unwrap();
        let Got::Text { text, cut, .. } = read(&long).unwrap() else { panic!() };
        assert!(cut && text.chars().count() == TEXT_MAX);
        std::fs::remove_dir_all(&d).ok();
    }
}
