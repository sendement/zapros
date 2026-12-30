//! Text read in the wrong encoding ("РџСЂРёРІРµС‚" for «Привет»: a UTF-8
//! file taken for Windows-1251 when it was loaded): found and read back.
//! The bytes are all still there, so each garbled stretch is turned back
//! into them by the encoding it was wrongly read with, and they're read
//! again by the right one. Letters lost on the way (shown as �) can't come
//! back: those are only pointed at.

use std::ops::Range;

use encoding_rs::{Encoding, IBM866, ISO_8859_5, KOI8_R, UTF_8, WINDOWS_1251, WINDOWS_1252};

/// A garbled stretch of the text and what it was.
#[derive(Clone, Debug, PartialEq)]
pub struct Garble {
    pub range: Range<usize>,
    /// The text read right; None: letters lost, nothing to read back.
    pub fixed: Option<String>,
    /// How it was garbled: ("UTF-8", "Windows-1251"), what it was and
    /// what it was taken for.
    pub how: (&'static str, &'static str),
}

/// (Wrongly read with, rightly read with, their names: what it was, what
/// it was taken for.)
type How = (&'static str, &'static str);
const WAYS: &[(&Encoding, &Encoding, How)] = &[
    (WINDOWS_1251, UTF_8, ("UTF-8", "Windows-1251")),
    (WINDOWS_1252, UTF_8, ("UTF-8", "Latin-1")),
    (IBM866, UTF_8, ("UTF-8", "CP866")),
    (WINDOWS_1252, WINDOWS_1251, ("Windows-1251", "Latin-1")),
];

/// The garbled stretches of `src`, in order.
pub fn find(src: &str) -> Vec<Garble> {
    if src.is_ascii() {
        return Vec::new();
    }
    let mut out: Vec<Garble> = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let Some(off) = src[i..].find(|c: char| !c.is_ascii()) else { break };
        let a = i + off;
        let b = src[a..].find(|c: char| c.is_ascii()).map_or(src.len(), |k| a + k);
        i = b;
        let run = &src[a..b];
        let g = if lost(run) {
            Some(Garble { range: a..b, fixed: None, how: ("", "") })
        } else {
            read_back(src, a..b).map(|(fixed, how)| if lost(&fixed) { Garble { range: a..b, fixed: None, how: ("", "") } } else { Garble { range: a..b, fixed: Some(fixed), how } })
        };
        let Some(g) = g else { continue };
        // Stretches apart only by spaces and signs (words of one phrase)
        // are one.
        if let Some(last) = out.last_mut()
            && last.how == g.how
            && last.fixed.is_some() == g.fixed.is_some()
            && src[last.range.end..a].bytes().all(|c| !c.is_ascii_alphabetic() && c != b'\n' && c != b'\'' && c != b'"')
        {
            if let (Some(f), Some(n)) = (&mut last.fixed, &g.fixed) {
                f.push_str(&src[last.range.end..a]);
                f.push_str(n);
            }
            last.range.end = b;
            continue;
        }
        out.push(g);
    }
    out
}

/// The run `r` of `src` (all of it not ASCII) read the right way, if it
/// was garbled; again while it still is (garbled twice).
fn read_back(src: &str, r: Range<usize>) -> Option<(String, How)> {
    let mut text = src[r.clone()].to_string();
    let mut how = None;
    for _ in 0..3 {
        let Some((t, h)) = once(&text, src, &r) else { break };
        how.get_or_insert(h);
        text = t;
    }
    how.map(|h| (text, h))
}

fn once(run: &str, src: &str, r: &Range<usize>) -> Option<(String, How)> {
    if run.chars().count() < 2 {
        return None;
    }
    for &(wrong, right, how) in WAYS {
        let (bytes, _, lossy) = wrong.encode(run);
        if lossy {
            continue;
        }
        let mut bytes = bytes.into_owned();
        if right == UTF_8 {
            // A UTF-8 "И" (D0 98) read as Windows-1251 often loses its
            // 0x98 (no letter there): put it back.
            // (Nothing but "Р": a date's mask, "РРРР-ММ-ДД", not a word.)
            if wrong == WINDOWS_1251 && run.chars().any(|c| c != 'Р') {
                bytes = mend_i(&bytes);
            }
            let Ok(s) = std::str::from_utf8(&bytes) else { continue };
            // One sign out of a pair of letters can be chance ("Ті" of
            // Ukrainian is a valid "ҳ"): one only when it's a usual one.
            let wide: Vec<char> = s.chars().filter(|c| !c.is_ascii()).collect();
            if s.chars().all(|c| letter(c) || c.is_whitespace() || is_sign(c)) && (wide.len() > 1 || wide.len() == 1 && usual(wide[0])) {
                return Some((s.to_string(), how));
            }
        } else {
            // Single bytes to single bytes: any Latin-1 reads as something,
            // so only whole words of Latin-1 letters ("Ïðèâåò") that come
            // out as a word's letters.
            let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
            if run.chars().count() < 3 || word(src[..r.start].chars().next_back()) || word(src[r.end..].chars().next()) {
                continue;
            }
            if !run.chars().all(|c| ('\u{C0}'..='\u{FF}').contains(&c) && c != '×' && c != '÷') {
                continue;
            }
            let (s, bad) = right.decode_without_bom_handling(&bytes);
            if bad || !s.chars().all(|c| ('\u{410}'..='\u{44F}').contains(&c) || c == 'ё' || c == 'Ё') || !word_case(&s) {
                continue;
            }
            return Some((s.into_owned(), how));
        }
    }
    None
}

/// Letters of the alphabets these garblings meet: Latin, Cyrillic (with
/// Ukrainian's, Kazakh's…). (Anything else read out of garbled bytes —
/// Arabic, CJK — is chance, not the text.)
fn letter(c: char) -> bool {
    c.is_ascii_alphabetic() || c.is_alphabetic() && (('\u{C0}'..='\u{24F}').contains(&c) || ('\u{400}'..='\u{52F}').contains(&c))
}

/// Signs that come with words: punctuation, «», №, dashes, ™, €.
fn is_sign(c: char) -> bool {
    c.is_ascii_punctuation() || c.is_ascii_digit() || ('\u{A0}'..='\u{BF}').contains(&c) || ('\u{2000}'..='\u{206F}').contains(&c) || ('\u{2100}'..='\u{214F}').contains(&c) || c == '€'
}

/// A word's letters as words have them: all small, all capitals, or a
/// capital and small ones.
fn word_case(s: &str) -> bool {
    let rest: String = s.chars().skip(1).collect();
    rest.chars().all(char::is_lowercase) || s.chars().all(char::is_uppercase)
}

/// D0 not followed by a continuation byte: its 0x98 was dropped.
fn mend_i(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len() + 2);
    for (k, &c) in b.iter().enumerate() {
        out.push(c);
        if c == 0xD0 && !b.get(k + 1).is_some_and(|n| (0x80..0xC0).contains(n)) {
            out.push(0x98);
        }
    }
    out
}

/// What it says of a stretch (for the checker's mark).
/// "�", put where a letter couldn't be read: as it is, and itself read in
/// the wrong encoding after (a file in Windows-1251 read as UTF-8, then
/// shown in Windows-1251, Latin-1, CP866).
const LOST: &[&str] = &["\u{FFFD}", "\u{43F}\u{457}\u{405}", "\u{EF}\u{BF}\u{BD}", "\u{44F}\u{2510}\u{255C}"];

/// Letters lost in it.
pub fn lost(s: &str) -> bool {
    LOST.iter().any(|m| s.contains(m))
}

/// Stretches of letters lost.
pub fn lost_count(src: &str) -> usize {
    find(src).iter().filter(|g| g.fixed.is_none()).count()
}

/// A statement that would write what's lost into the database: the line it's
/// first seen in. (A query only reads.)
pub fn writes_lost(sql: &str) -> Option<String> {
    if !lost(sql) || matches!(super::first_word(sql).to_ascii_uppercase().as_str(), "SELECT" | "WITH" | "EXPLAIN" | "SHOW" | "DESC" | "DESCRIBE" | "PRAGMA") {
        return None;
    }
    let line = sql.lines().find(|l| lost(l)).unwrap_or(sql).trim();
    Some(if line.chars().count() > 80 { line.chars().take(80).chain(['…']).collect() } else { line.to_string() })
}

/// A usual Russian letter or sign.
fn usual(c: char) -> bool {
    ('\u{410}'..='\u{44F}').contains(&c) || matches!(c, 'ё' | 'Ё' | '«' | '»' | '—' | '–' | '№' | '…' | '“' | '”' | '„' | '°' | '§' | '\u{A0}')
}

/// A line of source by the bytes the database (its character set `charset`)
/// keeps: what it keeps in another encoding read as what it is (`page`: what
/// isn't UTF-8, see `code_page`). None: not a character set known here.
pub fn from_bytes(bytes: &[u8], charset: &str, page: &'static Encoding) -> Option<String> {
    let own = match charset {
        "AL32UTF8" | "UTF8" => UTF_8,
        "CL8MSWIN1251" => WINDOWS_1251,
        "RU8PC866" => IBM866,
        "CL8KOI8R" => KOI8_R,
        "CL8ISO8859P5" => ISO_8859_5,
        "WE8MSWIN1252" | "WE8ISO8859P1" | "US7ASCII" => WINDOWS_1252,
        _ => return None,
    };
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let wide = bytes[i] >= 0x80;
        let end = bytes[i..].iter().position(|b| (*b >= 0x80) != wide).map_or(bytes.len(), |k| i + k);
        let run = &bytes[i..end];
        let latin = i > 0 && bytes[i - 1].is_ascii_alphabetic() || bytes.get(end).is_some_and(u8::is_ascii_alphabetic);
        match std::str::from_utf8(run) {
            Ok(s) if !wide || own == UTF_8 || lost(s) || s.chars().any(usual) && s.chars().all(|c| letter(c) || is_sign(c)) => out.push_str(s),
            _ if own != UTF_8 => out.push_str(&own.decode_without_bom_handling(run).0),
            _ => {
                // (Letters lost before stay so, the rest of the run is read.)
                let mut rest = run;
                while let Some(k) = rest.windows(3).position(|w| w == [0xEF, 0xBF, 0xBD]) {
                    out.push_str(&one_byte(&rest[..k], latin, page));
                    out.push('\u{FFFD}');
                    rest = &rest[k + 3..];
                }
                out.push_str(&one_byte(rest, latin, page));
            }
        }
        i = end;
    }
    Some(out)
}

/// Windows-1251 or CP866: which of them gives more words of usual letters in
/// what isn't UTF-8 of a whole text (a word alone may be one in both).
pub fn code_page<'a>(lines: impl Iterator<Item = &'a [u8]>) -> &'static Encoding {
    let mut n = [0usize; 2];
    for run in lines.flat_map(|l| l.split(|b| *b < 0x80)).filter(|r| std::str::from_utf8(r).is_err()) {
        for (k, e) in [WINDOWS_1251, IBM866].into_iter().enumerate() {
            n[k] += e.decode_without_bom_handling(run).0.chars().all(usual) as usize;
        }
    }
    if n[1] > n[0] { IBM866 } else { WINDOWS_1251 }
}

/// Bytes that aren't UTF-8, in `page`; within a Latin word, Windows-1252.
fn one_byte(b: &[u8], latin: bool, page: &'static Encoding) -> String {
    let s = if latin { WINDOWS_1252 } else { page }.decode_without_bom_handling(b).0;
    if s.chars().all(|c| letter(c) || is_sign(c)) { s.into_owned() } else { "\u{FFFD}".into() }
}

/// A line's stretches beyond ASCII.
fn wide_runs(line: &str) -> Vec<Range<usize>> {
    let mut out: Vec<Range<usize>> = Vec::new();
    for (i, c) in line.char_indices().filter(|(_, c)| !c.is_ascii()) {
        match out.last_mut() {
            Some(r) if r.end == i => r.end = i + c.len_utf8(),
            _ => out.push(i..i + c.len_utf8()),
        }
    }
    out
}

/// What a line is found by: its ASCII but for spaces, quotes and case, a
/// mark for each stretch beyond (however many "�" came of its letters).
fn line_key(line: &str) -> String {
    let mut out = String::new();
    let mut wide = false;
    for c in line.chars() {
        if c.is_ascii() {
            if !c.is_whitespace() && c != '"' {
                out.push(c.to_ascii_lowercase());
            }
        } else if !wide {
            out.push('\u{1}');
        }
        wide = !c.is_ascii();
    }
    out
}

/// Puts the letters lost in `src` back from `whole`, the same text with them
/// (the lines matched one to another, all but what's lost left as it is):
/// the text, stretches put back.
pub fn fill(src: &str, whole: &str) -> (String, usize) {
    let keys = |s: &str| s.lines().map(line_key).collect::<Vec<_>>().join("\n");
    let theirs: Vec<&str> = whole.lines().collect();
    let mut from = std::collections::HashMap::new();
    for l in crate::diff::lines(&keys(src), &keys(whole)) {
        if let crate::diff::Line::Same(a, b) = l {
            from.insert(a, b);
        }
    }
    let mut out = String::with_capacity(src.len() * 2);
    let mut n = 0;
    for (k, line) in src.split_inclusive('\n').enumerate() {
        let other = from.get(&k).and_then(|&b| theirs.get(b)).filter(|_| lost(line));
        let Some(other) = other else {
            out.push_str(line);
            continue;
        };
        let (a, b) = (wide_runs(line), wide_runs(other));
        // (What isn't lost must be the same, else it's another line.)
        if a.len() != b.len() || a.iter().zip(&b).any(|(x, y)| !lost(&line[x.clone()]) && line[x.clone()] != other[y.clone()]) {
            out.push_str(line);
            continue;
        }
        let mut at = 0;
        for (x, y) in a.into_iter().zip(b) {
            if lost(&line[x.clone()]) && !lost(&other[y.clone()]) {
                out.push_str(&line[at..x.start]);
                out.push_str(&other[y]);
                at = x.end;
                n += 1;
            }
        }
        out.push_str(&line[at..]);
    }
    (out, n)
}

pub fn says(g: &Garble) -> String {
    use crate::i18n::t;
    match &g.fixed {
        Some(f) => {
            let short: String = if f.chars().count() > 60 { f.chars().take(60).chain(['…']).collect() } else { f.clone() };
            let how = t("{} прочитан как {}", "{} read as {}").replacen("{}", g.how.0, 1).replacen("{}", g.how.1, 1);
            format!("{} ({how}): «{short}». {}", t("Текст в неверной кодировке", "Text in the wrong encoding"), t("Вернуть: быстрые действия (Ctrl+.)", "To read it back: quick actions (Ctrl+.)"))
        }
        None => t("Буквы потеряны при смене кодировки (�). Объект Oracle: быстрые действия (Ctrl+.) → «Проверить байты в базе», иначе нужен целый исходник", "Letters lost in an encoding change (�). An Oracle object: quick actions (Ctrl+.) → Check the bytes in the database, else a whole source is needed").to_string(),
    }
}

/// What looking at the object's bytes is for.
pub fn bytes_tip() -> &'static str {
    crate::i18n::t("Вместо букв пришли «�», но в базе они могут быть целы: прочитать байты объекта и вернуть буквы", "\"�\" came for letters, but the database may have them whole: read the object's bytes and put the letters back")
}

/// The text with every stretch that can be read back read back.
pub fn fix_all(src: &str) -> (String, usize) {
    let mut out = String::with_capacity(src.len());
    let mut from = 0;
    let mut n = 0;
    for g in find(src) {
        let Some(f) = g.fixed else { continue };
        out.push_str(&src[from..g.range.start]);
        out.push_str(&f);
        from = g.range.end;
        n += 1;
    }
    out.push_str(&src[from..]);
    (out, n)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `s` garbled the way given: its bytes in `right`, read with `wrong`.
    fn garble(s: &str, right: &'static Encoding, wrong: &'static Encoding) -> String {
        let (b, _, _) = right.encode(s);
        wrong.decode_without_bom_handling(&b).0.into_owned()
    }

    fn one(src: &str) -> String {
        fix_all(src).0
    }

    #[test]
    fn read_back_each_way() {
        let text = "Привет, мир! Ёлка и Йод, ИЗДЕЛИЕ №5 — «Щука»";
        for (wrong, right, how) in WAYS.iter().take(3) {
            let bad = garble(text, right, wrong);
            assert_ne!(bad, text);
            let found = find(&bad);
            assert!(!found.is_empty(), "{how:?}: {bad}");
            assert!(found.iter().all(|g| g.how == *how), "{how:?}: {found:?}");
            assert_eq!(one(&bad), text, "{how:?}: {bad}");
        }
        assert_eq!(garble("Привет", UTF_8, WINDOWS_1251), "РџСЂРёРІРµС‚");
        assert_eq!(one("select 'РџСЂРёРІРµС‚' from dual -- РєРѕРјРјРµРЅС‚Р°СЂРёР№"), "select 'Привет' from dual -- комментарий");
        // Windows-1251 taken for Latin-1.
        assert_eq!(one("v := 'Ïðèâåò, ìèð';"), "v := 'Привет, мир';");
    }

    #[test]
    fn i_without_its_byte() {
        // "Иван": D0 98 → "Р" + U+0098, the latter dropped somewhere.
        let bad = garble("Иван", UTF_8, WINDOWS_1251).replace('\u{98}', "");
        assert!(!bad.contains('\u{98}') && bad.starts_with('Р'), "{bad:?}");
        assert_eq!(one(&bad), "Иван");
        assert_eq!(one(&garble("ИЗДЕЛИЕ и ВИД", UTF_8, WINDOWS_1251).replace('\u{98}', "")), "ИЗДЕЛИЕ и ВИД");
    }

    #[test]
    fn twice_garbled() {
        let bad = garble(&garble("Привет мир", UTF_8, WINDOWS_1251), UTF_8, WINDOWS_1251);
        assert_eq!(one(&bad), "Привет мир");
    }

    #[test]
    fn right_text_left_alone() {
        assert!(find("-- дата: РРРР-ММ-ДД").is_empty());
        for s in [
            "Привет, мир! «ООО РОР» — №5, 20°, ТОР»",
            "Größe, café, élève, año, ção, à la carte, Straße",
            "-- ╔═══╗ ║ x ║ ╚═══╝ ─── ┌┐",
            "中文 日本語 한국어 हिन्दी Ózbekça Қазақша",
            "Ёж, ёлка, и, в, с, я, ы",
            "cost × 2 ÷ 3 ± 1 µs",
            "emoji 😀 👍",
        ] {
            assert!(find(s).is_empty(), "{s}: {:?}", find(s));
        }
    }

    /// Every text of the program in all its languages: nothing garbled.
    #[test]
    fn no_false_alarms_on_real_texts() {
        let mut seen = 0;
        for (code, own, _, table) in crate::i18n::LANGUAGES {
            // (Beside the texts about garbling that show it for an example.)
            for s in table.iter().filter(|(en, _)| !en.contains("РџСЂРёРІРµС‚") && !en.contains('\u{FFFD}')).map(|(_, v)| *v).chain([*own]) {
                assert!(find(s).is_empty(), "{code}: {s:?} → {:?}", find(s));
                seen += 1;
            }
        }
        let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/results.rs")).unwrap() + &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/app.rs")).unwrap() + &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/sql/help.txt")).unwrap();
        // (Its own words about letters lost show the mark.)
        let src = src.replace('\u{FFFD}', "");
        assert!(find(&src).is_empty(), "{:?}", find(&src).iter().map(|g| &src[g.range.clone()]).collect::<Vec<_>>());
        assert!(seen > 20_000);
    }

    /// The checker marks it, quick actions read it back (the one at the
    /// caret, and all).
    #[test]
    fn checker_and_quick_actions() {
        use crate::sql::{Dialect, check, quick};
        let src = "begin\n  dbms_output.put_line('РџСЂРёРІРµС‚, РјРёСЂ');\n  -- РєРѕРјРјРµРЅС‚Р°СЂРёР№\nend;\n/\n";
        let marks: Vec<_> = check::check(src, Dialect::Oracle, None).into_iter().filter(|i| i.msg.contains("Windows-1251")).collect();
        assert_eq!(marks.len(), 2, "{marks:?}");
        assert!(marks.iter().all(|i| i.sev == check::Sev::Warning));
        let at = src.find("РјРёСЂ").unwrap() + 2;
        let fixes = quick::fixes(src, at..at, Dialect::Oracle, &[], &[], &[], false);
        assert!(fixes.len() >= 2 && fixes[0].lit, "{fixes:?}");
        assert_eq!(fixes[0].apply(src).0, src.replace("РџСЂРёРІРµС‚, РјРёСЂ", "Привет, мир"));
        assert_eq!(fixes[1].apply(src).0, "begin\n  dbms_output.put_line('Привет, мир');\n  -- комментарий\nend;\n/\n");
        // Away from it: only the whole text's, and no lamp.
        let fixes = quick::fixes(src, 0..0, Dialect::Oracle, &[], &[], &[], false);
        assert_eq!(fixes.len(), 1);
        assert!(!fixes[0].lit);
        assert!(quick::fixes("select 'Привет' from dual", 9..9, Dialect::Oracle, &[], &[], &[], false).iter().all(|f| !f.title.contains("Восстановить")));
    }

    #[test]
    fn lost_letters_pointed_at() {
        let g = find("x := '\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}';");
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].fixed, None);
        assert_eq!(fix_all("'\u{FFFD}\u{FFFD}'").1, 0);
    }

    #[test]
    fn a_phrase_is_one_stretch() {
        let src = "'РџСЂРёРІРµС‚, РјРёСЂ!' and 'РјРёСЂ'";
        let g = find(src);
        assert_eq!(g.len(), 2, "{g:?}");
        assert_eq!(g[0].fixed.as_deref(), Some("Привет, мир"));
        assert_eq!(&src[g[0].range.clone()], "РџСЂРёРІРµС‚, РјРёСЂ");
    }

    fn by_bytes(b: &[u8], charset: &str) -> Option<String> {
        from_bytes(b, charset, code_page(std::iter::once(b)))
    }

    /// "�" read in the wrong encoding after: lost too.
    #[test]
    fn lost_and_read_wrong() {
        // "Количество" of a Windows-1251 file read as UTF-8, shown as Windows-1251.
        let (b, _, _) = WINDOWS_1251.encode("Количество");
        let bad = String::from_utf8_lossy(&b).into_owned();
        for e in [WINDOWS_1251, WINDOWS_1252, IBM866] {
            let shown = garble(&bad, UTF_8, e);
            let g = find(&format!("x := '{shown}';"));
            assert!(g.len() == 1 && g[0].fixed.is_none(), "{shown}: {g:?}");
        }
        let twice = garble(&garble(&bad, UTF_8, WINDOWS_1251), UTF_8, WINDOWS_1251);
        assert!(find(&twice).iter().all(|g| g.fixed.is_none()), "{twice}");
        assert!(writes_lost(&format!("create procedure p is begin null; end; -- {bad}")).is_some());
        assert!(writes_lost(&format!("select '{bad}' from dual")).is_none());
        assert!(writes_lost("create procedure p is begin null; end; -- Привет").is_none());
    }

    #[test]
    fn read_by_the_bytes() {
        let text = "  v := 'Привет, Её счёт №5 «Щука» — И'; -- ИТОГ";
        for e in [WINDOWS_1251, IBM866] {
            let t = if e == IBM866 { text.replace(['«', '»', '—'], "-") } else { text.to_string() };
            // ("Её" by itself is good UTF-8 by chance: left out.)
            let t = t.replace("Её", "Ее");
            assert_eq!(by_bytes(&e.encode(&t).0, "AL32UTF8").unwrap(), t);
        }
        assert_eq!(by_bytes(text.as_bytes(), "AL32UTF8").unwrap(), text);
        assert_eq!(by_bytes(&WINDOWS_1252.encode("Größe élève").0, "AL32UTF8").unwrap(), "Größe élève");
        // UTF-8 kept in a Windows-1251 database; and its own text.
        assert_eq!(by_bytes(text.as_bytes(), "CL8MSWIN1251").unwrap(), text);
        assert_eq!(by_bytes(&WINDOWS_1251.encode(text).0, "CL8MSWIN1251").unwrap(), text);
        // Lost there too.
        assert!(lost(&by_bytes("-- \u{FFFD}\u{FFFD}".as_bytes(), "CL8MSWIN1251").unwrap()));
        assert!(lost(&by_bytes("-- \u{FFFD}\u{FFFD}".as_bytes(), "AL32UTF8").unwrap()));
        assert_eq!(by_bytes(b"x", "JA16SJIS"), None);
    }

    #[test]
    fn filled_from_a_whole_one() {
        let whole = "procedure p is\n  -- Первый шаг\n  -- Второй шаг\n  a := 'Привет'; -- \u{FFFD}\nend;\n";
        // Edited since: a line more, spaces, case; other counts of "�".
        let src = "CREATE OR REPLACE PROCEDURE \"S\".\"P\" is\r\n  -- \u{FFFD}\u{FFFD} \u{FFFD}\r\n  new_line;\r\n  -- \u{FFFD} \u{FFFD}\u{FFFD}\r\n  A  := 'пїЅпїЅ'; -- \u{FFFD}\r\n  -- \u{FFFD} другое\r\nend;";
        let (f, n) = fill(src, whole);
        assert_eq!(n, 5);
        assert_eq!(f, "CREATE OR REPLACE PROCEDURE \"S\".\"P\" is\r\n  -- Первый шаг\r\n  new_line;\r\n  -- Второй шаг\r\n  A  := 'Привет'; -- \u{FFFD}\r\n  -- \u{FFFD} другое\r\nend;");
        assert_eq!(fill("-- Привет", whole), ("-- Привет".to_string(), 0));
    }
}
