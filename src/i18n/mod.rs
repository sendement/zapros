//! The interface's languages: Russian and English written in the code
//! (`t("рус", "eng")`), the others through a table per language keyed by
//! the English (English where it lacks a text). By the setting or the
//! system's language.

mod de;
mod es;
mod fr;
mod hi;
mod ja;
mod kk;
mod ko;
mod pl;
mod uk;
mod uz;
mod zh;

use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// (code, own name, name in English, table).
pub const LANGUAGES: &[(&str, &str, &str, &[(&str, &str)])] = &[
    ("ru", "Русский", "Russian", &[]),
    ("en", "English", "English", &[]),
    ("uk", "Українська", "Ukrainian", uk::T),
    ("de", "Deutsch", "German", de::T),
    ("es", "Español", "Spanish", es::T),
    ("fr", "Français", "French", fr::T),
    ("pl", "Polski", "Polish", pl::T),
    ("kk", "Қазақша", "Kazakh", kk::T),
    ("uz", "Ózbekça", "Uzbek (Latin script)", uz::T),
    ("hi", "हिन्दी", "Hindi", hi::T),
    ("zh", "中文", "Chinese (Simplified)", zh::T),
    ("ja", "日本語", "Japanese", ja::T),
    ("ko", "한국어", "Korean", ko::T),
];

const RU: usize = 0;
const EN: usize = 1;

static CURRENT: AtomicUsize = AtomicUsize::new(RU);

fn tables() -> &'static Vec<HashMap<&'static str, &'static str>> {
    static T: OnceLock<Vec<HashMap<&'static str, &'static str>>> = OnceLock::new();
    T.get_or_init(|| LANGUAGES.iter().map(|l| l.3.iter().copied().collect()).collect())
}

/// The language the system's variables name; Russian when none's set,
/// English when it's none of ours.
pub fn detect() -> usize {
    for var in ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"] {
        let Ok(v) = std::env::var(var) else { continue };
        for item in v.split(':') {
            let code = item.split(['.', '@', '_', '-']).next().unwrap_or("").to_lowercase();
            if code.is_empty() || code == "c" || code == "posix" {
                continue;
            }
            return LANGUAGES.iter().position(|l| l.0 == code).unwrap_or(EN);
        }
    }
    RU
}

// (Tests: each its own language, on its own thread — one switching to
// English doesn't reach those running beside it.)
#[cfg(test)]
thread_local! {
    static HERE: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn store(i: usize) {
    #[cfg(test)]
    HERE.with(|h| h.set(Some(i)));
    #[cfg(not(test))]
    CURRENT.store(i, Ordering::Relaxed);
}

fn now() -> usize {
    #[cfg(test)]
    if let Some(i) = HERE.with(|h| h.get()) {
        return i;
    }
    CURRENT.load(Ordering::Relaxed)
}

/// The language with this code; None (or one not here): the system's.
pub fn set(code: Option<&str>) {
    store(code.and_then(|c| LANGUAGES.iter().position(|l| l.0 == c)).unwrap_or_else(detect));
}

#[cfg(test)]
pub fn set_ru(ru: bool) {
    store(if ru { RU } else { EN });
}

pub fn is_ru() -> bool {
    now() == RU
}

/// The code of the language in use.
pub fn current() -> &'static str {
    LANGUAGES[now()].0
}

/// Its name in English (for the assistant: "answer in …").
pub fn english_name() -> &'static str {
    LANGUAGES[now()].2
}

/// `t` for texts made at run time (or not 'static).
pub fn t_any<'a>(ru: &'a str, en: &'a str) -> &'a str {
    match now() {
        RU => ru,
        EN => en,
        i => tables()[i].get(en).copied().unwrap_or(en),
    }
}

/// The text in the language in use.
pub fn t(ru: &'static str, en: &'static str) -> &'static str {
    keys(match now() {
        RU => ru,
        EN => en,
        i => tables()[i].get(en).copied().unwrap_or(en),
    })
}

/// Keys as the system writes them: on macOS "Ctrl+Shift+F" → "⌘⇧F"
/// (Ctrl there is ⌘, as the keys themselves take it); elsewhere as is.
#[cfg(not(target_os = "macos"))]
pub fn keys(s: &'static str) -> &'static str {
    s
}

#[cfg(target_os = "macos")]
pub fn keys(s: &'static str) -> &'static str {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    if !s.contains("Ctrl+") && !s.contains("Alt+") && !s.contains("Shift+") {
        return s;
    }
    // (The texts are the program's own, a fixed few: each made once.)
    static DONE: OnceLock<Mutex<HashMap<usize, &'static str>>> = OnceLock::new();
    let mut m = DONE.get_or_init(Default::default).lock().unwrap();
    m.entry(s.as_ptr() as usize ^ s.len()).or_insert_with(|| Box::leak(mac_keys(s).into_boxed_str()))
}

/// "Ctrl+Alt+Shift+X" → "⌘⌥⇧X" ("Shift+Tab" alone too).
pub fn mac_keys(s: &str) -> String {
    s.replace("Ctrl+", "⌘").replace("Alt+", "⌥").replace("Shift+", "⇧")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The program's own sources, the tables left out.
    fn sources() -> String {
        fn walk(dir: &std::path::Path, out: &mut String) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    if !p.ends_with("i18n") {
                        walk(&p, out);
                    }
                } else if p.extension().is_some_and(|x| x == "rs") {
                    out.push_str(&std::fs::read_to_string(&p).unwrap());
                }
            }
        }
        let mut s = String::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut s);
        s
    }

    #[test]
    fn every_key_is_an_english_text_of_the_program() {
        let src = sources();
        // (The tables share their keys: tables_cover_the_same_texts.)
        for (code, _, _, table) in &LANGUAGES[2..3] {
            assert!(!table.is_empty(), "{code}: empty");
            let stale: Vec<_> = table.iter().map(|(k, _)| *k).filter(|k| !src.contains(&format!("{k:?}"))).collect();
            assert!(stale.is_empty(), "{code}: keys not in the code: {stale:?}");
        }
    }

    #[test]
    fn placeholders_and_edges_kept() {
        for (code, _, _, table) in &LANGUAGES[2..] {
            for (en, tr) in table.iter() {
                assert!(!tr.is_empty(), "{code}: {en:?} empty");
                for mark in ["{}", "\n", "%n"] {
                    assert_eq!(en.matches(mark).count(), tr.matches(mark).count(), "{code}: {mark:?} in {en:?} → {tr:?}");
                }
                assert_eq!(en.starts_with(' '), tr.starts_with(' '), "{code}: leading space {en:?} → {tr:?}");
                assert_eq!(en.ends_with(' '), tr.ends_with(' '), "{code}: trailing space {en:?} → {tr:?}");
            }
        }
    }

    #[test]
    fn tables_cover_the_same_texts() {
        let first: std::collections::BTreeSet<_> = LANGUAGES[2].3.iter().map(|(k, _)| *k).collect();
        for (code, _, _, table) in &LANGUAGES[3..] {
            let these: std::collections::BTreeSet<_> = table.iter().map(|(k, _)| *k).collect();
            assert_eq!(these.len(), table.len(), "{code}: a key twice");
            assert_eq!(first, these, "{code}: other keys than {}", LANGUAGES[2].0);
        }
    }

    #[test]
    fn uzbek_in_the_new_alphabet() {
        let uz = LANGUAGES.iter().find(|l| l.0 == "uz").unwrap();
        assert_eq!(uz.1, "Ózbekça");
        // (Beside the tooltip that shows garbled text for an example.)
        for (en, tr) in uz.3.iter().filter(|(en, _)| !en.contains("РџСЂРёРІРµС‚")) {
            assert!(!tr.contains("o'") && !tr.contains("g'") && !tr.contains('ʻ'), "old letters: {en:?} → {tr:?}");
            assert!(!tr.chars().any(|c| ('\u{400}'..='\u{4ff}').contains(&c)), "Cyrillic: {en:?} → {tr:?}");
        }
    }

    #[test]
    fn languages_switch_and_fall_back() {
        set(Some("de"));
        assert_eq!(current(), "de");
        assert_eq!(t("Отмена", "Cancel"), "Abbrechen");
        assert_eq!(t("нет такого", "no such text anywhere"), "no such text anywhere");
        set(Some("ru"));
        assert_eq!(t("Отмена", "Cancel"), "Отмена");
        set_ru(false);
        assert_eq!(t("Отмена", "Cancel"), "Cancel");
    }
}
