//! Keyboard shortcuts: the commands that have them, their usual keys, and
//! the ones set in the settings instead. A key matches only with exactly
//! its modifiers (Ctrl+F is not Ctrl+Shift+F).

use std::collections::BTreeMap;

use egui::{Key, Modifiers};
use serde::{Deserialize, Serialize};

use crate::i18n::t;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Cmd {
    RunStatement,
    RunScript,
    Explain,
    Cancel,
    Commit,
    Rollback,
    Format,
    Save,
    Hints,
    Comment,
    BlockComment,
    Duplicate,
    MoveUp,
    MoveDown,
    Find,
    Outline,
    SidePanel,
    ShowSpec,
    ShowBody,
    NewTab,
    CloseTab,
    NextTab,
    PrevTab,
    Commands,
    NextArea,
    PrevArea,
    FocusTree,
    FocusResults,
    GotoLine,
    Settings,
    NextWorkspace,
    PrevWorkspace,
    NextCell,
    PrevCell,
    NewCell,
    ResultsMax,
    Menu,
    Compare,
    Ai,
    Rename,
    Quick,
    Grow,
    Shrink,
    NextSame,
    AllSame,
    DropSame,
    CaretUp,
    CaretDown,
    Snippets,
    Reopen,
    Kanban,
}

impl Cmd {
    pub const ALL: [Cmd; 51] = [
        Cmd::RunStatement,
        Cmd::RunScript,
        Cmd::Explain,
        Cmd::Cancel,
        Cmd::Commit,
        Cmd::Rollback,
        Cmd::Format,
        Cmd::Save,
        Cmd::Hints,
        Cmd::Comment,
        Cmd::BlockComment,
        Cmd::Duplicate,
        Cmd::MoveUp,
        Cmd::MoveDown,
        Cmd::Rename,
        Cmd::Quick,
        Cmd::Snippets,
        Cmd::Grow,
        Cmd::Shrink,
        Cmd::NextSame,
        Cmd::AllSame,
        Cmd::DropSame,
        Cmd::CaretUp,
        Cmd::CaretDown,
        Cmd::Find,
        Cmd::Outline,
        Cmd::SidePanel,
        Cmd::ShowSpec,
        Cmd::ShowBody,
        Cmd::NewTab,
        Cmd::CloseTab,
        Cmd::Reopen,
        Cmd::Kanban,
        Cmd::NextTab,
        Cmd::PrevTab,
        Cmd::Commands,
        Cmd::NextArea,
        Cmd::PrevArea,
        Cmd::FocusTree,
        Cmd::FocusResults,
        Cmd::GotoLine,
        Cmd::Settings,
        Cmd::NextWorkspace,
        Cmd::PrevWorkspace,
        Cmd::NextCell,
        Cmd::PrevCell,
        Cmd::NewCell,
        Cmd::ResultsMax,
        Cmd::Compare,
        Cmd::Ai,
        Cmd::Menu,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Cmd::RunStatement => t("Выполнить запрос под курсором", "Run the statement"),
            Cmd::RunScript => t("Выполнить скрипт", "Run the script"),
            Cmd::Explain => t("План запроса", "Explain plan"),
            Cmd::Cancel => t("Остановить", "Stop"),
            Cmd::Commit => t("Зафиксировать (commit)", "Commit"),
            Cmd::Rollback => t("Откатить (rollback)", "Roll back"),
            Cmd::Format => t("Форматировать", "Format"),
            Cmd::Save => t("Сохранить файл", "Save the file"),
            Cmd::Hints => t("Подсказки", "Hints"),
            Cmd::Comment => t("Закомментировать строки", "Comment the lines"),
            Cmd::BlockComment => t("Блочный комментарий /* */ (вложенные экранируются)", "Block comment /* */ (inner ones escaped)"),
            Cmd::Duplicate => t("Повторить строку", "Duplicate the line"),
            Cmd::MoveUp => t("Переместить строки вверх", "Move the lines up"),
            Cmd::MoveDown => t("Переместить строки вниз", "Move the lines down"),
            Cmd::Quick => t("Быстрые действия с запросом", "Quick actions on the query"),
            Cmd::Snippets => t("Сниппеты: выбрать и вставить", "Snippets: pick one to put in"),
            Cmd::Grow => t("Расширить выделение по смыслу", "Grow the selection by meaning"),
            Cmd::Shrink => t("Сузить выделение обратно", "Shrink the selection back"),
            Cmd::NextSame => t("Курсоры: добавить следующее такое же", "Carets: add the next of the same"),
            Cmd::AllSame => t("Курсоры: на все такие же", "Carets: on all of the same"),
            Cmd::DropSame => t("Курсоры: убрать последний", "Carets: drop the last one"),
            Cmd::CaretUp => t("Курсоры: добавить строкой выше", "Carets: add a line up"),
            Cmd::CaretDown => t("Курсоры: добавить строкой ниже", "Carets: add a line down"),
            Cmd::Rename => t("Переименовать имя под курсором", "Rename the name at the caret"),
            Cmd::Find => t("Поиск", "Find"),
            Cmd::Outline => t("Структура скрипта", "Script outline"),
            Cmd::SidePanel => t("Показать / скрыть боковую панель", "Show / hide the side panel"),
            Cmd::ShowSpec => t("Пакет: спецификация", "Package: specification"),
            Cmd::ShowBody => t("Пакет: тело", "Package: body"),
            Cmd::NewTab => t("Новая вкладка", "New tab"),
            Cmd::CloseTab => t("Закрыть вкладку", "Close the tab"),
            Cmd::Reopen => t("Вернуть закрытое из архива", "Bring back the last closed from the archive"),
            Cmd::Kanban => t("Канбан: вкладки карточками", "Kanban: the tabs as cards"),
            Cmd::NextTab => t("Следующая вкладка", "Next tab"),
            Cmd::PrevTab => t("Предыдущая вкладка", "Previous tab"),
            Cmd::Commands => t("Палитра команд", "Command palette"),
            Cmd::NextArea => t("Следующая область (редактор, дерево, результаты, структура)", "Next area (editor, tree, results, structure)"),
            Cmd::PrevArea => t("Предыдущая область", "Previous area"),
            Cmd::FocusTree => t("К дереву объектов", "To the object tree"),
            Cmd::FocusResults => t("К результатам", "To the results"),
            Cmd::GotoLine => t("Перейти к строке", "Go to line"),
            Cmd::Settings => t("Настройки", "Settings"),
            Cmd::NextWorkspace => t("Следующее пространство", "Next workspace"),
            Cmd::PrevWorkspace => t("Предыдущее пространство", "Previous workspace"),
            Cmd::NextCell => t("Блокнот: следующий блок", "Notebook: next cell"),
            Cmd::PrevCell => t("Блокнот: предыдущий блок", "Notebook: previous cell"),
            Cmd::NewCell => t("Блокнот: новый SQL-блок ниже", "Notebook: new SQL cell below"),
            Cmd::ResultsMax => t("Результаты во всю высоту / обратно", "Results full height / back"),
            Cmd::Compare => t("Сравнение запросов: текст, планы, данные", "Compare queries: text, plans, data"),
            Cmd::Menu => t("Меню строки дерева или ячейки результата", "The tree row's or result cell's menu"),
            Cmd::Ai => t("ИИ: панель чата (в редакторе — выделенный код в чат)", "AI: the chat panel (in the editor: the picked code to the chat)"),
        }
    }

    /// Where it's listed.
    pub fn group(self) -> &'static str {
        match self {
            Cmd::RunStatement | Cmd::RunScript | Cmd::Explain | Cmd::Cancel | Cmd::Commit | Cmd::Rollback => t("Выполнение", "Running"),
            Cmd::Format | Cmd::Save | Cmd::Hints | Cmd::Comment | Cmd::BlockComment | Cmd::Duplicate | Cmd::MoveUp | Cmd::MoveDown | Cmd::Rename | Cmd::Quick | Cmd::Snippets | Cmd::Grow | Cmd::Shrink | Cmd::NextSame | Cmd::AllSame | Cmd::DropSame | Cmd::CaretUp | Cmd::CaretDown | Cmd::Find | Cmd::GotoLine => t("Редактор", "Editor"),
            Cmd::NextCell | Cmd::PrevCell | Cmd::NewCell => t("Блокнот", "Notebook"),
            Cmd::Commands | Cmd::NextArea | Cmd::PrevArea | Cmd::FocusTree | Cmd::FocusResults | Cmd::Menu => t("Навигация", "Navigation"),
            _ => t("Окно и вкладки", "Window and tabs"),
        }
    }

    /// Its usual keys.
    pub fn defaults(self) -> Vec<Chord> {
        let c = |k| Chord::new(Modifiers::COMMAND, k);
        let cs = |k| Chord::new(Modifiers::COMMAND | Modifiers::SHIFT, k);
        let ca = |k| Chord::new(Modifiers::COMMAND | Modifiers::ALT, k);
        let n = |k| Chord::new(Modifiers::NONE, k);
        match self {
            Cmd::RunStatement => vec![c(Key::Enter)],
            Cmd::RunScript => vec![cs(Key::Enter), n(Key::F5)],
            Cmd::Explain => vec![c(Key::E), n(Key::F7)],
            Cmd::Cancel => vec![Chord::new(Modifiers::SHIFT, Key::Escape)],
            Cmd::Commit => vec![ca(Key::Enter)],
            Cmd::Rollback => vec![ca(Key::Backspace)],
            Cmd::Format => vec![cs(Key::F), Chord::new(Modifiers::ALT | Modifiers::SHIFT, Key::F)],
            Cmd::Save => vec![c(Key::S)],
            Cmd::Hints => vec![c(Key::Space)],
            Cmd::Comment => vec![c(Key::Slash)],
            Cmd::BlockComment => vec![Chord::new(Modifiers::ALT | Modifiers::SHIFT, Key::A), cs(Key::Slash)],
            Cmd::Duplicate => vec![c(Key::D)],
            Cmd::MoveUp => vec![Chord::new(Modifiers::ALT | Modifiers::SHIFT, Key::ArrowUp)],
            Cmd::MoveDown => vec![Chord::new(Modifiers::ALT | Modifiers::SHIFT, Key::ArrowDown)],
            Cmd::Find => vec![c(Key::F)],
            Cmd::Outline => vec![cs(Key::O)],
            Cmd::SidePanel => vec![c(Key::B)],
            Cmd::ShowSpec => vec![Chord::new(Modifiers::ALT, Key::Num1)],
            Cmd::ShowBody => vec![Chord::new(Modifiers::ALT, Key::Num2)],
            Cmd::NewTab => vec![c(Key::T), c(Key::N)],
            Cmd::CloseTab => vec![c(Key::W)],
            Cmd::Reopen => vec![cs(Key::T)],
            Cmd::Kanban => vec![cs(Key::K)],
            Cmd::NextTab => vec![c(Key::Tab), c(Key::PageDown)],
            Cmd::PrevTab => vec![cs(Key::Tab), c(Key::PageUp)],
            Cmd::Commands => vec![cs(Key::P), n(Key::F1)],
            Cmd::NextArea => vec![n(Key::F6)],
            Cmd::PrevArea => vec![Chord::new(Modifiers::SHIFT, Key::F6)],
            Cmd::FocusTree => vec![cs(Key::E)],
            Cmd::FocusResults => vec![cs(Key::R)],
            Cmd::GotoLine => vec![c(Key::G)],
            Cmd::Settings => vec![c(Key::Comma)],
            Cmd::NextWorkspace => vec![cs(Key::PageDown)],
            Cmd::PrevWorkspace => vec![cs(Key::PageUp)],
            Cmd::NextCell => vec![Chord::new(Modifiers::ALT, Key::ArrowDown)],
            Cmd::PrevCell => vec![Chord::new(Modifiers::ALT, Key::ArrowUp)],
            Cmd::NewCell => vec![Chord::new(Modifiers::ALT, Key::Enter)],
            Cmd::ResultsMax => vec![cs(Key::M)],
            Cmd::Compare => vec![cs(Key::D)],
            Cmd::Menu => vec![Chord::new(Modifiers::SHIFT, Key::F10)],
            Cmd::Ai => vec![cs(Key::I)],
            Cmd::Rename => vec![n(Key::F2)],
            Cmd::Quick => vec![c(Key::Period)],
            Cmd::Snippets => vec![c(Key::J)],
            // (On a Mac ⌥⇧ with an arrow picks words.)
            Cmd::Grow if cfg!(target_os = "macos") => vec![Chord::new(Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT, Key::ArrowRight)],
            Cmd::Shrink if cfg!(target_os = "macos") => vec![Chord::new(Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT, Key::ArrowLeft)],
            Cmd::Grow => vec![Chord::new(Modifiers::ALT | Modifiers::SHIFT, Key::ArrowRight)],
            Cmd::Shrink => vec![Chord::new(Modifiers::ALT | Modifiers::SHIFT, Key::ArrowLeft)],
            Cmd::NextSame => vec![Chord::new(Modifiers::ALT, Key::J)],
            Cmd::AllSame => vec![Chord::new(Modifiers::COMMAND | Modifiers::ALT | Modifiers::SHIFT, Key::J)],
            Cmd::DropSame => vec![Chord::new(Modifiers::ALT | Modifiers::SHIFT, Key::J)],
            Cmd::CaretUp => vec![ca(Key::ArrowUp)],
            Cmd::CaretDown => vec![ca(Key::ArrowDown)],
        }
    }
}

/// A key with its modifiers.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Chord {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    /// egui's name of the key ("Enter", "F5", "A").
    pub key: String,
}

impl Chord {
    pub fn new(m: Modifiers, k: Key) -> Self {
        Chord { ctrl: m.command || m.ctrl, shift: m.shift, alt: m.alt, key: k.name().to_string() }
    }

    pub fn key(&self) -> Option<Key> {
        Key::from_name(&self.key)
    }

    /// The key's press, as if made.
    pub fn press(&self) -> Option<egui::Event> {
        let modifiers = Modifiers { ctrl: self.ctrl, command: self.ctrl, shift: self.shift, alt: self.alt, ..Modifiers::NONE };
        Some(egui::Event::Key { key: self.key()?, physical_key: None, pressed: true, repeat: false, modifiers })
    }

    fn fits(&self, k: Key, m: Modifiers) -> bool {
        Some(k) == self.key() && (m.command || m.ctrl) == self.ctrl && m.shift == self.shift && m.alt == self.alt
    }

    pub fn label(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s += "Ctrl+";
        }
        if self.alt {
            s += "Alt+";
        }
        if self.shift {
            s += "Shift+";
        }
        s += &self.key().map_or_else(|| self.key.clone(), |k| k.symbol_or_name().to_string());
        if cfg!(target_os = "macos") { crate::i18n::mac_keys(&s) } else { s }
    }
}

/// The keys set in the settings (a command not in it: its usual ones).
pub type Keymap = BTreeMap<Cmd, Vec<Chord>>;

pub fn chords(map: &Keymap, c: Cmd) -> Vec<Chord> {
    map.get(&c).cloned().unwrap_or_else(|| c.defaults())
}

/// Pressed (one of its keys, exactly): the key press is taken.
pub fn take(i: &mut egui::InputState, map: &Keymap, c: Cmd) -> bool {
    let ch = chords(map, c);
    let at = i.events.iter().position(|e| matches!(e, egui::Event::Key { key, pressed: true, modifiers, .. } if ch.iter().any(|x| x.fits(*key, *modifiers))));
    let Some(k) = at else { return false };
    let e = i.events.remove(k);
    // With Alt (no Ctrl) the system types the letter too: it goes with it.
    if let egui::Event::Key { modifiers, .. } = e {
        if modifiers.alt && !modifiers.ctrl && !modifiers.command && matches!(i.events.get(k), Some(egui::Event::Text(_))) {
            i.events.remove(k);
        }
    }
    true
}

/// Its keys as shown ("Ctrl+Enter / F5"; "" — none).
pub fn label(map: &Keymap, c: Cmd) -> String {
    chords(map, c).iter().map(Chord::label).collect::<Vec<_>>().join(" / ")
}

/// Another command with this key.
pub fn taken_by(map: &Keymap, ch: &Chord, but: Cmd) -> Option<Cmd> {
    Cmd::ALL.into_iter().find(|&c| c != but && chords(map, c).contains(ch))
}

/// A key pressed (not a modifier alone) as a chord.
pub fn pressed(i: &egui::InputState) -> Option<Chord> {
    i.events.iter().find_map(|e| match e {
        egui::Event::Key { key, pressed: true, modifiers, .. } => Some(Chord::new(*modifiers, *key)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No two commands on one key.
    #[test]
    fn usual_keys_apart() {
        let map = Keymap::new();
        for c in Cmd::ALL {
            for ch in c.defaults() {
                assert_eq!(taken_by(&map, &ch, c), None, "{c:?}: {}", ch.label());
            }
        }
    }

    #[test]
    fn exact_keys() {
        let mut map = Keymap::new();
        let ctrl_f = Chord::new(Modifiers::COMMAND, Key::F);
        assert!(ctrl_f.fits(Key::F, Modifiers::CTRL | Modifiers::COMMAND));
        assert!(!ctrl_f.fits(Key::F, Modifiers::CTRL | Modifiers::COMMAND | Modifiers::SHIFT));
        assert_eq!(label(&map, Cmd::RunScript), if cfg!(target_os = "macos") { "⌘⇧Enter / F5" } else { "Ctrl+Shift+Enter / F5" });
        map.insert(Cmd::RunScript, vec![Chord::new(Modifiers::NONE, Key::F9)]);
        assert_eq!(label(&map, Cmd::RunScript), "F9");
        assert_eq!(taken_by(&map, &ctrl_f, Cmd::Format), Some(Cmd::Find));
        // Kept as names: any keyboard's.
        let j = serde_json::to_string(&map).unwrap();
        assert_eq!(serde_json::from_str::<Keymap>(&j).unwrap(), map);
    }
}
