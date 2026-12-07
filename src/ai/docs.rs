//! Documents the model writes: Markdown made into Word (DOCX), PDF, or
//! sheets into Excel (XLSX). No other program needed: DOCX is zipped XML,
//! the PDF is written here with a font of the app's own embedded.

use std::io::Write;
use std::path::Path;

/// A document's parts, from Markdown.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Heading(u8, String),
    Para(String),
    /// A list's items (numbered or not).
    List(bool, Vec<String>),
    Code(String),
    /// Rows, the first the header.
    Table(Vec<Vec<String>>),
    Rule,
}

/// Markdown's blocks (the usual: headings, paragraphs, lists, code, tables).
pub fn blocks(md: &str) -> Vec<Block> {
    let mut out = Vec::new();
    let lines: Vec<&str> = md.lines().collect();
    let mut i = 0;
    let mut para: Vec<String> = Vec::new();
    let flush = |para: &mut Vec<String>, out: &mut Vec<Block>| {
        if !para.is_empty() {
            out.push(Block::Para(para.join(" ")));
            para.clear();
        }
    };
    while i < lines.len() {
        let l = lines[i];
        let t = l.trim();
        if t.starts_with("```") {
            flush(&mut para, &mut out);
            let mut code = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with("```") {
                code.push(lines[i]);
                i += 1;
            }
            out.push(Block::Code(code.join("\n")));
            i += 1;
            continue;
        }
        if t.is_empty() {
            flush(&mut para, &mut out);
            i += 1;
            continue;
        }
        if let Some(h) = heading(t) {
            flush(&mut para, &mut out);
            out.push(h);
            i += 1;
            continue;
        }
        if t == "---" || t == "***" || t == "___" {
            flush(&mut para, &mut out);
            out.push(Block::Rule);
            i += 1;
            continue;
        }
        if t.starts_with('|') {
            flush(&mut para, &mut out);
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].trim().starts_with('|') {
                let r = lines[i].trim().trim_matches('|');
                let cells: Vec<String> = r.split('|').map(|c| c.trim().to_string()).collect();
                // (The --- line under the header: not a row.)
                if !cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' '))) {
                    rows.push(cells);
                }
                i += 1;
            }
            out.push(Block::Table(rows));
            continue;
        }
        if let Some((numbered, _)) = item(t) {
            flush(&mut para, &mut out);
            let mut items = Vec::new();
            while i < lines.len() {
                match item(lines[i].trim()) {
                    Some((n, text)) if n == numbered => items.push(text.to_string()),
                    _ => break,
                }
                i += 1;
            }
            out.push(Block::List(numbered, items));
            continue;
        }
        para.push(t.to_string());
        i += 1;
    }
    flush(&mut para, &mut out);
    out
}

fn heading(t: &str) -> Option<Block> {
    let n = t.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&n) && t[n..].starts_with(' ') {
        return Some(Block::Heading(n as u8, t[n..].trim().to_string()));
    }
    None
}

/// A list's line: numbered or not, its text.
fn item(t: &str) -> Option<(bool, &str)> {
    for m in ["- ", "* ", "+ "] {
        if let Some(r) = t.strip_prefix(m) {
            return Some((false, r));
        }
    }
    let d = t.chars().take_while(char::is_ascii_digit).count();
    if d > 0 && (t[d..].starts_with(". ") || t[d..].starts_with(") ")) {
        return Some((true, t[d + 2..].trim_start()));
    }
    None
}

/// Text's spans: plain, **bold**, *italic*, `code`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Look {
    Plain,
    Bold,
    Italic,
    Code,
}

pub fn spans(s: &str) -> Vec<(Look, String)> {
    let mut out: Vec<(Look, String)> = Vec::new();
    let mut cur = String::new();
    let mut i = 0;
    let push = |out: &mut Vec<(Look, String)>, look: Look, t: &str| {
        if !t.is_empty() {
            out.push((look, t.to_string()));
        }
    };
    while i < s.len() {
        let rest = &s[i..];
        let mark = if rest.starts_with("**") {
            Some(("**", Look::Bold))
        } else if rest.starts_with('`') {
            Some(("`", Look::Code))
        } else if rest.starts_with('*') && !rest.starts_with("* ") {
            Some(("*", Look::Italic))
        } else {
            None
        };
        if let Some((m, look)) = mark {
            if let Some(end) = rest[m.len()..].find(m) {
                if end > 0 {
                    push(&mut out, Look::Plain, &cur);
                    cur.clear();
                    push(&mut out, look, &rest[m.len()..m.len() + end]);
                    i += m.len() * 2 + end;
                    continue;
                }
            }
        }
        let ch = rest.chars().next().unwrap_or(' ');
        cur.push(ch);
        i += ch.len_utf8();
    }
    push(&mut out, Look::Plain, &cur);
    out
}

fn plain(s: &str) -> String {
    spans(s).into_iter().map(|(_, t)| t).collect()
}

// --- Word ---

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn runs(s: &str) -> String {
    spans(s)
        .into_iter()
        .map(|(look, t)| {
            let pr = match look {
                Look::Plain => "",
                Look::Bold => "<w:rPr><w:b/></w:rPr>",
                Look::Italic => "<w:rPr><w:i/></w:rPr>",
                Look::Code => "<w:rPr><w:rFonts w:ascii=\"Consolas\" w:hAnsi=\"Consolas\" w:cs=\"Consolas\"/><w:shd w:val=\"clear\" w:fill=\"F0F0F0\"/></w:rPr>",
            };
            format!("<w:r>{pr}<w:t xml:space=\"preserve\">{}</w:t></w:r>", esc(&t))
        })
        .collect()
}

pub fn write_docx(title: &str, b: &[Block], path: &Path) -> Result<(), String> {
    let mut body = String::new();
    if !title.trim().is_empty() {
        body.push_str(&format!("<w:p><w:pPr><w:pStyle w:val=\"Title\"/></w:pPr>{}</w:p>", runs(title)));
    }
    for x in b {
        match x {
            Block::Heading(n, t) => body.push_str(&format!("<w:p><w:pPr><w:pStyle w:val=\"Heading{}\"/></w:pPr>{}</w:p>", (*n).min(3), runs(t))),
            Block::Para(t) => body.push_str(&format!("<w:p>{}</w:p>", runs(t))),
            Block::List(numbered, items) => {
                for (k, it) in items.iter().enumerate() {
                    let mark = if *numbered { format!("{}. ", k + 1) } else { "• ".to_string() };
                    body.push_str(&format!("<w:p><w:pPr><w:ind w:left=\"360\" w:hanging=\"240\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r>{}</w:p>", esc(&mark), runs(it)));
                }
            }
            Block::Code(c) => {
                for line in c.lines() {
                    body.push_str(&format!("<w:p><w:pPr><w:pStyle w:val=\"Code\"/></w:pPr><w:r><w:t xml:space=\"preserve\">{}</w:t></w:r></w:p>", esc(line)));
                }
            }
            Block::Rule => body.push_str("<w:p><w:pPr><w:pBdr><w:bottom w:val=\"single\" w:sz=\"6\" w:space=\"1\" w:color=\"999999\"/></w:pBdr></w:pPr></w:p>"),
            Block::Table(rows) => {
                let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                body.push_str("<w:tbl><w:tblPr><w:tblStyle w:val=\"Grid\"/><w:tblW w:w=\"5000\" w:type=\"pct\"/><w:tblBorders>");
                for side in ["top", "left", "bottom", "right", "insideH", "insideV"] {
                    body.push_str(&format!("<w:{side} w:val=\"single\" w:sz=\"4\" w:color=\"999999\"/>"));
                }
                body.push_str("</w:tblBorders></w:tblPr>");
                for (r, row) in rows.iter().enumerate() {
                    body.push_str("<w:tr>");
                    for c in 0..cols {
                        let t = row.get(c).map(String::as_str).unwrap_or("");
                        let shade = if r == 0 { "<w:tcPr><w:shd w:val=\"clear\" w:fill=\"E8E8E8\"/></w:tcPr>" } else { "" };
                        let text = if r == 0 { format!("**{}**", plain(t)) } else { t.to_string() };
                        body.push_str(&format!("<w:tc>{shade}<w:p>{}</w:p></w:tc>", runs(&text)));
                    }
                    body.push_str("</w:tr>");
                }
                body.push_str("</w:tbl><w:p/>");
            }
        }
    }
    let doc = format!("<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}<w:sectPr><w:pgSz w:w=\"11906\" w:h=\"16838\"/><w:pgMar w:top=\"1134\" w:right=\"1134\" w:bottom=\"1134\" w:left=\"1134\" w:header=\"708\" w:footer=\"708\" w:gutter=\"0\"/></w:sectPr></w:body></w:document>");
    let style = |id: &str, name: &str, size: u32, bold: bool, font: Option<&str>, before: u32| {
        let f = font.map_or(String::new(), |f| format!("<w:rFonts w:ascii=\"{f}\" w:hAnsi=\"{f}\" w:cs=\"{f}\"/>"));
        format!("<w:style w:type=\"paragraph\" w:styleId=\"{id}\"><w:name w:val=\"{name}\"/><w:basedOn w:val=\"Normal\"/><w:pPr><w:spacing w:before=\"{before}\" w:after=\"{}\"/></w:pPr><w:rPr>{f}{}<w:sz w:val=\"{size}\"/></w:rPr></w:style>", if font.is_some() { 0 } else { 120 }, if bold { "<w:b/>" } else { "" })
    };
    let styles = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><w:styles xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:docDefaults><w:rPrDefault><w:rPr><w:rFonts w:ascii=\"Calibri\" w:hAnsi=\"Calibri\" w:cs=\"Calibri\"/><w:sz w:val=\"22\"/></w:rPr></w:rPrDefault><w:pPrDefault><w:pPr><w:spacing w:after=\"120\"/></w:pPr></w:pPrDefault></w:docDefaults><w:style w:type=\"paragraph\" w:default=\"1\" w:styleId=\"Normal\"><w:name w:val=\"Normal\"/></w:style>{}{}{}{}{}</w:styles>",
        style("Title", "Title", 40, true, None, 0),
        style("Heading1", "heading 1", 32, true, None, 360),
        style("Heading2", "heading 2", 26, true, None, 240),
        style("Heading3", "heading 3", 23, true, None, 200),
        style("Code", "Code", 19, false, Some("Consolas"), 0),
    );
    let types = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/><Override PartName=\"/word/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml\"/></Types>";
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>";
    let doc_rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?><Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/></Relationships>";
    let f = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let mut z = zip::ZipWriter::new(f);
    let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, data) in [("[Content_Types].xml", types), ("_rels/.rels", rels), ("word/_rels/document.xml.rels", doc_rels), ("word/document.xml", &doc), ("word/styles.xml", &styles)] {
        z.start_file(name, o).map_err(|e| e.to_string())?;
        z.write_all(data.as_bytes()).map_err(|e| e.to_string())?;
    }
    z.finish().map_err(|e| e.to_string())?;
    Ok(())
}

// --- Excel ---

/// A sheet: its name and rows (the first the header).
#[derive(Clone, Debug, Default)]
pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
}

pub fn write_xlsx(sheets: &[Sheet], path: &Path) -> Result<(), String> {
    use rust_xlsxwriter::{Format, Workbook};
    let mut wb = Workbook::new();
    let bold = Format::new().set_bold().set_background_color(0xE8E8E8);
    for (k, s) in sheets.iter().enumerate() {
        let ws = wb.add_worksheet();
        let name: String = s.name.chars().filter(|c| !"[]:*?/\\".contains(*c)).take(31).collect();
        ws.set_name(if name.trim().is_empty() { format!("Sheet{}", k + 1) } else { name }).map_err(|e| e.to_string())?;
        let cols = s.rows.iter().map(Vec::len).max().unwrap_or(0);
        for c in 0..cols {
            let w = s.rows.iter().take(200).map(|r| r.get(c).map_or(0, |v| v.chars().count())).max().unwrap_or(8).clamp(6, 60);
            ws.set_column_width(c as u16, w as f64 + 2.0).map_err(|e| e.to_string())?;
        }
        for (r, row) in s.rows.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                let (r, c) = (r as u32, c as u16);
                if r == 0 {
                    ws.write_string_with_format(r, c, v, &bold).map_err(|e| e.to_string())?;
                } else if let Some(n) = number(v) {
                    ws.write_number(r, c, n).map_err(|e| e.to_string())?;
                } else {
                    ws.write_string(r, c, v).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    wb.save(path).map_err(|e| e.to_string())
}

fn number(v: &str) -> Option<f64> {
    let t = v.trim();
    // (Not codes with leading zeros, like 007.)
    if t.is_empty() || t.len() > 1 && t.starts_with('0') && !t.starts_with("0.") {
        return None;
    }
    t.parse::<f64>().ok().filter(|n| n.is_finite())
}

// --- PDF ---

/// A font embedded: its glyphs' widths, its program.
struct Font {
    data: &'static [u8],
    face: ttf_parser::Face<'static>,
    upem: f32,
}

impl Font {
    fn new(data: &'static [u8]) -> Option<Font> {
        let face = ttf_parser::Face::parse(data, 0).ok()?;
        let upem = face.units_per_em() as f32;
        Some(Font { data, face, upem })
    }

    fn glyph(&self, c: char) -> u16 {
        self.face.glyph_index(c).or_else(|| self.face.glyph_index('?')).map_or(0, |g| g.0)
    }

    fn adv(&self, g: u16) -> f32 {
        self.face.glyph_hor_advance(ttf_parser::GlyphId(g)).unwrap_or(0) as f32 * 1000.0 / self.upem
    }

    fn width(&self, s: &str, size: f32) -> f32 {
        s.chars().map(|c| self.adv(self.glyph(c))).sum::<f32>() * size / 1000.0
    }
}

/// A page's drawing as it's made.
struct Pages {
    done: Vec<String>,
    cur: String,
    y: f32,
    /// Glyphs used by each font (for their widths and text's meaning).
    used: [std::collections::BTreeMap<u16, char>; 2],
}

const W: f32 = 595.0;
const H: f32 = 842.0;
const M: f32 = 56.0;

impl Pages {
    fn room(&mut self, h: f32) {
        if self.y - h < M {
            self.done.push(std::mem::take(&mut self.cur));
            self.y = H - M;
        }
    }

    fn text(&mut self, fonts: &[Font; 2], f: usize, size: f32, x: f32, y: f32, s: &str, grey: bool) {
        let mut hex = String::new();
        for c in s.chars() {
            let g = fonts[f].glyph(c);
            self.used[f].insert(g, c);
            hex.push_str(&format!("{g:04X}"));
        }
        let color = if grey { "0.35 g" } else { "0 g" };
        self.cur.push_str(&format!("BT {color} /F{f} {size} Tf {x:.2} {y:.2} Td <{hex}> Tj ET\n"));
    }

    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, fill: Option<f32>) {
        match fill {
            Some(g) => self.cur.push_str(&format!("{g} g {x:.2} {y:.2} {w:.2} {h:.2} re f 0 g\n")),
            None => self.cur.push_str(&format!("0.6 G 0.5 w {x:.2} {y:.2} {w:.2} {h:.2} re S\n")),
        }
    }
}

/// Words broken into lines no wider than `w`.
fn wrap(font: &Font, s: &str, size: f32, w: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in s.split('\n') {
        let mut line = String::new();
        for word in para.split(' ') {
            let try_ = if line.is_empty() { word.to_string() } else { format!("{line} {word}") };
            if font.width(&try_, size) <= w || line.is_empty() {
                line = try_;
                // (A word wider than the line: cut.)
                while font.width(&line, size) > w && line.chars().count() > 1 {
                    let mut cut = String::new();
                    for c in line.chars() {
                        if font.width(&format!("{cut}{c}"), size) > w {
                            break;
                        }
                        cut.push(c);
                    }
                    if cut.is_empty() {
                        break;
                    }
                    line = line[cut.len()..].to_string();
                    out.push(cut);
                }
            } else {
                out.push(std::mem::take(&mut line));
                line = word.to_string();
            }
        }
        out.push(line);
    }
    out
}

pub fn write_pdf(title: &str, b: &[Block], path: &Path) -> Result<(), String> {
    let fonts = [Font::new(epaint_default_fonts::UBUNTU_LIGHT).ok_or("font")?, Font::new(epaint_default_fonts::HACK_REGULAR).ok_or("font")?];
    let mut p = Pages { done: Vec::new(), cur: String::new(), y: H - M, used: Default::default() };
    let width = W - 2.0 * M;
    let para = |p: &mut Pages, s: &str, size: f32, f: usize, indent: f32, gap: f32, mark: Option<&str>| {
        let lines = wrap(&fonts[f], &plain(s), size, width - indent);
        for (k, l) in lines.iter().enumerate() {
            p.room(size * 1.35);
            p.y -= size * 1.35;
            if k == 0 {
                if let Some(m) = mark {
                    p.text(&fonts, 0, size, M + indent - fonts[0].width(m, size) - 3.0, p.y, m, false);
                }
            }
            p.text(&fonts, f, size, M + indent, p.y, l, false);
        }
        p.y -= gap;
    };
    if !title.trim().is_empty() {
        para(&mut p, title, 22.0, 0, 0.0, 10.0, None);
    }
    for x in b {
        match x {
            Block::Heading(n, t) => {
                let size = match n {
                    1 => 17.0,
                    2 => 14.5,
                    _ => 12.5,
                };
                p.y -= 6.0;
                // (Not alone at a page's foot.)
                p.room(size * 4.0);
                para(&mut p, t, size, 0, 0.0, 4.0, None);
            }
            Block::Para(t) => para(&mut p, t, 10.5, 0, 0.0, 6.0, None),
            Block::List(numbered, items) => {
                for (k, it) in items.iter().enumerate() {
                    let m = if *numbered { format!("{}.", k + 1) } else { "•".to_string() };
                    para(&mut p, it, 10.5, 0, 16.0, 2.0, Some(&m));
                }
                p.y -= 4.0;
            }
            Block::Code(c) => {
                let size = 8.5;
                let lines: Vec<String> = c.lines().flat_map(|l| wrap(&fonts[1], l, size, width - 12.0)).collect();
                for chunk in lines.chunks(60) {
                    let h = chunk.len() as f32 * size * 1.3 + 8.0;
                    p.room(h.min(H - 2.0 * M));
                    p.rect(M, p.y - h, width, h, Some(0.94));
                    p.y -= 4.0;
                    for l in chunk {
                        p.y -= size * 1.3;
                        p.text(&fonts, 1, size, M + 6.0, p.y + 2.0, l, false);
                    }
                    p.y -= 4.0;
                }
                p.y -= 6.0;
            }
            Block::Rule => {
                p.room(10.0);
                p.y -= 5.0;
                p.cur.push_str(&format!("0.6 G 0.5 w {M} {:.2} m {:.2} {:.2} l S\n", p.y, W - M, p.y));
                p.y -= 5.0;
            }
            Block::Table(rows) => {
                let cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
                let size = 9.0;
                // Columns by their text's width, as fits.
                let want: Vec<f32> = (0..cols).map(|c| rows.iter().map(|r| fonts[0].width(&plain(r.get(c).map(String::as_str).unwrap_or("")), size)).fold(30.0, f32::max) + 8.0).collect();
                let total: f32 = want.iter().sum();
                let ws: Vec<f32> = want.iter().map(|w| if total > width { w * width / total } else { *w }).collect();
                for (r, row) in rows.iter().enumerate() {
                    let cells: Vec<Vec<String>> = (0..cols).map(|c| wrap(&fonts[0], &plain(row.get(c).map(String::as_str).unwrap_or("")), size, ws[c] - 8.0)).collect();
                    let n = cells.iter().map(Vec::len).max().unwrap_or(1).max(1);
                    let h = n as f32 * size * 1.3 + 6.0;
                    p.room(h);
                    let mut x = M;
                    for (c, lines) in cells.iter().enumerate() {
                        if r == 0 {
                            p.rect(x, p.y - h, ws[c], h, Some(0.9));
                        }
                        p.rect(x, p.y - h, ws[c], h, None);
                        for (k, l) in lines.iter().enumerate() {
                            p.text(&fonts, 0, size, x + 4.0, p.y - 3.0 - (k + 1) as f32 * size * 1.3 + 2.0, l, false);
                        }
                        x += ws[c];
                    }
                    p.y -= h;
                }
                p.y -= 8.0;
            }
        }
    }
    p.done.push(std::mem::take(&mut p.cur));
    // Page numbers.
    let n = p.done.len();
    let mut pages = std::mem::take(&mut p.done);
    for (k, page) in pages.iter_mut().enumerate() {
        let s = format!("{} / {n}", k + 1);
        let mut q = Pages { done: Vec::new(), cur: String::new(), y: 0.0, used: std::mem::take(&mut p.used) };
        q.text(&fonts, 0, 8.0, W / 2.0 - fonts[0].width(&s, 8.0) / 2.0, M / 2.0, &s, true);
        page.push_str(&q.cur);
        p.used = q.used;
    }
    let pdf = assemble(&fonts, &p.used, &pages);
    std::fs::write(path, pdf).map_err(|e| e.to_string())
}

/// The file: catalog, pages, the two fonts (whole, Identity-H, their
/// widths and a ToUnicode map so the text copies and searches).
fn assemble(fonts: &[Font; 2], used: &[std::collections::BTreeMap<u16, char>; 2], pages: &[String]) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = Vec::new();
    // 1 catalog, 2 pages; then per font: Type0, CIDFont, descriptor, file,
    // ToUnicode (5 each); then per page: page, contents.
    let font_base = 3;
    let page_base = font_base + 5 * fonts.len();
    objs.push(b"<< /Type /Catalog /Pages 2 0 R >>".to_vec());
    let kids: Vec<String> = (0..pages.len()).map(|k| format!("{} 0 R", page_base + 2 * k)).collect();
    objs.push(format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), pages.len()).into_bytes());
    for (k, f) in fonts.iter().enumerate() {
        let o = font_base + 5 * k;
        let name = if k == 0 { "ZaprosSans" } else { "ZaprosMono" };
        objs.push(format!("<< /Type /Font /Subtype /Type0 /BaseFont /{name} /Encoding /Identity-H /DescendantFonts [{} 0 R] /ToUnicode {} 0 R >>", o + 1, o + 4).into_bytes());
        let w: Vec<String> = used[k].keys().map(|g| format!("{g} [{:.0}]", f.adv(*g))).collect();
        objs.push(format!("<< /Type /Font /Subtype /CIDFontType2 /BaseFont /{name} /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> /FontDescriptor {} 0 R /CIDToGIDMap /Identity /DW 500 /W [{}] >>", o + 2, w.join(" ")).into_bytes());
        let s = 1000.0 / f.upem;
        let bb = f.face.global_bounding_box();
        objs.push(format!("<< /Type /FontDescriptor /FontName /{name} /Flags 32 /FontBBox [{:.0} {:.0} {:.0} {:.0}] /ItalicAngle 0 /Ascent {:.0} /Descent {:.0} /CapHeight {:.0} /StemV 80 /FontFile2 {} 0 R >>", bb.x_min as f32 * s, bb.y_min as f32 * s, bb.x_max as f32 * s, bb.y_max as f32 * s, f.face.ascender() as f32 * s, f.face.descender() as f32 * s, f.face.capital_height().unwrap_or(700) as f32 * s, o + 3).into_bytes());
        let mut file = format!("<< /Length {} /Length1 {} >>\nstream\n", f.data.len(), f.data.len()).into_bytes();
        file.extend_from_slice(f.data);
        file.extend_from_slice(b"\nendstream");
        objs.push(file);
        let mut cmap = String::from("/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def /CMapName /Adobe-Identity-UCS def /CMapType 2 def 1 begincodespacerange <0000> <FFFF> endcodespacerange\n");
        let pairs: Vec<(&u16, &char)> = used[k].iter().collect();
        for chunk in pairs.chunks(100) {
            cmap.push_str(&format!("{} beginbfchar\n", chunk.len()));
            for (g, c) in chunk {
                let mut u = [0u16; 2];
                let hex: String = c.encode_utf16(&mut u).iter().map(|x| format!("{x:04X}")).collect();
                cmap.push_str(&format!("<{g:04X}> <{hex}>\n"));
            }
            cmap.push_str("endbfchar\n");
        }
        cmap.push_str("endcmap CMapName currentdict /CMap defineresource pop end end");
        objs.push(format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()).into_bytes());
    }
    for (k, content) in pages.iter().enumerate() {
        let o = page_base + 2 * k;
        objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {W} {H}] /Resources << /Font << /F0 {} 0 R /F1 {} 0 R >> >> /Contents {} 0 R >>", font_base, font_base + 5, o + 1).into_bytes());
        objs.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()).into_bytes());
    }
    let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
    let mut at = Vec::new();
    for (k, o) in objs.iter().enumerate() {
        at.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", k + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for a in at {
        out.extend_from_slice(format!("{a:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD: &str = "# Отчёт\n\nПервый **абзац** про `orders`.\n\n- раз\n- два\n\n1. первый\n2. второй\n\n| id | name |\n|---|---|\n| 1 | Анна |\n\n```sql\nselect 1;\n```\n";

    #[test]
    fn markdown_to_blocks() {
        let b = blocks(MD);
        assert_eq!(b[0], Block::Heading(1, "Отчёт".into()));
        assert_eq!(b[1], Block::Para("Первый **абзац** про `orders`.".into()));
        assert_eq!(b[2], Block::List(false, vec!["раз".into(), "два".into()]));
        assert_eq!(b[3], Block::List(true, vec!["первый".into(), "второй".into()]));
        assert_eq!(b[4], Block::Table(vec![vec!["id".into(), "name".into()], vec!["1".into(), "Анна".into()]]));
        assert_eq!(b[5], Block::Code("select 1;".into()));
        assert_eq!(spans("a **b** *c* `d`"), vec![(Look::Plain, "a ".into()), (Look::Bold, "b".into()), (Look::Plain, " ".into()), (Look::Italic, "c".into()), (Look::Plain, " ".into()), (Look::Code, "d".into())]);
    }

    #[test]
    fn files_written() {
        let dir = std::env::temp_dir().join(format!("zapros-docs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let b = blocks(MD);
        let pdf = dir.join("a.pdf");
        write_pdf("Заголовок", &b, &pdf).unwrap();
        let bytes = std::fs::read(&pdf).unwrap();
        assert!(bytes.starts_with(b"%PDF-1.4") && bytes.ends_with(b"%%EOF\n"));
        let docx = dir.join("a.docx");
        write_docx("Заголовок", &b, &docx).unwrap();
        let mut z = zip::ZipArchive::new(std::fs::File::open(&docx).unwrap()).unwrap();
        let mut doc = String::new();
        std::io::Read::read_to_string(&mut z.by_name("word/document.xml").unwrap(), &mut doc).unwrap();
        assert!(doc.contains("Анна") && doc.contains("Heading1"));
        let xlsx = dir.join("a.xlsx");
        write_xlsx(&[Sheet { name: "Данные".into(), rows: vec![vec!["id".into(), "name".into()], vec!["1".into(), "Анна".into()]] }], &xlsx).unwrap();
        assert!(std::fs::metadata(&xlsx).unwrap().len() > 1000);
        // Long text runs onto more pages.
        let long = "слово ".repeat(4000);
        write_pdf("", &blocks(&long), &pdf).unwrap();
        let s = String::from_utf8_lossy(&std::fs::read(&pdf).unwrap()).to_string();
        assert!(s.matches("/Type /Page ").count() > 1);
        std::fs::remove_dir_all(&dir).ok();
    }
}
