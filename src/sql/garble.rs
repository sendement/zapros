//! Text read in the wrong encoding ("РџСЂРёРІРµС‚" for «Привет»: a UTF-8
//! file taken for Windows-1251 when it was loaded): found and read back.
//! The bytes are all still there, so each garbled stretch is turned back
//! into them by the encoding it was wrongly read with, and they're read
//! again by the right one. Letters lost on the way (shown as �) can't come
//! back: those are only pointed at.

use std::ops::Range;

use encoding_rs::{Encoding, IBM866, UTF_8, WINDOWS_1251, WINDOWS_1252};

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
        let g = if run.contains('\u{FFFD}') {
            Some(Garble { range: a..b, fixed: None, how: ("", "") })
        } else {
            read_back(src, a..b).map(|(fixed, how)| Garble { range: a..b, fixed: Some(fixed), how })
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
            if wrong == WINDOWS_1251 {
                bytes = mend_i(&bytes);
            }
            let Ok(s) = std::str::from_utf8(&bytes) else { continue };
            // One sign out of a pair of letters can be chance ("Ті" of
            // Ukrainian is a valid "ҳ"): one only when it's a usual one.
            let wide: Vec<char> = s.chars().filter(|c| !c.is_ascii()).collect();
            let usual = |c: char| ('\u{410}'..='\u{44F}').contains(&c) || matches!(c, 'ё' | 'Ё' | '«' | '»' | '—' | '–' | '№' | '…' | '“' | '”');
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
pub fn says(g: &Garble) -> String {
    use crate::i18n::t;
    match &g.fixed {
        Some(f) => {
            let short: String = if f.chars().count() > 60 { f.chars().take(60).chain(['…']).collect() } else { f.clone() };
            let how = t("{} прочитан как {}", "{} read as {}").replacen("{}", g.how.0, 1).replacen("{}", g.how.1, 1);
            format!("{} ({how}): «{short}». {}", t("Текст в неверной кодировке", "Text in the wrong encoding"), t("Вернуть: быстрые действия (Ctrl+.) или «Ещё» → «Восстановить кодировку»", "To read it back: quick actions (Ctrl+.) or More → Fix the encoding"))
        }
        None => t("Буквы потеряны при смене кодировки (�): вернуть их нельзя, только залить текст заново из исходника", "Letters lost in an encoding change (�): they can't be brought back, only loaded again from the source").to_string(),
    }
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
}
