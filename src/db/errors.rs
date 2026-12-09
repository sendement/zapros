//! A database's error in plain words: what's wrong ("no column «totl»"),
//! the name it's about (to be underlined where it is in the code), a
//! guess at what was meant, and the error's code — the server's whole
//! text kept for whoever wants it.

use std::ops::Range;

use crate::i18n::t;
use crate::sql::Dialect;
use crate::sql::lex::{self, Tk, Tok};

/// What a name in an error is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Thing {
    Column,
    Table,
    Function,
    /// A value in the code (a string that's not a number, a date…).
    Value,
    /// Something else (a keyword, a schema, a constraint…).
    Other,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plain {
    /// "42703", "ORA-00904", "47 UNKNOWN_IDENTIFIER".
    pub code: Option<String>,
    /// What's wrong, in a sentence.
    pub text: String,
    /// The name (or value) it's about, as the server wrote it.
    pub name: Option<(String, Thing)>,
    /// What was meant, maybe (said in the sentence itself).
    pub meant: Vec<String>,
    /// What else to know or do.
    pub hint: Option<String>,
    /// A name the database doesn't know (a column, a table, a function):
    /// the code around it says which and what was meant.
    pub unknown: bool,
    /// The statement ends too early.
    pub at_end: bool,
    /// One of the errors made plain (else the server's text as it is).
    pub known: bool,
    /// A cluster's server it came from (a shard, a replica): "ch-2:9000".
    pub host: Option<String>,
    /// A table each shard was to JOIN by itself (no GLOBAL) and lacks: its
    /// name, for that JOIN to be lit.
    pub join_of: Option<String>,
}

impl Plain {
    /// The sentence with what was meant: "No column «totl» — maybe «total»?"
    pub fn sentence(&self) -> String {
        if self.meant.is_empty() {
            return self.text.clone();
        }
        let list = self.meant.iter().map(|n| format!("«{n}»")).collect::<Vec<_>>().join(", ");
        format!("{} — {} {list}?", self.text, t("может быть,", "maybe"))
    }
}

/// The server's text made plain.
pub fn explain(raw: &str, d: Dialect) -> Plain {
    let raw = raw.trim();
    let p = match d {
        Dialect::Postgres => pg(raw),
        Dialect::Oracle => ora(raw),
        Dialect::ClickHouse => ch(raw),
        Dialect::Sqlite => lite(raw),
        Dialect::MySql => my(raw),
        Dialect::Generic => None,
    }
    .or_else(|| {
        // Another database's style (Generic tabs): try each.
        if raw.contains("ORA-") || raw.contains("PLS-") {
            ora(raw)
        } else if raw.starts_with("Code: ") {
            ch(raw)
        } else if raw.starts_with("ERROR ") {
            my(raw)
        } else {
            None
        }
    });
    let mut p = p.unwrap_or_else(|| Plain { text: first_line(raw), ..Default::default() });
    // Not one made plain: the server's own words, as they are (no guess).
    if !p.known {
        p.text = first_line(raw);
        p.hint = None;
        p.name = None;
        p.meant.clear();
        return p;
    }
    if p.text.is_empty() {
        p.text = first_line(raw);
    }
    // (A cluster's server's names aren't this one's: not looked up here.)
    let unknown = if p.host.is_some() { &[][..] } else { &["42703", "42P01", "42883", "ORA-00904", "ORA-00942", "UNKNOWN_IDENTIFIER", "UNKNOWN_EXPRESSION_IDENTIFIER", "UNKNOWN_TABLE", "UNKNOWN_FUNCTION", "ERROR 1054", "ERROR 1146", "ERROR 1305", "ERROR 1630"][..] };
    if p.code.as_deref().is_some_and(|c| unknown.iter().any(|u| c == *u || c.ends_with(&format!(" {u}")))) {
        p.unknown = true;
    }
    p
}

fn first_line(s: &str) -> String {
    s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string()
}

/// The first name quoted any way: "x", `x`, 'x', «x».
fn quoted(s: &str) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for (o, c) in [('"', '"'), ('`', '`'), ('\'', '\''), ('«', '»')] {
        if let Some(a) = s.find(o) {
            let from = a + o.len_utf8();
            if let Some(b) = s[from..].find(c) {
                if best.as_ref().is_none_or(|(x, _)| a < *x) {
                    best = Some((a, s[from..from + b].to_string()));
                }
            }
        }
    }
    best.map(|b| b.1).filter(|n| !n.is_empty())
}

/// "\"S\".\"T\"" or "S.T" → "T".
fn last_part(n: &str) -> String {
    n.rsplit('.').next().unwrap_or(n).trim_matches('"').to_string()
}

fn msg(ru: &str, en: &str, name: &str) -> String {
    t_owned(ru, en).replace("{}", name)
}

/// The sentence without its name (the server named none).
fn bare(ru: &str, en: &str) -> String {
    let s = t_owned(ru, en).replace(" «{}»", "").replace("«{}» ", "").replace("«{}»", "");
    s.trim_end_matches(':').trim().to_string()
}

fn t_owned(ru: &str, en: &str) -> String {
    if crate::i18n::is_ru() { ru.to_string() } else { en.to_string() }
}

// ---------------------------------------------------------------- PostgreSQL

fn pg(raw: &str) -> Option<Plain> {
    let (code, rest) = raw.split_once(": ")?;
    if code.len() != 5 || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut lines = rest.lines();
    let head = lines.next().unwrap_or("").trim();
    let detail: Vec<&str> = lines.filter(|l| !l.starts_with("HINT: ")).collect();
    let server_hint = rest.lines().find_map(|l| l.strip_prefix("HINT: "));
    let q = quoted(head);
    let mut p = Plain { code: Some(code.into()), ..Default::default() };
    // "Perhaps you meant … "zz.total"" → total.
    let meant = server_hint.and_then(quoted).map(|n| last_part(&n));
    let named = |p: &mut Plain, ru: &str, en: &str, thing: Thing, n: Option<String>| {
        if let Some(n) = n {
            p.text = msg(ru, en, &n);
            p.name = Some((n, thing));
        } else {
            p.text = bare(ru, en);
        }
    };
    match code {
        "42703" => {
            // column "x" does not exist / column z.x does not exist
            let n = q.clone().or_else(|| head.split_whitespace().find(|w| w.contains('.')).map(str::to_string));
            named(&mut p, "Нет такого поля «{}»", "No column «{}»", Thing::Column, n);
            p.meant = meant.into_iter().collect();
        }
        "42P01" => named(&mut p, "Нет такой таблицы «{}»", "No table «{}»", Thing::Table, q),
        "42883" => {
            // function lenght(text) does not exist; operator does not exist: …
            let f = head.split_whitespace().find(|w| w.contains('(')).map(|w| w.split('(').next().unwrap_or(w).to_string());
            if head.contains('(') && f.as_ref().is_some_and(|f| !f.is_empty()) {
                named(&mut p, "Нет такой функции «{}» (или для таких типов аргументов)", "No function «{}» (or none for such argument types)", Thing::Function, f);
                p.hint = Some(t("Проверьте имя и типы аргументов — может понадобиться приведение типа (x::int)", "Check the name and the argument types — a cast (x::int) may be needed").into());
            } else {
                p.text = format!("{} {}", t("Нет такого оператора для этих типов:", "No such operator for these types:"), head);
                p.hint = Some(t("Может понадобиться приведение типа (x::int)", "A cast (x::int) may be needed").into());
            }
        }
        // (In the server's language: "INSERT has more target columns than
        // expressions", "INSERT содержит больше целевых столбцов, чем выражений".)
        "42601" if head.starts_with("INSERT ") && (head.contains(" more ") || head.contains(" больше ")) => {
            p.text = if head.contains("more target columns") || head.contains("больше целевых") { t("Значений меньше, чем колонок, в которые их вставляют", "Fewer values than the columns they go into").into() } else { t("Значений больше, чем колонок, в которые их вставляют", "More values than the columns they go into").into() };
        }
        "42601" => {
            if let Some(n) = q {
                named(&mut p, "Синтаксическая ошибка у «{}»", "Syntax error at «{}»", Thing::Other, Some(n));
            } else if head.contains("конце") || head.contains("end of input") {
                p.text = t("Запрос оборвался: после этого места чего-то не хватает", "The statement ends too early: something's missing after this").into();
                p.at_end = true;
            } else {
                p.text = head.into();
            }
        }
        "42702" => {
            named(&mut p, "Неоднозначное поле «{}»: оно есть в нескольких таблицах", "Ambiguous column «{}»: more than one table has it", Thing::Column, q);
            p.hint = Some(t("Укажите таблицу: t.поле", "Say which table: t.column").into());
        }
        "42803" if head.contains("not allowed in") || head.contains("нельзя применять") => {
            p.text = t("Агрегатная функция здесь не к месту", "An aggregate function doesn't belong here").into();
        }
        "42803" => {
            let n = q.map(|n| last_part(&n));
            named(&mut p, "Поле «{}» должно быть в GROUP BY или внутри агрегатной функции", "Column «{}» must be in GROUP BY or inside an aggregate", Thing::Column, n);
            p.hint = Some(t("Добавьте его в GROUP BY или оберните: max(…), count(…), sum(…)", "Add it to GROUP BY or wrap it: max(…), count(…), sum(…)").into());
        }
        "42P07" | "42710" | "42723" => named(&mut p, "«{}» уже существует", "«{}» already exists", Thing::Other, q),
        "3F000" => named(&mut p, "Нет такой схемы «{}»", "No schema «{}»", Thing::Other, q),
        "3D000" => named(&mut p, "Нет такой базы данных «{}»", "No database «{}»", Thing::Other, q),
        "42704" => named(&mut p, "Нет такого объекта «{}»", "No object «{}»", Thing::Other, q),
        "23505" => {
            // Key "(id)=(1)" already exists.
            let key = detail.iter().find_map(|l| key_value(l));
            p.text = match &key {
                Some((c, v)) => format!("{} {c} = {v}", t("Такое значение уже есть (должно быть уникальным):", "This value already exists (must be unique):")),
                None => t("Повтор значения, которое должно быть уникальным", "A value that must be unique is repeated").into(),
            };
            if let Some(c) = q {
                p.hint = Some(format!("{} {c}", t("Ограничение:", "Constraint:")));
            }
        }
        "23502" => named(&mut p, "Поле «{}» не может быть пустым (NULL)", "Column «{}» can't be empty (NULL)", Thing::Column, q),
        "23503" => {
            let key = detail.iter().find_map(|l| key_value(l));
            let still = head.contains("update or delete") || head.contains("UPDATE или DELETE") || detail.iter().any(|l| l.contains("referenced") || l.contains("ссылки"));
            p.text = match (still, &key) {
                (true, Some((c, v))) => format!("{} {c} = {v}", t("На эту запись ссылаются другие таблицы:", "Other tables refer to this row:")),
                (true, None) => t("На эту запись ссылаются другие таблицы", "Other tables refer to this row").into(),
                (false, Some((c, v))) => format!("{} {c} = {v}", t("Нет связанной записи в родительской таблице:", "No such row in the parent table:")),
                (false, None) => t("Нет связанной записи в родительской таблице", "No such row in the parent table").into(),
            };
        }
        "23514" => named(&mut p, "Значение не проходит проверку «{}»", "The value fails check «{}»", Thing::Other, q.or_else(|| quoted(head))),
        "22P02" | "22007" | "22008" => {
            named(&mut p, "Значение «{}» не подходит по типу", "Value «{}» doesn't fit the type", Thing::Value, q);
            if let Some(ty) = head.split("type ").nth(1).or_else(|| head.split("типа ").nth(1)).and_then(|s| s.split(':').next()) {
                p.text = format!("{} ({ty})", p.text);
            }
        }
        "22001" => p.text = t("Значение слишком длинное для поля", "The value is too long for the column").into(),
        "22003" => p.text = t("Число вне допустимого диапазона типа", "The number is out of the type's range").into(),
        "22012" => p.text = t("Деление на ноль", "Division by zero").into(),
        "42804" => p.text = format!("{} {head}", t("Не тот тип данных:", "Wrong data type:")),
        "42501" => p.text = format!("{} {head}", t("Нет прав:", "No permission:")),
        "25P02" => {
            p.text = t("Транзакция прервана предыдущей ошибкой", "The transaction is aborted by an earlier error").into();
            p.hint = Some(t("Сделайте ROLLBACK (кнопка «Откатить»)", "ROLLBACK it (the Roll back button)").into());
        }
        "25006" => p.text = t("Транзакция только для чтения: изменять нельзя", "Read-only transaction: no changes allowed").into(),
        "57014" => p.text = t("Запрос отменён", "The statement was cancelled").into(),
        "40P01" => {
            p.text = t("Взаимная блокировка (deadlock): запрос прерван", "Deadlock: the statement was stopped").into();
            p.hint = Some(t("Повторите его", "Run it again").into());
        }
        "55P03" => p.text = t("Строка или таблица заблокирована другим сеансом", "A row or table is locked by another session").into(),
        "28P01" | "28000" => p.text = t("Неверный логин или пароль", "Wrong user name or password").into(),
        _ => {}
    }
    p.known = !p.text.is_empty();
    if p.text.is_empty() {
        p.text = head.to_string();
        if p.hint.is_none() {
            p.hint = server_hint.map(str::to_string);
        }
    }
    Some(p)
}

/// `Key "(id)=(1)" already exists.` → ("id", "1").
fn key_value(l: &str) -> Option<(String, String)> {
    let a = l.find('(')?;
    let rest = &l[a + 1..];
    let (c, rest) = rest.split_once(")=(")?;
    let v = rest.rsplit_once(')')?.0;
    Some((c.to_string(), v.to_string()))
}

// --------------------------------------------------------------------- Oracle

fn ora(raw: &str) -> Option<Plain> {
    let s = raw.strip_prefix("OCI Error: ").unwrap_or(raw);
    let s = s.strip_prefix("DPI Error: ").unwrap_or(s);
    let lines: Vec<&str> = s.lines().filter(|l| !l.starts_with("Help: ")).collect();
    let first = lines.iter().find(|l| l.starts_with("ORA-") || l.starts_with("PLS-") || l.starts_with("DPI-"))?;
    let (code, head) = first.split_once(": ").unwrap_or((first, ""));
    let head = head.trim();
    let q = quoted(head);
    let mut p = Plain { code: Some(code.into()), ..Default::default() };
    let named = |p: &mut Plain, ru: &str, en: &str, thing: Thing, n: Option<String>| {
        if let Some(n) = n {
            p.text = msg(ru, en, &n);
            p.name = Some((n, thing));
        } else {
            p.text = bare(ru, en);
        }
    };
    match code {
        "ORA-00904" => {
            // "Z"."TOTL": invalid identifier
            let full = head.split(": ").next().unwrap_or(head).replace('"', "");
            let n = (!full.is_empty()).then(|| last_part(&full));
            named(&mut p, "Нет такого поля «{}»", "No column «{}»", Thing::Column, n);
            p.hint = Some(t("Или нет такой функции, или поле не той таблицы — проверьте имя", "Or no such function, or the column's from another table — check the name").into());
        }
        "ORA-00942" => {
            // table or view "S"."T" does not exist (older: no name)
            let n = head.contains('"').then(|| last_part(&head.split_whitespace().find(|w| w.contains('"')).unwrap_or("").replace('"', "")));
            if n.is_some() {
                named(&mut p, "Нет таблицы или представления «{}»", "No table or view «{}»", Thing::Table, n);
            } else {
                p.text = t("Нет такой таблицы или представления", "No such table or view").into();
            }
            p.hint = Some(t("Или к ней нет доступа: проверьте схему и права", "Or there's no access to it: check the schema and grants").into());
        }
        "ORA-00947" => p.text = t("Значений меньше, чем колонок, в которые их вставляют", "Fewer values than the columns they go into").into(),
        "ORA-00913" => p.text = t("Значений больше, чем колонок, в которые их вставляют", "More values than the columns they go into").into(),
        "ORA-00936" => p.text = t("Не хватает выражения (поля, значения…) в этом месте", "An expression (a column, a value…) is missing here").into(),
        "ORA-00933" => p.text = t("Команда SQL не закончена как надо: лишнее в этом месте", "The SQL command isn't properly ended: something extra here").into(),
        "ORA-00923" => p.text = t("Ожидалось FROM в этом месте", "FROM expected here").into(),
        "ORA-00905" => p.text = t("Не хватает ключевого слова", "A keyword is missing").into(),
        "ORA-00906" => p.text = t("Не хватает открывающей скобки", "An opening bracket is missing").into(),
        "ORA-00907" => p.text = t("Не хватает закрывающей скобки", "A closing bracket is missing").into(),
        "ORA-00917" => p.text = t("Не хватает запятой", "A comma is missing").into(),
        "ORA-00920" => p.text = t("Неверный оператор сравнения", "Wrong comparison operator").into(),
        "ORA-00911" => p.text = t("Недопустимый символ (например, «;» в конце запроса)", "Invalid character (e.g. «;» at the statement's end)").into(),
        "ORA-01756" => p.text = t("Не закрыта кавычка строки", "A string's quote isn't closed").into(),
        "ORA-03049" => named(&mut p, "Ключевое слово «{}» здесь не к месту", "Keyword «{}» doesn't belong here", Thing::Other, q),
        "ORA-00937" => {
            p.text = t("Агрегатная функция вместе с полями не из GROUP BY", "An aggregate together with columns not in GROUP BY").into();
            p.hint = Some(t("Добавьте остальные поля в GROUP BY", "Add the other columns to GROUP BY").into());
        }
        "ORA-00979" => p.text = t("Выражение не входит в GROUP BY", "The expression isn't in GROUP BY").into(),
        "ORA-00918" => {
            // 23ai: "ID: column ambiguously specified - appears in …"
            let n = head.split_once(": ").map(|(a, _)| a.trim().replace('"', "")).filter(|a| !a.is_empty() && !a.contains(' '));
            match n {
                Some(n) => named(&mut p, "Неоднозначное поле «{}»: оно есть в нескольких таблицах", "Ambiguous column «{}»: more than one table has it", Thing::Column, Some(n)),
                None => p.text = t("Неоднозначное поле: оно есть в нескольких таблицах", "Ambiguous column: more than one table has it").into(),
            }
            p.hint = Some(t("Укажите таблицу: t.поле", "Say which table: t.column").into());
        }
        "ORA-01722" => {
            // ORA-03302: (ORA-01722 details) invalid string value: abc
            let v = lines.iter().find_map(|l| l.split("invalid string value: ").nth(1)).map(|v| v.trim().to_string());
            match v {
                Some(v) => named(&mut p, "Строку «{}» не перевести в число", "String «{}» isn't a number", Thing::Value, Some(v)),
                None => p.text = t("Строку не перевести в число", "A string isn't a number").into(),
            }
        }
        "ORA-01476" => p.text = t("Деление на ноль", "Division by zero").into(),
        "ORA-01861" | "ORA-01858" | "ORA-01843" | "ORA-01839" | "ORA-01847" => p.text = format!("{} ({head})", t("Дата не совпадает с форматом", "The date doesn't match the format")),
        "ORA-00001" => {
            p.text = t("Такое значение уже есть (должно быть уникальным)", "This value already exists (must be unique)").into();
            if let Some(c) = head.split('(').nth(1).and_then(|r| r.split(')').next()) {
                p.hint = Some(format!("{} {c}", t("Ограничение:", "Constraint:")));
            }
        }
        "ORA-01400" => {
            let n = head.split('(').nth(1).map(|r| last_part(&r.trim_end_matches(')').replace('"', "")));
            named(&mut p, "Поле «{}» не может быть пустым (NULL)", "Column «{}» can't be empty (NULL)", Thing::Column, n);
        }
        "ORA-12899" => {
            let col = head.split_whitespace().find(|w| w.contains('"')).map(|w| last_part(&w.replace('"', "")));
            // "(actual: 30, maximum: 20)"
            let size = head.split('(').nth(1).map(|r| r.trim_end_matches(')').to_string()).map(|r| {
                let n: Vec<&str> = r.split(|c: char| !c.is_ascii_digit()).filter(|x| !x.is_empty()).collect();
                if n.len() == 2 { format!("{} {}, {} {}", t("Длина значения", "The value's length is"), n[0], t("а поле вмещает", "the column holds"), n[1]) } else { r }
            });
            match col {
                Some(c) => named(&mut p, "Значение слишком длинное для поля «{}»", "The value is too long for column «{}»", Thing::Column, Some(c)),
                None => p.text = t("Значение слишком длинное для поля", "The value is too long for the column").into(),
            }
            p.hint = size;
        }
        "ORA-01438" => p.text = t("Число больше, чем позволяет точность поля", "The number is larger than the column's precision").into(),
        "ORA-02291" => p.text = t("Нет связанной записи в родительской таблице", "No such row in the parent table").into(),
        "ORA-02292" => p.text = t("На эту запись ссылаются другие таблицы", "Other tables refer to this row").into(),
        "ORA-00955" => p.text = t("Имя уже занято другим объектом", "The name is already used by another object").into(),
        "ORA-01031" => p.text = t("Недостаточно прав", "Insufficient privileges").into(),
        "ORA-01017" => p.text = t("Неверный логин или пароль", "Wrong user name or password").into(),
        "ORA-12541" => p.text = t("Нет слушателя (listener) по этому адресу", "No listener at this address").into(),
        "ORA-12514" => p.text = t("Сервис с таким именем не найден", "No service of that name").into(),
        "ORA-01403" => p.text = t("Запрос не вернул данных (NO_DATA_FOUND)", "No data found").into(),
        "ORA-01422" => p.text = t("SELECT INTO вернул больше одной строки", "SELECT INTO returned more than one row").into(),
        "ORA-06502" => p.text = format!("{} ({head})", t("Ошибка числа или значения", "Numeric or value error")),
        "ORA-00932" => p.text = format!("{} ({head})", t("Несовместимые типы данных", "Inconsistent data types")),
        "ORA-00054" => p.text = t("Ресурс занят другим сеансом", "The resource is busy (another session)").into(),
        "ORA-01013" => p.text = t("Запрос отменён", "The statement was cancelled").into(),
        "ORA-06550" => {
            // PL/SQL: the PLS- line says what.
            if let Some(pls) = lines.iter().find(|l| l.starts_with("PLS-")) {
                let (pc, ph) = pls.split_once(": ").unwrap_or((pls, ""));
                p.code = Some(format!("{code} {pc}"));
                let pq = quoted(ph);
                match pc {
                    "PLS-00201" => named(&mut p, "Не объявлено: «{}»", "Not declared: «{}»", Thing::Function, pq),
                    "PLS-00103" => named(&mut p, "Синтаксическая ошибка PL/SQL у «{}»", "PL/SQL syntax error at «{}»", Thing::Other, pq),
                    "PLS-00302" => named(&mut p, "Нет такого элемента «{}»", "No member «{}»", Thing::Function, pq),
                    "PLS-00306" => named(&mut p, "Не то число или типы аргументов у «{}»", "Wrong number or types of arguments in «{}»", Thing::Function, pq),
                    "PLS-00905" => named(&mut p, "Объект «{}» с ошибками", "Object «{}» is invalid", Thing::Function, pq),
                    _ => {}
                }
                if p.text.is_empty() {
                    p.text = format!("PL/SQL: {}", ph.trim());
                }
            }
        }
        _ => {}
    }
    p.known = !p.text.is_empty();
    if p.text.is_empty() {
        p.text = head.to_string();
    }
    Some(p)
}

// ----------------------------------------------------------------- ClickHouse

/// A server of the cluster in the text: "ch-2:9000", "10.0.0.5:9440"
/// (a name or address and a port).
fn host_in(s: &str) -> Option<String> {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
    let b = s.as_bytes();
    for (i, _) in s.match_indices(':') {
        let port: String = s[i + 1..].chars().take_while(char::is_ascii_digit).collect();
        if !(2..=5).contains(&port.len()) {
            continue;
        }
        let start = s[..i].rfind(|c: char| !ok(c)).map_or(0, |k| k + 1);
        let name = &s[start..i];
        // (Not a time, not "Code: 60".)
        if name.is_empty() || name.chars().all(|c| c.is_ascii_digit()) || b.get(i + 1 + port.len()) == Some(&b':') {
            continue;
        }
        return Some(format!("{name}:{port}"));
    }
    None
}

/// An error a cluster's server sent back (a shard's, or one ON CLUSTER
/// failed on): the error itself, said with where it was and what that
/// means for a cluster.
fn ch_remote(num: &str, body: &str) -> Option<Plain> {
    // ON CLUSTER: "There was an error on [ch-2:9000]: Code: 57. … (…)".
    let (host, inner, ddl) = if let Some(i) = body.find("There was an error on [") {
        let rest = &body[i + 23..];
        let (h, inner) = rest.split_once("]: ")?;
        (h.to_string(), inner.to_string(), true)
    } else if let Some(i) = body.find("Received from ") {
        // "Received from ch-2:9000. DB::Exception: Table … doesn't exist. (…)"
        let rest = &body[i + 14..];
        let (h, inner) = rest.split_once(". ")?;
        let inner = inner.strip_prefix("DB::Exception: ").unwrap_or(inner);
        (h.to_string(), format!("Code: {num}. DB::Exception: {inner}"), false)
    } else {
        return None;
    };
    let mut p = ch(&inner)?;
    let local_join = if ddl { None } else { local_join(&inner, &p) };
    // (The server's long advice after the first line left out.)
    if let Some(first) = p.text.lines().next().filter(|_| p.text.contains('\n')) {
        p.text = first.trim().to_string();
    }
    let name = p.code.as_deref().and_then(|c| c.split_whitespace().nth(1)).unwrap_or("").to_string();
    let on = format!("{} {host}", t("на сервере", "on server"));
    p.text = format!("{} ({on})", p.text);
    // (The names there are the shard's own: the local table, its columns —
    // not this server's, not to be matched against them.)
    p.unknown = false;
    p.host = Some(host);
    let hint: &str = match name.as_str() {
        _ if ddl && name == "TABLE_ALREADY_EXISTS" => t(
            "На этом сервере таблица уже была (создана без ON CLUSTER?): CREATE TABLE IF NOT EXISTS … ON CLUSTER …, или удалите её там",
            "This server already had the table (made without ON CLUSTER?): CREATE TABLE IF NOT EXISTS … ON CLUSTER …, or drop it there",
        ),
        _ if ddl => t(
            "Запрос ON CLUSTER не выполнился на этом сервере, на остальных мог пройти — что где сделано, видно в system.distributed_ddl_queue",
            "The ON CLUSTER statement failed on this server and may have gone through on the rest: system.distributed_ddl_queue shows where",
        ),
        "UNKNOWN_TABLE" | "UNKNOWN_DATABASE" => t(
            "Таблица (база) есть не на всех шардах. Создайте её на каждом: CREATE … ON CLUSTER <кластер> — или проверьте, на какую локальную таблицу смотрит Distributed",
            "The table (database) isn't on every shard. Make it on each: CREATE … ON CLUSTER <cluster> — or check which local table the Distributed one points at",
        ),
        "UNKNOWN_IDENTIFIER" | "UNKNOWN_EXPRESSION_IDENTIFIER" | "NO_SUCH_COLUMN_IN_TABLE" | "THERE_IS_NO_COLUMN" | "NOT_FOUND_COLUMN_IN_BLOCK" => t(
            "Схема таблицы на шардах разошлась: на этом поля нет. Добавьте его везде: ALTER TABLE <локальная> ON CLUSTER <кластер> ADD COLUMN …",
            "The table's shape differs between shards: this one lacks the column. Add it everywhere: ALTER TABLE <local> ON CLUSTER <cluster> ADD COLUMN …",
        ),
        "TYPE_MISMATCH" | "CANNOT_CONVERT_TYPE" | "ILLEGAL_TYPE_OF_ARGUMENT" | "NO_COMMON_TYPE" => t(
            "Типы поля на шардах разные: выровняйте их — ALTER TABLE <локальная> ON CLUSTER <кластер> MODIFY COLUMN …",
            "The column's type differs between shards: make them alike — ALTER TABLE <local> ON CLUSTER <cluster> MODIFY COLUMN …",
        ),
        "ACCESS_DENIED" | "AUTHENTICATION_FAILED" | "REQUIRED_PASSWORD" => t(
            "Шард не пустил пользователя: у каждого сервера свои пользователи — нужен такой же там, или user / password (secret) в remote_servers конфига",
            "The shard didn't let the user in: each server has its own users — one alike there, or user / password (secret) in remote_servers",
        ),
        _ => t("Ошибка пришла с этого сервера кластера; на остальных запрос мог пройти", "The error came from this server of the cluster; the rest may have run it"),
    };
    p.hint = Some(match p.hint.take() {
        Some(h) => format!("{h}\n{hint}"),
        None => hint.to_string(),
    });
    // A JOIN without GLOBAL in a distributed query: each shard joins the
    // table itself, and this one hasn't got it (the others in the query
    // went GLOBAL: sent from here).
    if let Some((table, globals)) = local_join {
        let short = last_part(&table);
        p.text = format!("{} «{short}» {} {} — {}", t("Таблицы", "No table"), t("нет", ""), p.host.as_deref().map(|h| format!("{} {h}", t("на сервере", "on server"))).unwrap_or_default(), t("а JOIN к ней без GLOBAL выполняет каждый шард сам", "and its JOIN without GLOBAL is done by each shard itself")).replace("  ", " ");
        let mut h = t_owned(
            "Напишите GLOBAL JOIN: таблицу (результат правой части) сервер отправит на шарды сам. Или создайте её на всех шардах: CREATE TABLE … ON CLUSTER <кластер> (Replicated…, если данные должны совпадать)",
            "Write GLOBAL JOIN: the server sends the table (the right side's result) to the shards itself. Or make it on every shard: CREATE TABLE … ON CLUSTER <cluster> (Replicated… if the data must be the same)",
        );
        if globals > 0 {
            h += &format!("\n{} {globals} {}", t("Остальные JOIN в запросе уже GLOBAL:", "The query's other JOINs are GLOBAL already:"), t("шт.", "of them"));
        }
        p.hint = Some(h);
        p.join_of = Some(short);
        p.name = p.name.take().map(|(n, th)| (last_part(&n), th));
    }
    Some(p)
}

/// The shard's statement in a remote error ("… in scope SELECT … FROM …
/// ALL INNER JOIN default.t AS __table8 …"): the unknown table joined there
/// without GLOBAL — (its name, how many GLOBAL JOINs the statement has).
fn local_join(inner: &str, p: &Plain) -> Option<(String, usize)> {
    if !p.code.as_deref().is_some_and(|c| c.ends_with("UNKNOWN_TABLE")) {
        return None;
    }
    let (name, _) = p.name.as_ref()?;
    let short = last_part(name);
    let low = inner.to_lowercase();
    let scope = &low[low.find(" in scope ").or_else(|| low.find("in scope"))?..];
    let words: Vec<&str> = scope.split(|c: char| c.is_whitespace() || c == '(' || c == ')').filter(|w| !w.is_empty()).collect();
    let is_name = |w: &str| {
        let w = w.trim_matches('`');
        let w = w.rsplit('.').next().unwrap_or(w).trim_matches('`');
        w.eq_ignore_ascii_case(&short)
    };
    let k = (1..words.len()).find(|&k| words[k - 1] == "join" && is_name(words[k]))?;
    // The words of that join: GLOBAL among them, it's not this case.
    let mut j = k - 1;
    while j > 0 && (crate::sql::join_word(&words[j - 1].to_ascii_uppercase())) {
        j -= 1;
    }
    if words[j..k].contains(&"global") {
        return None;
    }
    let globals = (1..words.len()).filter(|&i| words[i] == "join" && words[..i].iter().rev().take(4).any(|w| *w == "global")).count();
    Some((short, globals))
}

fn ch(raw: &str) -> Option<Plain> {
    let rest = raw.strip_prefix("Code: ")?;
    let (num, rest) = rest.split_once(". ")?;
    let body = rest.strip_prefix("DB::Exception: ").or_else(|| rest.strip_prefix("DB::NetException: ")).unwrap_or(rest);
    if let Some(p) = ch_remote(num, body) {
        return Some(p);
    }
    // "… (UNKNOWN_IDENTIFIER) (version 24.x)": the name in the last brackets
    // of capitals.
    let name = body
        .match_indices('(')
        .filter_map(|(i, _)| {
            let e = body[i..].find(')')? + i;
            let n = &body[i + 1..e];
            (n.len() > 2 && n.chars().all(|c| c.is_ascii_uppercase() || c == '_')).then_some(n)
        })
        .last()
        .unwrap_or("");
    // The sentence itself: before "In scope", "In query", the stack…
    let mut s = body;
    let tail = format!(" ({name})");
    let mut cuts = vec![" In scope", " In query", ". Stack trace", "\nStack trace", ": While processing", " while processing"];
    if !name.is_empty() {
        cuts.push(&tail);
    }
    for cut in cuts {
        if let Some(i) = s.find(cut) {
            s = &s[..i];
        }
    }
    let s = s.trim().trim_end_matches([':', '.', ' ']);
    // "Maybe you meant: ['total']" / "Maybe you meant default.zz?"
    let (s, meant) = match s.find(". Maybe you meant") {
        Some(i) => {
            let m = &s[i + 17..];
            let names: Vec<String> = m.split(['\'', '[', ']', ',', ' ', ':', '?']).filter(|x| !x.is_empty()).map(|x| x.to_string()).collect();
            (&s[..i], names)
        }
        None => (s, Vec::new()),
    };
    let q = quoted(s);
    let mut p = Plain { code: Some(if name.is_empty() { num.to_string() } else { format!("{num} {name}") }), ..Default::default() };
    p.meant = meant.clone();
    let named = |p: &mut Plain, ru: &str, en: &str, thing: Thing, n: Option<String>| {
        if let Some(n) = n {
            p.text = msg(ru, en, &n);
            p.name = Some((n, thing));
        } else {
            p.text = bare(ru, en);
        }
    };
    match name {
        "UNKNOWN_IDENTIFIER" | "UNKNOWN_EXPRESSION_IDENTIFIER" => {
            // "Qualified matcher x.* does not find table"
            if let Some(m) = s.strip_prefix("Qualified matcher ").and_then(|r| r.split_whitespace().next()).and_then(|m| m.strip_suffix(".*")) {
                named(&mut p, "В запросе нет таблицы или алиаса «{}»", "No table or alias «{}» in the statement", Thing::Table, Some(m.trim_matches('`').to_string()));
            } else {
                named(&mut p, "Нет такого поля «{}»", "No column «{}»", Thing::Column, q);
            }
        }
        "UNKNOWN_TABLE" => {
            named(&mut p, "Нет такой таблицы «{}»", "No table «{}»", Thing::Table, q.or_else(|| s.split_whitespace().nth(1).map(str::to_string)));
        }
        "UNKNOWN_FUNCTION" => {
            named(&mut p, "Нет такой функции «{}»", "No function «{}»", Thing::Function, q.clone());
            if let (Some(n), Some(m)) = (&q, meant.first()) {
                if m.eq_ignore_ascii_case(n) {
                    p.hint = Some(format!("{} «{m}»", t("Имена функций в ClickHouse чувствительны к регистру:", "Function names are case-sensitive in ClickHouse:")));
                }
            }
        }
        "UNKNOWN_DATABASE" => {
            let n = s.strip_prefix("Database ").and_then(|r| r.split_whitespace().next()).map(|n| n.trim_matches('`').to_string()).or(q);
            named(&mut p, "Нет такой базы данных «{}»", "No database «{}»", Thing::Other, n);
        }
        "SYNTAX_ERROR" if !s.contains("No macro") => {
            // failed at position 26 (FORMAT…) (line 2, col 8): … Expected one of: …
            let tok = s.split("failed at position ").nth(1).and_then(|r| r.split_once('(').and_then(|(_, b)| b.split(')').next().map(str::to_string)));
            let ours = tok.as_ref().is_some_and(|t| t.starts_with("JSONCompact") || t.starts_with("FORMAT") || t == "end of query");
            if ours || tok.is_none() {
                p.text = t("Запрос оборвался: после этого места чего-то не хватает", "The statement ends too early: something's missing after this").into();
                p.at_end = true;
            } else {
                named(&mut p, "Синтаксическая ошибка у «{}»", "Syntax error at «{}»", Thing::Other, tok);
            }
            if let Some(exp) = body.split("Expected one of: ").nth(1).or_else(|| body.split("Expected ").nth(1)) {
                let exp = exp.split(". (").next().unwrap_or(exp);
                let items: Vec<&str> = exp.split(", ").map(str::trim).filter(|x| !x.is_empty() && !x.contains("token") && x.chars().next().is_some_and(|c| !c.is_lowercase() || *x == "alias")).filter(|x| !x.chars().any(|c| c.is_lowercase()) || *x == "alias").take(8).collect();
                if !items.is_empty() && !p.at_end {
                    p.hint = Some(format!("{} {}", t("Ожидалось:", "Expected:"), items.join(", ")));
                }
            }
        }
        "NUMBER_OF_COLUMNS_DOESNT_MATCH" => p.text = t("Число значений не совпадает с числом колонок", "The number of values doesn't match the columns").into(),
        "NOT_AN_AGGREGATE" => {
            named(&mut p, "Поле «{}» не в GROUP BY и не внутри агрегатной функции", "Column «{}» isn't in GROUP BY or inside an aggregate", Thing::Column, q.map(|n| last_part(&n)));
            p.hint = Some(t("Добавьте его в GROUP BY или оберните: any(…), max(…), count()", "Add it to GROUP BY or wrap it: any(…), max(…), count()").into());
        }
        "NUMBER_OF_ARGUMENTS_DOESNT_MATCH" => {
            let f = s.split("for function ").nth(1).and_then(|r| r.split_whitespace().next()).map(str::to_string);
            let counts = s.split("passed ").nth(1).map(|r| r.to_string());
            named(&mut p, "Не то число аргументов у функции «{}»", "Wrong number of arguments for «{}»", Thing::Function, f);
            if let Some(c) = counts {
                p.hint = Some(format!("{} {c}", t("передано", "passed")).replace("should be", t("нужно", "should be")));
            }
        }
        "ILLEGAL_TYPE_OF_ARGUMENT" | "NO_COMMON_TYPE" | "TYPE_MISMATCH" => {
            let f = s.split("of function ").nth(1).and_then(|r| r.split([' ', ':']).next()).map(|f| f.trim_matches('`').to_string());
            p.text = format!("{}: {s}", t("Неподходящие типы", "Wrong types"));
            if let Some(f) = f {
                p.name = Some((f, Thing::Function));
            }
        }
        "AMBIGUOUS_IDENTIFIER" | "AMBIGUOUS_COLUMN_NAME" => {
            named(&mut p, "Неоднозначное поле «{}»: оно есть в нескольких таблицах", "Ambiguous column «{}»: more than one table has it", Thing::Column, q);
            p.hint = Some(t("Укажите таблицу: t.поле", "Say which table: t.column").into());
        }
        "TABLE_ALREADY_EXISTS" => {
            let n = s.strip_prefix("Table ").and_then(|r| r.split_whitespace().next()).map(str::to_string).or(q);
            named(&mut p, "Таблица «{}» уже существует", "Table «{}» already exists", Thing::Table, n);
        }
        "MEMORY_LIMIT_EXCEEDED" => p.text = t("Запросу не хватило памяти (лимит сервера)", "The query ran out of memory (the server's limit)").into(),
        "TIMEOUT_EXCEEDED" if !s.contains("distributed_ddl_task_timeout") => p.text = t("Превышено время выполнения", "Time limit exceeded").into(),
        "QUERY_WAS_CANCELLED" => p.text = t("Запрос отменён", "The query was cancelled").into(),
        "ACCESS_DENIED" => p.text = format!("{} {s}", t("Нет прав:", "No permission:")),
        "AUTHENTICATION_FAILED" | "REQUIRED_PASSWORD" => p.text = t("Неверный логин или пароль", "Wrong user name or password").into(),
        "UNKNOWN_SETTING" => named(&mut p, "Нет такой настройки «{}»", "No setting «{}»", Thing::Other, q),
        "TOO_MANY_ROWS_OR_BYTES" => p.text = t("Превышен лимит строк или байт результата", "Too many rows or bytes in the result").into(),
        // Clusters: shards out of reach, clusters unknown, Keeper, replicas.
        // "All attempts to get table structure failed … There is no table
        // `db`.`t_local` on server: ch-2:9000": a shard without the table.
        _ if body.contains("There is no table ") => {
            let rest = body.split("There is no table ").nth(1).unwrap_or("");
            let table = rest.split(" on server").next().unwrap_or("").replace('`', "");
            let h = rest.split("on server: ").nth(1).and_then(host_in);
            p.text = match &h {
                Some(h) => format!("{} ({} {h})", msg("Нет таблицы «{}»", "No table «{}»", &table), t("на сервере", "on server")),
                None => msg("На одном из шардов нет таблицы «{}»", "A shard has no table «{}»", &table),
            };
            p.name = Some((table, Thing::Table));
            p.host = h;
            p.hint = Some(t(
                "Таблица (база) есть не на всех шардах. Создайте её на каждом: CREATE … ON CLUSTER <кластер> — или проверьте, на какую локальную таблицу смотрит Distributed",
                "The table (database) isn't on every shard. Make it on each: CREATE … ON CLUSTER <cluster> — or check which local table the Distributed one points at",
            ).into());
        }
        "ALL_CONNECTION_TRIES_FAILED" | "NETWORK_ERROR" | "SOCKET_TIMEOUT" | "NO_REMOTE_SHARD_AVAILABLE" | "NO_REMOTE_SHARD_FOUND" | "ALL_REPLICAS_LOST" => {
            let h = host_in(body);
            p.text = match &h {
                Some(h) => msg("Не достучаться до сервера кластера «{}»", "Can't reach the cluster's server «{}»", h),
                None => t("Не достучаться до сервера кластера (шард недоступен)", "Can't reach a server of the cluster (a shard is down)").into(),
            };
            p.host = h;
            p.hint = Some(t(
                "Шард выключен или сеть рвётся: system.clusters покажет errors_count и estimated_recovery_time. Без недоступных шардов: SETTINGS skip_unavailable_shards = 1",
                "The shard is down or the network drops: system.clusters shows errors_count and estimated_recovery_time. Without the shards out of reach: SETTINGS skip_unavailable_shards = 1",
            ).into());
        }
        "BAD_GET" | "CLUSTER_DOESNT_EXIST" if s.contains("cluster") => {
            named(&mut p, "Нет кластера «{}»", "No cluster «{}»", Thing::Other, q.or_else(|| s.split("cluster ").nth(1).and_then(|r| r.split_whitespace().next()).map(|n| n.trim_matches(['\'', '`', '.']).to_string())));
            p.hint = Some(t("Кластеры этого сервера: SELECT DISTINCT cluster FROM system.clusters — они задаются в remote_servers конфига", "This server's clusters: SELECT DISTINCT cluster FROM system.clusters — set in remote_servers of the config").into());
        }
        "DISTRIBUTED_IN_JOIN_SUBQUERY_DENIED" => {
            p.text = t("Подзапрос IN / JOIN по распределённой таблице внутри распределённого запроса запрещён", "An IN / JOIN subquery on a distributed table inside a distributed query is denied").into();
            p.hint = Some(t(
                "Напишите GLOBAL IN / GLOBAL JOIN — подзапрос выполнится один раз и разошлётся по шардам; или возьмите в подзапросе локальную таблицу (настройка distributed_product_mode)",
                "Write GLOBAL IN / GLOBAL JOIN: the subquery runs once and goes out to the shards; or use the local table in it (setting distributed_product_mode)",
            ).into());
        }
        "TIMEOUT_EXCEEDED" if s.contains("distributed_ddl_task_timeout") => {
            let left = s.split("There are ").nth(1).and_then(|r| r.split_whitespace().next()).unwrap_or("?");
            p.text = format!("{} ({}: {left})", t("Запрос ON CLUSTER не дождался всех серверов", "The ON CLUSTER statement didn't hear from every server"), t("не ответили", "not done"));
            p.hint = Some(t(
                "Он доделается в фоне на тех, что живы; system.distributed_ddl_queue покажет, где ещё нет. Проверьте, что все серверы кластера запущены и Keeper доступен",
                "It goes on in the background where the servers are up; system.distributed_ddl_queue shows where it's not done. Check every server of the cluster runs and Keeper is reachable",
            ).into());
        }
        "STORAGE_REQUIRES_PARAMETER" if s.contains("sharding key") => {
            p.text = t("Вставка в Distributed-таблицу с несколькими шардами без ключа шардирования", "An insert into a Distributed table of several shards with no sharding key").into();
            p.hint = Some(t(
                "Задайте ключ: ENGINE = Distributed(кластер, база, таблица, rand()) — или вставляйте в локальные таблицы шардов (insert_distributed_one_random_shard = 1 — в случайный шард)",
                "Give it a key: ENGINE = Distributed(cluster, db, table, rand()) — or insert into the shards' local tables (insert_distributed_one_random_shard = 1: a random shard)",
            ).into());
        }
        "TABLE_IS_READ_ONLY" => {
            p.text = t("Реплика только для чтения", "The replica is read-only").into();
            p.hint = Some(t(
                "Обычно потеряна связь с Keeper (ZooKeeper) или у реплики нет метаданных: system.replicas (is_readonly), SYSTEM RESTART REPLICA <таблица>",
                "Mostly the replica lost Keeper (ZooKeeper) or its metadata: system.replicas (is_readonly), SYSTEM RESTART REPLICA <table>",
            ).into());
        }
        "NO_ZOOKEEPER" | "KEEPER_EXCEPTION" | "ZOOKEEPER_EXCEPTION" => {
            p.text = format!("{}: {s}", t("Ошибка ZooKeeper / ClickHouse Keeper", "ZooKeeper / ClickHouse Keeper error"));
            p.hint = Some(t(
                "Keeper нужен Replicated-таблицам и запросам ON CLUSTER: секция zookeeper конфига, system.zookeeper_connection",
                "Keeper serves Replicated tables and ON CLUSTER statements: the config's zookeeper section, system.zookeeper_connection",
            ).into());
        }
        "REPLICA_ALREADY_EXISTS" | "REPLICA_IS_ALREADY_EXIST" => {
            p.text = t("Реплика с таким путём в Keeper уже есть", "A replica with that path is already in Keeper").into();
            p.hint = Some(t(
                "Путь ReplicatedMergeTree совпал у двух таблиц или остался от удалённой: макросы '/clickhouse/tables/{shard}/{database}/{table}', '{replica}' — или SYSTEM DROP REPLICA",
                "The ReplicatedMergeTree path is shared by two tables or left from a dropped one: macros '/clickhouse/tables/{shard}/{database}/{table}', '{replica}' — or SYSTEM DROP REPLICA",
            ).into());
        }
        "ALL_REPLICAS_ARE_STALE" => {
            p.text = t("Все реплики шарда отстают", "Every replica of a shard lags behind").into();
            p.hint = Some(t("Реплики не успевают за записью: system.replicas (absolute_delay); max_replica_delay_for_distributed_queries, fallback_to_stale_replicas_for_distributed_queries", "The replicas fall behind: system.replicas (absolute_delay); max_replica_delay_for_distributed_queries, fallback_to_stale_replicas_for_distributed_queries").into());
        }
        _ if s.contains("No macro") => {
            let m = q.clone().or_else(|| s.split("No macro ").nth(1).and_then(|r| r.split_whitespace().next()).map(|n| n.trim_matches(['\'', '`']).to_string()));
            named(&mut p, "В конфиге сервера нет макроса «{}»", "The server's config has no macro «{}»", Thing::Other, m);
            p.hint = Some(t("Макросы {shard}, {replica}, {cluster} задаются в <macros> на каждом сервере: SELECT * FROM system.macros", "Macros {shard}, {replica}, {cluster} are set in <macros> on each server: SELECT * FROM system.macros").into());
        }
        _ if name.starts_with("CANNOT_PARSE") => {
            let v = quoted(s);
            p.text = format!("{}: {}", t("Не разобрать значение", "Can't parse the value"), s.split(": ").next().unwrap_or(s));
            if let Some(v) = v {
                p.name = Some((v, Thing::Value));
            }
        }
        _ => {}
    }
    p.known = !p.text.is_empty();
    if p.text.is_empty() {
        p.text = s.to_string();
    }
    Some(p)
}

// --------------------------------------------------------------------- SQLite

fn lite(raw: &str) -> Option<Plain> {
    // rusqlite: "no such column: totl in select … at offset 7"
    // (The statement may run over lines: cut before it, then one line.)
    let head = match raw.rfind(" at offset ") {
        Some(i) => raw[..i].split_once(" in ").map_or(&raw[..i], |(a, _)| a),
        None => raw,
    };
    let head = head.lines().next()?.trim();
    let after = |pre: &str| head.strip_prefix(pre).map(|r| r.trim().to_string());
    let code = raw.lines().last().and_then(|l| l.trim().strip_prefix("[SQLITE")).and_then(|r| r.strip_suffix(']')).map(|r| format!("SQLITE{r}"));
    let mut p = Plain { code, ..Default::default() };
    let named = |p: &mut Plain, ru: &str, en: &str, thing: Thing, n: Option<String>| {
        if let Some(n) = n {
            p.text = msg(ru, en, &n);
            p.name = Some((n, thing));
        } else {
            p.text = bare(ru, en);
        }
    };
    if let Some(n) = after("no such column:") {
        named(&mut p, "Нет такого поля «{}»", "No column «{}»", Thing::Column, Some(n));
        p.unknown = true;
    } else if let Some(n) = after("no such table:") {
        named(&mut p, "Нет такой таблицы «{}»", "No table «{}»", Thing::Table, Some(n));
        p.unknown = true;
    } else if let Some(n) = after("no such function:") {
        named(&mut p, "Нет такой функции «{}»", "No function «{}»", Thing::Function, Some(n));
        p.unknown = true;
    } else if let Some(n) = after("ambiguous column name:") {
        named(&mut p, "Неоднозначное поле «{}»: оно есть в нескольких таблицах", "Ambiguous column «{}»: more than one table has it", Thing::Column, Some(n));
        p.hint = Some(t("Укажите таблицу: t.поле", "Say which table: t.column").into());
    } else if head.starts_with("near ") && head.ends_with("syntax error") {
        named(&mut p, "Синтаксическая ошибка у «{}»", "Syntax error at «{}»", Thing::Other, quoted(head));
    } else if head.starts_with("incomplete input") {
        p.text = t("Запрос оборвался: после этого места чего-то не хватает", "The statement ends too early: something's missing after this").into();
        p.at_end = true;
    } else if let Some(c) = after("UNIQUE constraint failed:") {
        p.text = format!("{} {c}", t("Такое значение уже есть (должно быть уникальным):", "This value already exists (must be unique):"));
        p.name = Some((last_part(c.split(", ").next().unwrap_or(&c)), Thing::Column));
    } else if let Some(c) = after("NOT NULL constraint failed:") {
        named(&mut p, "Поле «{}» не может быть пустым (NULL)", "Column «{}» can't be empty (NULL)", Thing::Column, Some(last_part(&c)));
    } else if head.starts_with("FOREIGN KEY constraint failed") {
        p.text = t("Нарушена связь между таблицами (внешний ключ)", "A foreign key is broken").into();
    } else if let Some(c) = after("CHECK constraint failed:") {
        p.text = format!("{} {c}", t("Значение не проходит проверку", "The value fails check"));
    } else if let Some(r) = head.strip_prefix("table ").and_then(|r| r.strip_suffix(" already exists")) {
        named(&mut p, "Таблица «{}» уже существует", "Table «{}» already exists", Thing::Table, Some(r.trim_matches('"').to_string()));
    } else if let Some(r) = head.strip_prefix("wrong number of arguments to function ") {
        named(&mut p, "Не то число аргументов у функции «{}»", "Wrong number of arguments for «{}»", Thing::Function, Some(r.trim_end_matches("()").to_string()));
    } else if let Some(r) = head.strip_prefix("misuse of aggregate: ").or_else(|| head.strip_prefix("misuse of aggregate function ")) {
        named(&mut p, "Агрегатная функция «{}» здесь нельзя", "Aggregate «{}» can't be used here", Thing::Function, Some(r.trim_end_matches("()").to_string()));
    } else if head == "interrupted" {
        p.text = t("Запрос отменён", "The statement was cancelled").into();
    } else if head.contains("database is locked") {
        p.text = t("База занята другим процессом", "The database is locked by another process").into();
    } else if head.contains("readonly database") {
        p.text = t("База только для чтения", "The database is read-only").into();
    } else if head.contains("datatype mismatch") {
        p.text = t("Не тот тип данных", "Data type mismatch").into();
    } else if let Some((v, c)) = lite_counts(head) {
        p.text = if v < c { t("Значений меньше, чем колонок, в которые их вставляют", "Fewer values than the columns they go into").into() } else { t("Значений больше, чем колонок, в которые их вставляют", "More values than the columns they go into").into() };
    }
    p.known = !p.text.is_empty();
    if p.text.is_empty() {
        p.text = head.to_string();
    }
    Some(p)
}

// --------------------------------------------------------------------- MySQL

/// The text quoted after `pre` ("for column 'x'" → x).
/// SQLite's "table t has 9 columns but 8 values were supplied" and "8
/// values for 9 columns": (values, columns).
fn lite_counts(head: &str) -> Option<(usize, usize)> {
    let nums: Vec<usize> = head.split(|c: char| !c.is_ascii_digit()).filter_map(|x| x.parse().ok()).collect();
    if head.contains("values were supplied") && nums.len() >= 2 {
        return Some((nums[1], nums[0]));
    }
    if head.contains(" values for ") && head.ends_with(" columns") && nums.len() >= 2 {
        return Some((nums[0], nums[1]));
    }
    None
}

fn quoted_after(s: &str, pre: &str) -> Option<String> {
    let i = s.find(pre)? + pre.len();
    let rest = s[i..].trim_start();
    let q = rest.chars().next().filter(|c| matches!(c, '\'' | '`' | '"'))?;
    let body = &rest[1..];
    body.find(q).map(|e| body[..e].to_string())
}

fn my(raw: &str) -> Option<Plain> {
    // "ERROR 1054 (42S22): Unknown column 'totl' in 'field list'"
    let rest = raw.strip_prefix("ERROR ")?;
    let (num, rest) = rest.split_once(' ')?;
    let num: u16 = num.parse().ok()?;
    let head = rest.split_once("): ").map_or(rest, |(_, h)| h).lines().next().unwrap_or("").trim();
    let mut p = Plain { code: Some(format!("ERROR {num}")), ..Default::default() };
    let q = quoted(head);
    let named = |p: &mut Plain, ru: &str, en: &str, thing: Thing, n: Option<String>| {
        if let Some(n) = n {
            p.text = msg(ru, en, &n);
            p.name = Some((n, thing));
        } else {
            p.text = bare(ru, en);
        }
    };
    let hint = |p: &mut Plain, ru: &str, en: &str| p.hint = Some(t_owned(ru, en));
    match num {
        1054 => named(&mut p, "Нет такого поля «{}»", "No column «{}»", Thing::Column, q),
        1146 => named(&mut p, "Нет такой таблицы «{}»", "No table «{}»", Thing::Table, q.map(|n| last_part(&n))),
        1305 | 1630 => {
            // "FUNCTION shop.lenght does not exist"
            let n = head.split_whitespace().nth(1).map(|n| last_part(n));
            named(&mut p, "Нет такой функции «{}»", "No function «{}»", Thing::Function, n);
        }
        1064 => {
            let near = quoted_after(head, "near");
            match near.as_deref().map(str::trim) {
                Some("") | None if head.contains("near ''") => {
                    p.text = t_owned("Запрос оборвался: после этого места чего-то не хватает", "The statement ends too early: something's missing after this");
                    p.at_end = true;
                }
                Some(n) if !n.is_empty() => {
                    let word = n.split(|c: char| c.is_whitespace() || c == '(' || c == ',' || c == ';').find(|w| !w.is_empty()).unwrap_or(n).to_string();
                    named(&mut p, "Синтаксическая ошибка у «{}»", "Syntax error at «{}»", Thing::Other, Some(word));
                }
                _ => p.text = t_owned("Синтаксическая ошибка", "Syntax error"),
            }
        }
        1052 => {
            named(&mut p, "Неоднозначное поле «{}»: оно есть в нескольких таблицах", "Ambiguous column «{}»: more than one table has it", Thing::Column, q);
            hint(&mut p, "Укажите таблицу: t.поле", "Say which table: t.column");
        }
        1062 => {
            let v = q.unwrap_or_default();
            p.text = format!("{} {v}", t("Такое значение уже есть (должно быть уникальным):", "This value already exists (must be unique):"));
            if let Some(k) = quoted_after(head, "for key") {
                p.hint = Some(format!("{} {}", t("Ключ:", "Key:"), last_part(&k)));
            }
            p.name = Some((v, Thing::Value));
        }
        1048 => named(&mut p, "Поле «{}» не может быть пустым (NULL)", "Column «{}» can't be empty (NULL)", Thing::Column, q),
        1364 => {
            named(&mut p, "У поля «{}» нет значения по умолчанию — его надо указать", "Column «{}» has no default: give it a value", Thing::Column, q);
        }
        1406 => named(&mut p, "Значение не помещается в поле «{}»", "The value is too long for column «{}»", Thing::Column, quoted_after(head, "for column")),
        1264 => named(&mut p, "Число вне допустимого диапазона поля «{}»", "Out of range value for column «{}»", Thing::Column, quoted_after(head, "for column")),
        1366 | 1292 | 1265 | 1411 => {
            // "Incorrect integer value: 'abc' for column 'n' at row 1"
            let v = q.clone().unwrap_or_default();
            p.text = match quoted_after(head, "for column") {
                Some(c) => format!("{} «{v}» {} «{c}»", t("Неподходящее значение", "Wrong value"), t("для поля", "for column")),
                None => format!("{} «{v}»", t("Неподходящее значение", "Wrong value")),
            };
            p.name = Some((v, Thing::Value));
        }
        1452 => {
            p.text = t_owned("Нет такой строки в связанной таблице (внешний ключ)", "No such row in the referenced table (foreign key)");
            if let Some(r) = head.split("REFERENCES ").nth(1) {
                p.hint = Some(format!("{} {}", t("Ссылка на", "References"), r.trim_end_matches(')').trim()));
            }
        }
        1451 => p.text = t_owned("На эту строку ссылаются другие таблицы (внешний ключ)", "Other tables refer to this row (foreign key)"),
        1049 => named(&mut p, "Нет такой базы «{}»", "No database «{}»", Thing::Other, q),
        1045 => {
            p.text = t_owned("Неверный пользователь или пароль", "Wrong user or password");
            hint(&mut p, "MySQL различает пользователей по хосту: 'user'@'%' и 'user'@'localhost' — разные", "MySQL tells users apart by host: 'user'@'%' and 'user'@'localhost' are different");
        }
        1044 => named(&mut p, "Нет доступа к базе «{}»", "No access to database «{}»", Thing::Other, quoted_after(head, "to database")),
        1142 | 1143 => {
            let what = head.split_whitespace().next().unwrap_or("").to_string();
            let tbl = quoted_after(head, "for table").map(|n| last_part(&n));
            p.text = match &tbl {
                Some(n) => format!("{} {what} {} «{n}»", t("Нет прав на", "Not allowed to"), t("для таблицы", "on table")),
                None => format!("{} {what}", t("Нет прав на", "Not allowed to")),
            };
            p.name = tbl.map(|n| (n, Thing::Table));
        }
        1227 | 1370 => p.text = t_owned("Недостаточно прав для этого", "Not enough privileges for this"),
        1205 => {
            p.text = t_owned("Не дождались блокировки: строку держит другая транзакция", "Lock wait timeout: another transaction holds the row");
            hint(&mut p, "Завершите (COMMIT / ROLLBACK) ту транзакцию или повторите позже", "End (COMMIT / ROLLBACK) that transaction or try again later");
        }
        1213 => {
            p.text = t_owned("Взаимная блокировка (deadlock): транзакция отменена целиком", "Deadlock: the whole transaction was rolled back");
            hint(&mut p, "Повторите транзакцию", "Run the transaction again");
        }
        1050 => named(&mut p, "Таблица «{}» уже существует", "Table «{}» already exists", Thing::Table, q.map(|n| last_part(&n))),
        1060 => named(&mut p, "Поле «{}» уже есть", "Column «{}» already exists", Thing::Column, q),
        1061 => named(&mut p, "Индекс «{}» уже есть", "Index «{}» already exists", Thing::Other, q),
        1091 => named(&mut p, "Нет такого поля или ключа «{}»", "No such column or key «{}»", Thing::Other, q),
        1055 => {
            let c = quoted_after(head, "nonaggregated column").map(|n| last_part(&n));
            named(&mut p, "Поле «{}» не в GROUP BY и не под агрегатной функцией", "Column «{}» isn't in GROUP BY nor under an aggregate", Thing::Column, c);
            hint(&mut p, "Добавьте его в GROUP BY или оберните в агрегат (MAX, ANY_VALUE…)", "Add it to GROUP BY or wrap it in an aggregate (MAX, ANY_VALUE…)");
        }
        1111 => {
            p.text = t_owned("Агрегатная функция здесь нельзя", "An aggregate can't be used here");
            hint(&mut p, "Условия на агрегаты пишутся в HAVING, а не в WHERE", "Conditions on aggregates go in HAVING, not WHERE");
        }
        1242 => p.text = t_owned("Подзапрос вернул больше одной строки", "The subquery returned more than one row"),
        1241 => p.text = t_owned("Не то число колонок у операнда (подзапрос или кортеж)", "Wrong number of columns in an operand (a subquery or a tuple)"),
        1136 => p.text = t_owned("Число значений не совпадает с числом полей", "Column count doesn't match the values"),
        1093 => {
            named(&mut p, "Нельзя менять таблицу «{}» и читать её в подзапросе", "Can't change table «{}» and read it in a subquery", Thing::Table, q);
            hint(&mut p, "Оберните подзапрос ещё в один: (SELECT … FROM (SELECT …) AS x)", "Wrap the subquery in another one: (SELECT … FROM (SELECT …) AS x)");
        }
        1175 => {
            p.text = t_owned("Безопасный режим: UPDATE / DELETE без условия по ключу", "Safe update mode: UPDATE / DELETE without a key condition");
            hint(&mut p, "Добавьте WHERE по ключу или SET SQL_SAFE_UPDATES = 0", "Add a WHERE on a key, or SET SQL_SAFE_UPDATES = 0");
        }
        1792 | 1290 | 1836 => p.text = t_owned("Только чтение: изменения здесь запрещены", "Read-only: changes aren't allowed here"),
        1317 => p.text = t_owned("Запрос отменён", "The statement was cancelled"),
        3024 => p.text = t_owned("Превышено время выполнения (max_execution_time)", "Maximum execution time exceeded (max_execution_time)"),
        1582 | 1318 => named(&mut p, "Не то число аргументов у «{}»", "Wrong number of arguments for «{}»", Thing::Function, q),
        1046 => {
            p.text = t_owned("Не выбрана база", "No database selected");
            hint(&mut p, "Напишите база.таблица или выполните USE база", "Write db.table or run USE db");
        }
        1109 => named(&mut p, "Неизвестная таблица «{}»", "Unknown table «{}»", Thing::Table, q),
        1066 => named(&mut p, "Таблица или алиас «{}» указаны дважды", "Table or alias «{}» used twice", Thing::Table, q),
        1248 => {
            p.text = t_owned("У подзапроса в FROM должен быть алиас", "A subquery in FROM needs an alias");
            hint(&mut p, "(SELECT …) AS x", "(SELECT …) AS x");
        }
        1153 => p.text = t_owned("Пакет больше max_allowed_packet", "The packet is bigger than max_allowed_packet"),
        _ => {}
    }
    p.known = !p.text.is_empty();
    if p.text.is_empty() {
        p.text = head.to_string();
    }
    Some(p)
}

// ------------------------------------------------------------------ The place

fn ident(src: &str, t: &Tok) -> Option<String> {
    match t.kind {
        Tk::Word | Tk::Keyword => Some(t.text(src).to_string()),
        Tk::Quoted => Some(crate::sql::unquote(t.text(src)).to_string()),
        _ => None,
    }
}

/// Where in `sql` the error is: the name it's about (near the server's
/// position, if it gave one), else the word at that position, else the
/// statement's end when it ends too early.
pub fn place(sql: &str, at: Option<usize>, p: &Plain, d: Dialect) -> Option<Range<usize>> {
    let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
    if toks.is_empty() {
        return None;
    }
    let last = toks.last().unwrap();
    // A qualified name's whole run: z.totl.
    let dotted = |k: usize| -> Range<usize> {
        let mut a = k;
        while a >= 2 && toks[a - 1].kind == Tk::Dot && ident(sql, &toks[a - 2]).is_some() {
            a -= 2;
        }
        let mut b = k;
        while b + 2 < toks.len() && toks[b + 1].kind == Tk::Dot && ident(sql, &toks[b + 2]).is_some() {
            b += 2;
        }
        toks[a].start..toks[b].end
    };
    let up = |k: usize| toks.get(k).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    // Where a table's name goes: after FROM / JOIN… (its schema's dot before).
    let head = |k: usize| if k >= 2 && toks[k - 1].kind == Tk::Dot { k - 2 } else { k };
    let table_slot = |k: usize| {
        let h = head(k);
        let before = if h > 0 { up(h - 1) } else { String::new() };
        // (A comma: in FROM's list only.)
        let comma_in_from = || (0..h - 1).rev().map(up).find(|w| matches!(w.as_str(), "FROM" | "SELECT" | "WHERE" | "ON" | "GROUP" | "ORDER" | "SET" | "VALUES" | "BY" | "HAVING")).is_some_and(|w| w == "FROM");
        matches!(before.as_str(), "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE" | "APPLY" | "EXISTS" | "DESCRIBE" | "TRUNCATE") || (before == "," && comma_in_from())
    };
    let mut hits: Vec<usize> = match &p.name {
        Some((n, thing)) => {
            let n = n.trim_matches(['"', '`']);
            let part = n.rsplit('.').next().unwrap_or(n);
            let find = |part: &str| -> Vec<usize> {
                if *thing == Thing::Value {
                    toks.iter().enumerate().filter(|(_, t)| matches!(t.kind, Tk::Str | Tk::Number) && t.text(sql).contains(part)).map(|(k, _)| k).collect()
                } else {
                    toks.iter().enumerate().filter(|(_, t)| ident(sql, t).is_some_and(|w| w.eq_ignore_ascii_case(part))).map(|(k, _)| k).collect()
                }
            };
            let mut found = find(part);
            // A shard's local table (orders_local) for the Distributed one
            // the statement names (orders).
            if found.is_empty() && *thing == Thing::Table && p.host.is_some() {
                for suffix in ["_local", "_shard", "_replicated", "_repl", "_l", "_loc"] {
                    if let Some(base) = part.strip_suffix(suffix).filter(|b| !b.is_empty()) {
                        found = find(base);
                        if !found.is_empty() {
                            break;
                        }
                    }
                }
            }
            // Of those, where such a thing goes: a table where tables go; a
            // column not where a table, a call or a qualifier does.
            let fit: Vec<usize> = match thing {
                Thing::Table => found.iter().copied().filter(|&k| table_slot(k)).collect(),
                Thing::Column => found.iter().copied().filter(|&k| !table_slot(k) && !toks.get(k + 1).is_some_and(|t| matches!(t.kind, Tk::Open | Tk::Dot))).collect(),
                Thing::Function => found.iter().copied().filter(|&k| toks.get(k + 1).is_some_and(|t| t.kind == Tk::Open)).collect(),
                _ => Vec::new(),
            };
            if fit.is_empty() { found } else { fit }
        }
        None => Vec::new(),
    };
    // A table each shard was to join itself: its JOIN, words and name.
    if let Some(n) = &p.join_of {
        let named = |k: usize| ident(sql, &toks[k]).is_some_and(|w| w.eq_ignore_ascii_case(n));
        for k in (0..toks.len()).filter(|&k| up(k) == "JOIN") {
            let mut e = k + 1;
            // (schema.name)
            if toks.get(e + 1).is_some_and(|t| t.kind == Tk::Dot) && toks.get(e + 2).is_some() {
                e += 2;
            }
            if e < toks.len() && named(e) {
                let mut a = k;
                while a > 0 && crate::sql::join_word(&up(a - 1)) {
                    a -= 1;
                }
                return Some(toks[a].start..toks[e].end);
            }
        }
    }
    // IN / JOIN on a distributed table inside a distributed query: the
    // first one without GLOBAL (an IN with a subquery).
    if p.code.as_deref().is_some_and(|c| c.ends_with("DISTRIBUTED_IN_JOIN_SUBQUERY_DENIED")) {
        let bare = |k: usize| k == 0 || up(k - 1) != "GLOBAL" && !(k >= 2 && up(k - 2) == "GLOBAL" && crate::sql::join_word(&up(k - 1)));
        let ins = (0..toks.len()).filter(|&k| up(k) == "IN" && toks.get(k + 1).is_some_and(|t| t.kind == Tk::Open) && up(k + 2) == "SELECT" && bare(k));
        let joins = (0..toks.len()).filter(|&k| up(k) == "JOIN" && bare(k));
        hits = ins.chain(joins).collect();
        hits.sort_unstable();
        if let Some(&k) = hits.first() {
            // With its LEFT / ANY… before it.
            let mut a = k;
            while a > 0 && crate::sql::join_word(&up(a - 1)) {
                a -= 1;
            }
            return Some(toks[a].start..toks[k].end);
        }
    }
    let tok_at = |pos: usize| toks.iter().position(|t| t.start <= pos && pos < t.end).or_else(|| toks.iter().position(|t| t.start >= pos));
    let pos = at.filter(|&a| a < sql.trim_end().len());
    if p.at_end || (at.is_some() && pos.is_none()) {
        return Some(last.start..last.end);
    }
    let whole = |k: usize| if p.name.as_ref().is_some_and(|(n, _)| n.contains('.')) || ident(sql, &toks[k]).is_some() { dotted(k) } else { toks[k].start..toks[k].end };
    if !hits.is_empty() {
        // The one nearest the server's position (at or after it first).
        let k = match pos {
            Some(a) => *hits.iter().find(|&&k| toks[k].end > a).unwrap_or(hits.last().unwrap()),
            None => hits[0],
        };
        // Only the name itself, not its qualifier (z.totl → totl), unless
        // the whole was named.
        let r = if p.name.as_ref().is_some_and(|(n, _)| n.contains('.')) { dotted(k) } else { toks[k].start..toks[k].end };
        return Some(r);
    }
    let k = tok_at(pos?)?;
    Some(whole(k))
}

/// Names alike `name` among `known` (typos, case): the nearest few.
pub fn alike(name: &str, known: &[String]) -> Vec<String> {
    let n = name.to_lowercase();
    let len = n.chars().count();
    if len < 2 {
        return Vec::new();
    }
    let max = (len / 3).clamp(1, 3);
    let mut scored: Vec<(usize, &String)> = known
        .iter()
        .filter(|k| !k.eq_ignore_ascii_case(name) || *k != name)
        .filter_map(|k| {
            let kl = k.to_lowercase();
            let mut d = distance(&n, &kl);
            if d > max {
                // A part of the name: customer → customer_id, name →
                // customer_name (a typo's one letter off counts the same).
                if len >= 3 && kl.starts_with(&n) {
                    d = 1;
                } else if len >= 4 && kl.contains(&n) {
                    d = 2;
                } else {
                    return None;
                }
            }
            Some((d, k))
        })
        .collect();
    scored.sort_by_key(|(d, k)| (*d, k.len()));
    // Only the nearest ones (one letter off beats two).
    let best = scored.first().map_or(0, |x| x.0);
    let mut out: Vec<String> = Vec::new();
    for (_, k) in scored.into_iter().filter(|x| x.0 == best) {
        if !out.iter().any(|o| o.eq_ignore_ascii_case(k)) {
            out.push(k.clone());
        }
        if out.len() == 3 {
            break;
        }
    }
    out
}

/// Edits to make `a` of `b` (with swaps of neighbours).
fn distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in d.iter_mut().enumerate() {
        row[0] = i;
    }
    for j in 0..=b.len() {
        d[0][j] = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
            }
        }
    }
    d[a.len()][b.len()]
}

/// The error in plain words and where it is in `sql`: what the server
/// said, then — for a name it doesn't know — what the code around the
/// name says it is (an alias before a dot, a call, a table after FROM)
/// and what was meant.
pub fn understand(raw: &str, at: Option<usize>, sql: &str, rels: &[super::Relation], keys: &[super::Constraint], d: Dialect) -> (Plain, Option<Range<usize>>) {
    let mut p = explain(raw, d);
    let mut r = place(sql, at, &p, d);
    // Not one made plain: as the server said it, nothing guessed.
    if !p.known {
        return (p, r);
    }
    // The same name more than once (a UNION's sides, subqueries): where the
    // tables it's seen with lack it, not where they have it.
    if p.unknown && !rels.is_empty() {
        if let Some(nr) = r.clone().and_then(|rr| where_missing(sql, rr, rels, d)) {
            r = Some(nr);
        }
    }
    if p.unknown {
        if let Some(rr) = r.clone() {
            if let Some(nr) = in_context(&mut p, rr, sql, rels, d) {
                r = Some(nr);
            }
        }
    }
    add_guess(&mut p, sql, rels, d);
    // Too few / too many values for an INSERT's columns: how many of each,
    // which are missing.
    if counts_mismatch(&p, raw) {
        if let Some((hint, at)) = insert_counts(sql, rels, d) {
            p.hint = Some(hint);
            r = r.or(Some(at));
        }
    }
    let code = p.code.clone().unwrap_or_default();
    let has = |c: &[&str]| c.iter().any(|x| code == *x || code.ends_with(&format!(" {x}")));
    let low = raw.to_lowercase();
    // Not in GROUP BY: which of the list's columns aren't.
    if has(&["ORA-00979", "ORA-00937", "42803", "ERROR 1055", "NOT_AN_AGGREGATE"]) {
        if let Some(h) = group_by_missing(sql, r.as_ref().map(|r| r.start), d) {
            p.hint = Some(h);
        }
    }
    // Ambiguous: which of the query's tables have it.
    if has(&["ORA-00918", "42702", "ERROR 1052", "AMBIGUOUS_IDENTIFIER", "AMBIGUOUS_COLUMN_NAME"]) || low.contains("ambiguous column name") {
        let name = p.name.as_ref().map(|n| last_part(&n.0)).or_else(|| r.as_ref().and_then(|r| sql.get(r.clone())).map(|x| last_part(&x.replace('"', ""))));
        if let Some(n) = name {
            if let Some(h) = ambiguous_where(sql, &n, r.as_ref().map_or(0, |r| r.start), rels, d) {
                p.hint = Some(h);
            }
        }
    }
    // Keys: which columns, referring where.
    if let Some(h) = keys_said(&p, raw, sql, keys, d) {
        p.hint = Some(h);
    }
    // An empty value for a NOT NULL column an INSERT doesn't list.
    if has(&["ORA-01400", "23502", "ERROR 1364", "ERROR 1048"]) || low.contains("not null constraint failed") {
        if let Some((n, _)) = &p.name {
            if let Some(h) = not_listed(sql, &last_part(n), d) {
                p.hint = Some(h);
            }
        }
    }
    // Already there: the way round it here.
    if p.hint.is_none() && (has(&["ORA-00955", "42P07", "ERROR 1050", "TABLE_ALREADY_EXISTS"]) || low.contains("already exists") && d == Dialect::Sqlite) {
        p.hint = Some(match d {
            Dialect::Oracle => t("Возьмите другое имя или сначала DROP; представления и код — CREATE OR REPLACE", "Take another name or DROP it first; views and code: CREATE OR REPLACE").into(),
            _ => t("Напишите CREATE … IF NOT EXISTS или сначала DROP", "Write CREATE … IF NOT EXISTS, or DROP it first").into(),
        });
    }
    // A value too long: how long the column is.
    if has(&["22001"]) && p.hint.is_none() {
        if let Some(n) = raw.split('(').nth(1).and_then(|x| x.split(')').next()).filter(|x| x.chars().all(|c| c.is_ascii_digit())) {
            p.hint = Some(format!("{} {n} {}", t("Поле вмещает", "The column holds"), t("символов", "characters")));
        }
    }
    // A clause word put for another (ON for WHERE…): said, the one at the
    // error's place (or the only one) first.
    if !p.unknown {
        let slips = crate::sql::slips::slips(sql, d);
        let near = |s: &&crate::sql::slips::Slip| r.as_ref().is_some_and(|r| s.range.start <= r.end && r.start <= s.range.end);
        if let Some(sl) = slips.iter().find(near).or_else(|| (slips.len() == 1).then(|| &slips[0])) {
            p.hint = Some(sl.msg.clone());
            if r.is_none() {
                r = Some(sl.range.clone());
            }
        }
    }
    (p, r)
}

/// Aggregate functions' names (lower case; ClickHouse's start so too).
const AGGREGATES: &[&str] = &["count", "sum", "avg", "min", "max", "listagg", "string_agg", "array_agg", "group_concat", "stddev", "variance", "var_", "median", "any", "uniq", "grouparray", "groupuniqarray", "json_agg", "jsonb_agg", "json_object_agg", "bool_and", "bool_or", "every", "argmin", "argmax", "quantile", "corr", "covar", "percentile", "mode", "xmlagg", "collect", "bit_and", "bit_or", "bit_xor", "first_value", "last_value", "topk"];

/// A SELECT's list and GROUP BY (as token ranges), for the SELECT at `at`
/// (else the first with a GROUP BY): the list's items not grouped nor
/// aggregated, said.
fn group_by_missing(sql: &str, at: Option<usize>, d: Dialect) -> Option<String> {
    let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
    let up = |k: usize| toks.get(k).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    // Depth of each token.
    let mut depth = vec![0i32; toks.len()];
    let mut dd = 0;
    for (k, t) in toks.iter().enumerate() {
        if t.kind == Tk::Close {
            dd -= 1;
        }
        depth[k] = dd;
        if t.kind == Tk::Open {
            dd += 1;
        }
    }
    struct Sel {
        items: Vec<(usize, usize)>,
        group: Vec<(usize, usize)>,
        span: (usize, usize),
    }
    let mut sels = Vec::new();
    for k in 0..toks.len() {
        if up(k) != "SELECT" {
            continue;
        }
        let dz = depth[k];
        // Its end: the bracket closing it, or the text's end.
        let end = (k + 1..toks.len()).find(|&j| depth[j] < dz || (depth[j] == dz && j > k && matches!(up(j).as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS"))).unwrap_or(toks.len());
        let at_kw = |w: &str| (k + 1..end).find(|&j| depth[j] == dz && up(j) == w);
        let from = at_kw("FROM").unwrap_or(end);
        let cut = |a: usize, b: usize| -> Vec<(usize, usize)> {
            let mut out = Vec::new();
            let mut s0 = a;
            for j in a..b {
                if depth[j] == dz && toks[j].kind == Tk::Comma {
                    out.push((s0, j));
                    s0 = j + 1;
                }
            }
            if s0 < b {
                out.push((s0, b));
            }
            out
        };
        let mut a = k + 1;
        if matches!(up(a).as_str(), "DISTINCT" | "ALL" | "UNIQUE") {
            a += 1;
        }
        let items = cut(a, from);
        let group = match at_kw("GROUP") {
            Some(g) if up(g + 1) == "BY" => {
                let stop = (g + 2..end).find(|&j| depth[j] == dz && matches!(up(j).as_str(), "HAVING" | "ORDER" | "LIMIT" | "WINDOW" | "QUALIFY" | "FETCH" | "OFFSET" | "SETTINGS" | "FORMAT")).unwrap_or(end);
                cut(g + 2, stop)
            }
            _ => Vec::new(),
        };
        sels.push(Sel { items, group, span: (toks[k].start, toks.get(end.saturating_sub(1)).map_or(sql.len(), |t| t.end)) });
    }
    let text = |a: usize, b: usize| -> String { toks[a..b].iter().map(|t| t.text(sql).to_lowercase()).collect::<Vec<_>>().join(" ") };
    let sel = at
        .and_then(|p| sels.iter().filter(|s| s.span.0 <= p && p <= s.span.1).min_by_key(|s| s.span.1 - s.span.0))
        .or_else(|| sels.iter().find(|s| !s.group.is_empty()))
        .or(sels.first())?;
    let grouped: Vec<String> = sel.group.iter().map(|&(a, b)| text(a, b)).collect();
    let mut missing = Vec::new();
    for (n, &(a, b)) in sel.items.iter().enumerate() {
        // Without its alias.
        let mut e = b;
        if b >= a + 2 && matches!(toks[b - 1].kind, Tk::Word | Tk::Quoted) {
            if up(b - 2) == "AS" {
                e = b - 2;
            } else if matches!(toks[b - 2].kind, Tk::Word | Tk::Quoted | Tk::Close | Tk::Number | Tk::Str) {
                e = b - 1;
            }
        }
        let alias = (e < b).then(|| toks[b - 1].text(sql).to_lowercase());
        let agg = (a..e).any(|j| matches!(toks[j].kind, Tk::Word | Tk::Keyword) && toks.get(j + 1).is_some_and(|t| t.kind == Tk::Open) && AGGREGATES.iter().any(|g| toks[j].text(sql).to_lowercase().starts_with(g)));
        let window = (a..e).any(|j| up(j) == "OVER");
        let constant = (a..e).all(|j| matches!(toks[j].kind, Tk::Number | Tk::Str | Tk::Op | Tk::Open | Tk::Close | Tk::Param)) || (e == a + 1 && toks[a].text(sql) == "*");
        let expr = text(a, e);
        let pos = (n + 1).to_string();
        let in_group = grouped.iter().any(|g| *g == expr || Some(g) == alias.as_ref() || *g == pos);
        if !agg && !window && !constant && !in_group {
            missing.push(sql[toks[a].start..toks[e - 1].end].to_string());
        }
    }
    if missing.is_empty() {
        return None;
    }
    Some(format!(
        "{} {} — {}",
        t("Не в GROUP BY и не внутри агрегата:", "Neither in GROUP BY nor inside an aggregate:"),
        missing.join(", "),
        t("добавьте их в GROUP BY или оберните: max(…), count(…)", "add them to GROUP BY or wrap them: max(…), count(…)")
    ))
}

/// Which of the query's tables (at `at`) have column `name`.
fn ambiguous_where(sql: &str, name: &str, at: usize, rels: &[super::Relation], d: Dialect) -> Option<String> {
    let srcs = crate::sql::follow::sources_at(sql, d, at);
    let with: Vec<&(String, String)> = srcs.iter().filter(|(_, tb)| cols_of(rels, tb).is_some_and(|c| c.iter().any(|x| eq(x, name)))).collect();
    if with.len() < 2 {
        return None;
    }
    let own: Vec<(String, String)> = with.iter().map(|x| (*x).clone()).collect();
    Some(format!("«{name}» {} {} — {} {}.{name}", t("есть в", "is in"), listed(&own), t("напишите, например,", "write, say,"), own[0].0))
}

/// A key broken: which columns, referring where (from the schema's keys).
fn keys_said(p: &Plain, raw: &str, sql: &str, keys: &[super::Constraint], d: Dialect) -> Option<String> {
    let code = p.code.as_deref().unwrap_or("");
    // Oracle names it: "(SCHEMA.NAME)".
    let named = || raw.split('(').nth(1).and_then(|r| r.split(')').next()).map(|n| last_part(n)).and_then(|n| keys.iter().find(|k| eq(&k.name, &n)));
    let fk = |k: &super::Constraint| format!("{}.{} → {}.{}", k.table, k.cols.join(", "), k.ref_table, k.ref_cols.join(", "));
    match code {
        "ORA-02291" => named().filter(|k| !k.ref_table.is_empty()).map(|k| format!("{} {} — {} {} {}", t("Связь", "The key"), fk(k), t("в", "in"), k.ref_table, t("нет строки с таким значением", "there's no row with that value"))),
        "ORA-02292" => named().filter(|k| !k.ref_table.is_empty()).map(|k| format!("{} {} — {}", t("Связь", "The key"), fk(k), t("удалите сначала ссылающиеся строки (или ON DELETE CASCADE)", "delete the rows referring to it first (or ON DELETE CASCADE)"))),
        "ORA-00001" => named().map(|k| format!("{} {} ({})", t("Ключ", "The key"), k.name, k.cols.join(", "))),
        _ if raw.contains("FOREIGN KEY constraint failed") => {
            // SQLite names none: the changed table's keys.
            let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
            let up = |k: usize| toks.get(k).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
            let k = (0..toks.len()).find(|&k| matches!(up(k).as_str(), "INTO" | "UPDATE" | "FROM") )?;
            let table = toks.get(k + 1)?.text(sql).trim_matches('"').to_string();
            let fks: Vec<String> = keys.iter().filter(|c| !c.ref_table.is_empty() && (eq(&c.table, &table) || eq(&c.ref_table, &table))).map(|c| fk(c)).collect();
            (!fks.is_empty()).then(|| format!("{} {}", t("Связи:", "Keys:"), fks.join("; ")))
        }
        _ => None,
    }
}

/// An INSERT's column list without `col`: said.
fn not_listed(sql: &str, col: &str, d: Dialect) -> Option<String> {
    let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
    let up = |k: usize| toks.get(k).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    let ins = (0..toks.len()).find(|&k| up(k) == "INSERT")?;
    let open = (ins..toks.len().min(ins + 8)).find(|&k| toks[k].kind == Tk::Open && !matches!(up(k + 1).as_str(), "SELECT" | "WITH"))?;
    let close = (open..toks.len()).find(|&k| toks[k].kind == Tk::Close)?;
    let listed: Vec<String> = toks[open + 1..close].iter().filter(|t| matches!(t.kind, Tk::Word | Tk::Quoted | Tk::Keyword)).map(|t| crate::sql::unquote(t.text(sql)).to_string()).collect();
    (!listed.iter().any(|x| eq(x, col))).then(|| format!("{} «{col}» {}", t("Колонки", "Column"), t("нет в списке INSERT, а значения по умолчанию у неё нет — добавьте её со значением", "isn't in the INSERT's list and has no default: add it with a value")))
}

/// The error is an INSERT's values not matching its columns.
fn counts_mismatch(p: &Plain, raw: &str) -> bool {
    let low = raw.to_lowercase();
    matches!(p.code.as_deref(), Some("ORA-00947" | "ORA-00913" | "ERROR 1136")) || p.code.as_deref().is_some_and(|c| c.ends_with("NUMBER_OF_COLUMNS_DOESNT_MATCH")) || p.code.as_deref() == Some("42601") && (low.contains("insert has more") || low.contains("insert содержит больше")) || low.contains("column count doesn't match value count") || lite_counts(&low).is_some()
}

/// An INSERT's columns against its values: "the table has 9 columns, the
/// query gives 8; missing: MNTH_ID" — and the target's place.
fn insert_counts(sql: &str, rels: &[super::Relation], d: Dialect) -> Option<(String, Range<usize>)> {
    let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
    let up = |k: usize| toks.get(k).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    let name_of = |t: &Tok| -> String {
        match t.kind {
            Tk::Quoted => crate::sql::unquote(t.text(sql)).to_string(),
            _ => t.text(sql).to_string(),
        }
    };
    let ins = (0..toks.len()).find(|&k| up(k) == "INSERT" && up(k + 1) == "INTO")?;
    // The target: a[.b]
    let mut k = ins + 2;
    let t0 = k;
    let mut target = name_of(toks.get(k)?);
    while toks.get(k + 1).is_some_and(|t| t.kind == Tk::Dot) {
        target = format!("{target}.{}", name_of(toks.get(k + 2)?));
        k += 2;
    }
    let at = toks[t0].start..toks[k].end;
    k += 1;
    // Its own column list, else the table's columns (as known).
    let close = |from: usize| -> Option<usize> {
        let mut depth = 0;
        for (j, t) in toks.iter().enumerate().skip(from) {
            match t.kind {
                Tk::Open => depth += 1,
                Tk::Close => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(j);
                    }
                }
                _ => {}
            }
        }
        None
    };
    // The items of a list between `from` (its first token) and `to`, cut at
    // the top level's commas.
    let items = |from: usize, to: usize| -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let (mut depth, mut s) = (0, from);
        for j in from..to {
            match toks[j].kind {
                Tk::Open => depth += 1,
                Tk::Close => depth -= 1,
                Tk::Comma if depth == 0 => {
                    out.push((s, j));
                    s = j + 1;
                }
                _ => {}
            }
        }
        if s < to {
            out.push((s, to));
        }
        out
    };
    let mut target_cols: Vec<String> = Vec::new();
    let listed = toks.get(k).is_some_and(|t| t.kind == Tk::Open) && !matches!(up(k + 1).as_str(), "SELECT" | "WITH");
    if listed {
        let c = close(k)?;
        target_cols = items(k + 1, c).iter().map(|&(_, b)| name_of(&toks[b - 1])).collect();
        k = c + 1;
    } else if let Some(cols) = cols_of(rels, &target) {
        target_cols = cols.iter().map(|c| c.to_string()).collect();
    }
    if target_cols.is_empty() {
        return None;
    }
    // The values: VALUES (…), or a SELECT's list (a "*" over a subquery:
    // that one's list; over a table: its columns).
    fn select_list(toks: &[Tok], sql: &str, from: usize, rels: &[super::Relation], depth_guard: u8) -> Option<Vec<String>> {
        let up = |k: usize| toks.get(k).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
        let sel = (from..toks.len()).find(|&j| up(j) == "SELECT")?;
        let mut j = sel + 1;
        if matches!(up(j).as_str(), "DISTINCT" | "ALL" | "UNIQUE") {
            j += 1;
        }
        let start = j;
        let mut depth = 0;
        let mut end = toks.len();
        for q in start..toks.len() {
            match toks[q].kind {
                Tk::Open => depth += 1,
                Tk::Close => {
                    if depth == 0 {
                        end = q;
                        break;
                    }
                    depth -= 1
                }
                _ if depth == 0 && up(q) == "FROM" => {
                    end = q;
                    break;
                }
                _ => {}
            }
        }
        let mut items = Vec::new();
        let (mut dd, mut s) = (0, start);
        for q in start..end {
            match toks[q].kind {
                Tk::Open => dd += 1,
                Tk::Close => dd -= 1,
                Tk::Comma if dd == 0 => {
                    items.push((s, q));
                    s = q + 1;
                }
                _ => {}
            }
        }
        if s < end {
            items.push((s, end));
        }
        // "SELECT *" (or "x.*") alone: what it stands for.
        if items.len() == 1 && toks[items[0].1 - 1].text(sql) == "*" && depth_guard < 4 {
            if up(end) == "FROM" {
                if toks.get(end + 1).is_some_and(|t| t.kind == Tk::Open) {
                    return select_list(toks, sql, end + 2, rels, depth_guard + 1);
                }
                let t = toks.get(end + 1)?;
                let mut name = t.text(sql).to_string();
                let mut q = end + 1;
                while toks.get(q + 1).is_some_and(|t| t.kind == Tk::Dot) {
                    name = format!("{name}.{}", toks.get(q + 2)?.text(sql));
                    q += 2;
                }
                return cols_of(rels, &name).map(|c| c.iter().map(|x| x.to_string()).collect());
            }
            return None;
        }
        // Each item by its name: its alias, else its last word.
        Some(items.iter().map(|&(_, b)| {
            let last = &toks[b - 1];
            if last.kind == Tk::Quoted { crate::sql::unquote(last.text(sql)).to_string() } else { last.text(sql).to_string() }
        }).collect())
    }
    let values: Vec<String> = if up(k) == "VALUES" {
        let open = k + 1;
        let c = close(open)?;
        items(open + 1, c).iter().map(|_| String::new()).collect()
    } else {
        select_list(&toks, sql, k, rels, 0)?
    };
    let (n, v) = (target_cols.len(), values.len());
    if n == v {
        return None;
    }
    let whose = if listed { t("В списке колонок", "The column list has") } else { t("В таблице", "Table") };
    let mut h = if listed {
        format!("{whose} {n}, {} {v}", t("а значений", "values:"))
    } else {
        format!("{whose} {target} {} {n}, {} {v}", t("колонок", "columns:"), t("а значений в запросе", "values in the query:"))
    };
    if v < n {
        // Which aren't given (by name, where the values are named).
        let got: Vec<String> = values.iter().map(|x| x.to_lowercase()).collect();
        let named_any = target_cols.iter().any(|c| got.contains(&c.to_lowercase()));
        // (Named alike: by name; else in order, the last ones left.)
        let missing: Vec<&String> = if named_any { target_cols.iter().filter(|c| !got.contains(&c.to_lowercase())).collect() } else { target_cols[v..].iter().collect() };
        if !missing.is_empty() && missing.len() <= n - v + 2 {
            h += &format!(". {} {}", t("Не хватает:", "Missing:"), missing.iter().map(|c| c.as_str()).collect::<Vec<_>>().join(", "));
        }
        h += &format!(". {}", t("Добавьте значения или перечислите колонки: INSERT INTO t (кол1, кол2, …) SELECT …", "Add the values, or list the columns: INSERT INTO t (col1, col2, …) SELECT …"));
    } else {
        h += &format!(". {}", t("Лишние значения уберите или перечислите колонки: INSERT INTO t (кол1, кол2, …)", "Drop the extra values, or list the columns: INSERT INTO t (col1, col2, …)"));
    }
    Some((h, at))
}

/// Of a column name's places in `sql` (the one at `r` first), one where
/// it's surely missing, when at `r` it surely isn't.
fn where_missing(sql: &str, r: Range<usize>, rels: &[super::Relation], d: Dialect) -> Option<Range<usize>> {
    let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
    let k0 = toks.iter().position(|t| t.start <= r.start && r.start < t.end)?;
    let dotted_r = sql[r.clone()].contains('.');
    // The member's token (r may start at its qualifier).
    let m0 = if dotted_r && toks.get(k0 + 1).is_some_and(|t| t.kind == Tk::Dot) { k0 + 2 } else { k0 };
    let name = ident(sql, toks.get(m0)?)?;
    let qual = |k: usize| (k >= 2 && toks[k - 1].kind == Tk::Dot).then(|| ident(sql, &toks[k - 2])).flatten();
    let up = |k: usize| toks.get(k).map(|t| t.text(sql).to_ascii_uppercase()).unwrap_or_default();
    // Some(true): its tables there have it; Some(false): none has it.
    let has = |k: usize| -> Option<bool> {
        let srcs = crate::sql::follow::sources_at(sql, d, toks[k].start);
        match qual(k) {
            Some(q) => {
                let (_, tb) = srcs.iter().find(|(a, _)| eq(a, &q))?;
                cols_of(rels, tb).filter(|_| !tb.is_empty()).map(|c| c.iter().any(|c| eq(c, &name)))
            }
            None => {
                let known: Vec<Vec<&str>> = srcs.iter().map(|(_, tb)| cols_of(rels, tb).filter(|_| !tb.is_empty())).collect::<Option<_>>()?;
                (!known.is_empty()).then(|| known.iter().any(|c| c.iter().any(|c| eq(c, &name))))
            }
        }
    };
    if has(m0) != Some(true) {
        return None;
    }
    let want_q = qual(m0);
    let k = (0..toks.len()).find(|&k| {
        k != m0
            && ident(sql, &toks[k]).is_some_and(|w| eq(&w, &name))
            && !toks.get(k + 1).is_some_and(|t| matches!(t.kind, Tk::Open | Tk::Dot))
            && !matches!(up(k.wrapping_sub(1)).as_str(), "FROM" | "JOIN" | "INTO" | "UPDATE" | "AS")
            && qual(k).is_some() == want_q.is_some()
            && has(k) == Some(false)
    })?;
    Some(if dotted_r && qual(k).is_some() { toks[k - 2].start..toks[k].end } else { toks[k].start..toks[k].end })
}

fn eq(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b) || a.to_lowercase() == b.to_lowercase()
}

/// The known columns of table `name` (None: not known).
fn cols_of<'a>(rels: &'a [super::Relation], name: &str) -> Option<Vec<&'a str>> {
    let n = name.rsplit('.').next().unwrap_or(name);
    rels.iter().find(|r| eq(&r.name, n)).map(|r| r.cols.iter().map(|c| c.0.as_str()).collect())
}

/// A name the dictionary keeps in capitals (Oracle) as it's typed.
fn as_typed(d: Dialect, typed: &str, n: String) -> String {
    if d == Dialect::Oracle && !n.chars().any(|c| c.is_lowercase()) && typed.chars().any(|c| c.is_lowercase()) { n.to_lowercase() } else { n }
}

/// Names used in "(alias, table)" lists: "o (orders), c (customers)".
fn listed(srcs: &[(String, String)]) -> String {
    srcs.iter()
        .map(|(a, t)| if t.is_empty() || eq(a, t) { format!("«{a}»") } else { format!("«{a}» ({t})") })
        .collect::<Vec<_>>()
        .join(", ")
}

/// What the code around an unknown name says: which of an alias, a
/// column of an alias' table, a bare column, a function or a table it is,
/// the sentence for that and what was meant; the place to underline.
fn in_context(p: &mut Plain, r: Range<usize>, sql: &str, rels: &[super::Relation], d: Dialect) -> Option<Range<usize>> {
    let toks: Vec<Tok> = lex::lex(sql, d).into_iter().filter(|t| !t.trivia()).collect();
    let k = toks.iter().position(|t| t.start <= r.start && r.start < t.end)?;
    ident(sql, &toks[k])?;
    let is = |i: usize, kind: Tk| toks.get(i).is_some_and(|t| t.kind == kind);
    let star = |i: usize| toks.get(i).is_some_and(|t| t.text(sql) == "*");
    // The qualifier and the member: q.m, q.*, or m alone.
    let (q, m) = if is(k + 1, Tk::Dot) && (toks.get(k + 2).is_some_and(|t| ident(sql, t).is_some()) || star(k + 2)) {
        (Some(k), k + 2)
    } else if k >= 2 && is(k - 1, Tk::Dot) && ident(sql, &toks[k - 2]).is_some() {
        (Some(k - 2), k)
    } else {
        (None, k)
    };
    let first = q.unwrap_or(m);
    let word = |i: usize| ident(sql, &toks[i]).unwrap_or_else(|| toks[i].text(sql).to_string());
    let span = |i: usize| toks[i].start..toks[i].end;
    let call = is(m + 1, Tk::Open);
    let before = first.checked_sub(1).map(|i| toks[i].text(sql).to_ascii_uppercase()).unwrap_or_default();
    // (The tables its own part sees: a UNION's other side has its own.)
    let srcs = crate::sql::follow::sources_at(sql, d, toks[first].start);
    let plsql = toks.iter().any(|t| matches!(t.text(sql).to_ascii_uppercase().as_str(), "BEGIN" | "DECLARE"));
    let set = |p: &mut Plain, text: String, meant: Vec<String>, hint: Option<String>| {
        p.text = text;
        p.meant = meant;
        p.hint = hint;
    };

    // A table after FROM / JOIN …
    if matches!(before.as_str(), "FROM" | "JOIN" | "INTO" | "UPDATE" | "TABLE") && !call {
        let name = word(m);
        let other = rels.iter().find(|x| eq(&x.name, &name) && q.is_none_or(|q| !eq(&x.schema, &word(q))));
        let hint = other.map(|x| format!("{} «{}»: {}.{}", t("Такая таблица есть в схеме", "There's such a table in schema"), x.schema, x.schema, x.name));
        let names: Vec<String> = rels.iter().map(|x| if x.qualify { format!("{}.{}", x.schema, x.name) } else { x.name.clone() }).collect();
        let meant: Vec<String> = if hint.is_some() { Vec::new() } else { alike(&name, &names).into_iter().map(|n| as_typed(d, &name, n)).collect() };
        set(p, msg("Нет такой таблицы «{}»", "No table «{}»", &q.map_or(name.clone(), |q| format!("{}.{name}", word(q)))), if meant.is_empty() { p.meant.clone() } else { meant }, hint);
        return Some(toks[first].start..toks[m].end);
    }

    // A call: a function.
    if call {
        let name = word(m);
        let shown = q.map_or(name.clone(), |q| format!("{}.{name}", word(q)));
        let mut known: Vec<String> = crate::sql::functions(d).into_iter().map(str::to_string).collect();
        known.sort();
        known.dedup();
        // In the case it's typed in (ClickHouse's own names as they are).
        let cased = |f: String| match d {
            Dialect::ClickHouse => f,
            _ if name.chars().any(|c| c.is_lowercase()) => f.to_lowercase(),
            _ => f.to_uppercase(),
        };
        let meant: Vec<String> = if q.is_none() { alike(&name, &known).into_iter().map(cased).filter(|f| *f != name).collect() } else { Vec::new() };
        let col = srcs.iter().any(|(_, tb)| cols_of(rels, tb).is_some_and(|c| c.iter().any(|c| eq(c, &name))));
        let hint = col.then(|| format!("«{name}» — {}", t("это поле, а не функция: уберите скобки", "is a column, not a function: drop the brackets")));
        let server = std::mem::take(&mut p.meant);
        let hint = hint.or_else(|| p.hint.take().filter(|h| h.contains("ClickHouse")));
        set(p, msg("Нет такой функции «{}»", "No function «{}»", &shown), if meant.is_empty() { server } else { meant }, hint);
        return Some(span(m));
    }

    // q.m: is q the statement's table or alias?
    if let Some(qi) = q {
        let qn = word(qi);
        let found = srcs.iter().find(|(a, _)| eq(a, &qn)).or_else(|| srcs.iter().find(|(_, tb)| !tb.is_empty() && eq(tb, &qn)));
        let mname = word(m);
        let Some((alias, table)) = found else {
            // Not in the statement at all.
            if plsql || ["excluded", "new", "old"].iter().any(|x| eq(x, &qn)) {
                return None;
            }
            let aliases: Vec<String> = srcs.iter().map(|s| s.0.clone()).collect();
            let text = msg("В запросе нет таблицы или алиаса «{}»", "No table or alias «{}» in the statement", &qn);
            let meant: Vec<String>;
            if !star(m) {
                // The aliases whose tables have that column.
                let exact: Vec<String> = srcs.iter().filter(|(_, tb)| cols_of(rels, tb).is_some_and(|c| c.iter().any(|c| eq(c, &mname)))).map(|(a, _)| format!("{a}.{mname}")).collect();
                meant = if exact.is_empty() { alike(&qn, &aliases).into_iter().map(|a| format!("{a}.{mname}")).collect() } else { exact };
            } else {
                meant = alike(&qn, &aliases).into_iter().map(|a| format!("{a}.*")).collect();
            }
            let hint = if rels.iter().any(|x| eq(&x.name, &qn)) {
                Some(msg("Таблица «{}» в базе есть, но её нет в FROM этого запроса", "Table «{}» exists, but it's not in this statement's FROM", &qn))
            } else if !srcs.is_empty() {
                Some(format!("{} {}", t("В запросе есть:", "The statement has:"), listed(&srcs)))
            } else {
                None
            };
            set(p, text, meant, hint);
            return Some(span(qi));
        };
        if star(m) {
            return None;
        }
        let shown = if table.is_empty() || eq(alias, table) { format!("«{alias}»") } else { format!("«{table}» ({alias})") };
        match cols_of(rels, table).filter(|_| !table.is_empty()) {
            Some(cols) if !cols.iter().any(|c| eq(c, &mname)) => {
                let meant: Vec<String> = alike(&mname, &cols.iter().map(|c| c.to_string()).collect::<Vec<_>>()).into_iter().map(|c| format!("{alias}.{}", as_typed(d, &mname, c))).collect();
                // Or another table of the statement has it.
                let elsewhere = srcs.iter().find(|(a, tb)| !eq(a, alias) && cols_of(rels, tb).is_some_and(|c| c.iter().any(|c| eq(c, &mname))));
                let hint = elsewhere.map(|(a, tb)| format!("{} «{tb}»: {a}.{mname}", t("Такое поле есть у таблицы", "Table has such a column:")));
                let text = format!("{} {shown} {} «{mname}»", t("У таблицы", "Table"), t("нет поля", "has no column"));
                set(p, text, meant, hint);
            }
            _ => {
                let text = format!("{} {shown} {} «{mname}»", t("У", "Table"), t("нет поля", "has no column"));
                let server = std::mem::take(&mut p.meant);
                set(p, text, server, None);
            }
        }
        return Some(span(m));
    }

    // A bare name: a column of the statement's tables.
    let name = word(m);
    let many = srcs.len() > 1;
    let mut cols: Vec<(String, String)> = Vec::new();
    for (a, tb) in &srcs {
        for c in cols_of(rels, tb).unwrap_or_default() {
            cols.push((a.clone(), c.to_string()));
        }
    }
    let names: Vec<String> = cols.iter().map(|c| c.1.clone()).collect();
    let mut meant: Vec<String> = alike(&name, &names)
        .into_iter()
        .map(|c| match cols.iter().find(|(_, x)| *x == c) {
            Some((a, _)) if many => format!("{a}.{}", as_typed(d, &name, c)),
            _ => as_typed(d, &name, c),
        })
        .collect();
    if meant.is_empty() {
        meant = std::mem::take(&mut p.meant);
    }
    let mut hint = None;
    // "Bob" meant as a string.
    if toks[m].kind == Tk::Quoted && toks[m].text(sql).starts_with('"') && d != Dialect::ClickHouse {
        hint = Some(format!("{} '{name}'", t("Строки пишутся в одинарных кавычках:", "Strings take single quotes:")));
        meant.clear();
    } else if meant.is_empty() {
        // The column is in a table the statement doesn't name.
        if let Some(x) = rels.iter().find(|x| x.cols.iter().any(|c| eq(&c.0, &name)) && !srcs.iter().any(|(_, tb)| eq(tb, &x.name))) {
            // In the statement, but in another part of it (a UNION's other
            // side, a subquery).
            let elsewhere = crate::sql::follow::sources(sql, d).iter().any(|(_, tb)| eq(tb, &x.name));
            hint = Some(if elsewhere {
                format!("{} «{}» — {}", t("Такое поле есть у таблицы", "Table"), x.name, t("но она в другой части запроса (UNION, подзапрос)", "has it, but in another part of the statement (UNION, a subquery)"))
            } else {
                format!("{} «{}» — {}", t("Такое поле есть в таблице", "Table"), x.name, t("её нет в запросе", "has it, but it's not in the statement"))
            });
        }
    }
    set(p, msg("Нет такого поля «{}»", "No column «{}»", &name), meant, hint);
    Some(span(m))
}

/// A guess of our own when nothing's meant yet: names the database has
/// alike the one it doesn't know.
fn add_guess(p: &mut Plain, sql: &str, rels: &[super::Relation], d: Dialect) {
    if !p.meant.is_empty() || p.hint.is_some() || !p.unknown {
        return;
    }
    let Some((n, thing)) = &p.name else { return };
    let part = n.rsplit('.').next().unwrap_or(n).trim_matches('"');
    let known: Vec<String> = match thing {
        Thing::Column => {
            // Columns of the statement's tables first, else any.
            let words: Vec<String> = lex::lex(sql, d).iter().filter_map(|t| ident(sql, t)).map(|w| w.to_lowercase()).collect();
            let mine: Vec<String> = rels.iter().filter(|r| words.contains(&r.name.to_lowercase())).flat_map(|r| r.cols.iter().map(|c| c.0.clone())).collect();
            if mine.is_empty() { rels.iter().flat_map(|r| r.cols.iter().map(|c| c.0.clone())).collect() } else { mine }
        }
        Thing::Table => rels.iter().map(|r| r.name.clone()).collect(),
        Thing::Function => crate::sql::functions(d).into_iter().map(str::to_string).collect(),
        _ => return,
    };
    p.meant = alike(part, &known);
}

#[cfg(test)]
mod tests {
    #[test]
    fn insert_columns_against_values() {
        use crate::db::Relation;
        let table = Relation {
            schema: "NASIKOV".into(),
            name: "DETAILS".into(),
            cols: ["MNTH_ID", "CLNT_ID", "SUBS_ID", "AMOUNT", "START_TIME", "NAME_E", "RTPL_ID", "BRNC_ID", "CTYP_ID"].iter().map(|c| (c.to_string(), "NUMBER".to_string())).collect(),
            ..Default::default()
        };
        let rels = vec![table];
        let sql = "INSERT INTO nasikov.details\n  SELECT /*+ PARALLEL(4)*/ *\n    FROM (\n      SELECT bc.main_clnt_id clnt_id, bc.subs_id, bc.amount, bc.start_time, rp.name_e, bc.rtpl_id, ch.brnc_id, ch.ctyp_id\n        FROM calls bc JOIN rp ON 1 = 1\n      UNION ALL\n      SELECT c.clnt_id, c.subs_id, c.amount, c.navi_date, rp.name_e, sh.rtpl_id, ch.brnc_id, ch.ctyp_id FROM charges c\n    )";
        let (p, r) = super::understand("ORA-00947: not enough values", None, sql, &rels, &[], crate::sql::Dialect::Oracle);
        assert!(p.text.starts_with("Значений меньше") || p.text.starts_with("Fewer values"), "{}", p.text);
        let h = p.hint.unwrap();
        assert!(h.contains("9") && h.contains("8") && h.contains("Не хватает: MNTH_ID.") || h.contains("Missing: MNTH_ID."), "{h}");
        assert_eq!(&sql[r.unwrap()], "nasikov.details");
        // Its own column list, too many values.
        let (p, _) = super::understand("ORA-00913: too many values", None, "insert into details (mnth_id, clnt_id) values (1, 2, 3)", &rels, &[], crate::sql::Dialect::Oracle);
        let h = p.hint.unwrap();
        assert!(h.contains("2") && h.contains("3"), "{h}");
        // PostgreSQL's words, a table's "*".
        let (p, _) = super::understand("42601: INSERT has more target columns than expressions", None, "insert into details select * from (select 1 a, 2 b) x", &rels, &[], crate::sql::Dialect::Postgres);
        assert!(p.hint.is_some_and(|h| h.contains("9") && h.contains("2")));
        // Counts alike (another error): nothing said.
        assert!(super::insert_counts("insert into details (mnth_id) values (1)", &rels, crate::sql::Dialect::Oracle).is_none());
    }

    use super::*;

    fn r(sql: &str, s: &str) -> Range<usize> {
        let a = sql.find(s).unwrap();
        a..a + s.len()
    }

    #[test]
    fn clickhouse_clusters() {
        crate::i18n::set_ru(false);
        let d = Dialect::ClickHouse;
        let at = |sql: &str, r: Option<Range<usize>>| r.map(|r| sql[r].to_string());
        // A shard without the local table: said with the shard, the
        // Distributed table in the statement underlined.
        let sql = "select count() from orders o where o.total > 1";
        let (p, r) = understand("Code: 60. DB::Exception: Received from ch-2:9000. DB::Exception: Table default.orders_local does not exist. (UNKNOWN_TABLE)", None, sql, &[], &[], d);
        assert_eq!(p.host.as_deref(), Some("ch-2:9000"));
        assert!(p.text.starts_with("No table «default.orders_local»") && p.text.contains("ch-2:9000"), "{p:?}");
        assert!(p.hint.as_deref().is_some_and(|h| h.contains("ON CLUSTER")), "{p:?}");
        assert_eq!(at(sql, r).as_deref(), Some("orders"));
        // A column one shard lacks.
        let sql = "select id, discount from orders";
        let (p, r) = understand("Code: 47. DB::Exception: Received from ch-3:9000. DB::Exception: Missing columns: 'discount' while processing query: 'SELECT id, discount FROM default.orders_local', required columns: 'id' 'discount'. (UNKNOWN_IDENTIFIER)", None, sql, &[], &[], d);
        assert!(p.text.contains("discount") && p.text.contains("ch-3:9000") && p.hint.as_deref().is_some_and(|h| h.contains("ADD COLUMN")), "{p:?}");
        assert!(!p.unknown);
        assert_eq!(at(sql, r).as_deref(), Some("discount"));
        // ON CLUSTER failed on one server.
        let p = explain("Code: 57. DB::Exception: There was an error on [ch-2:9000]: Code: 57. DB::Exception: Table default.t already exists. (TABLE_ALREADY_EXISTS) (version 24.3.1.1). (TABLE_ALREADY_EXISTS)", d);
        assert!(p.text.starts_with("Table «default.t» already exists") && p.host.as_deref() == Some("ch-2:9000") && p.hint.as_deref().is_some_and(|h| h.contains("IF NOT EXISTS")), "{p:?}");
        // A shard without the table, as a server says it.
        let sql = "select * from remote('ch-2:9000', default, orders_local)";
        let (p, r) = understand("Code: 519. DB::NetException: All attempts to get table structure failed. Log: \n\nCode: 279. DB::NetException: All connection tries failed. Log: \n\nThere is no table `default`.`orders_local` on server: ch-2:9000\n\n. (ALL_CONNECTION_TRIES_FAILED) (version 26.10.3.7 (official build))\n\n. (NO_REMOTE_SHARD_AVAILABLE) (version 26.10.3.7 (official build))", None, sql, &[], &[], d);
        assert!(p.text == "No table «default.orders_local» (on server ch-2:9000)" && p.hint.as_deref().is_some_and(|h| h.contains("ON CLUSTER")), "{p:?}");
        assert_eq!(at(sql, r).as_deref(), Some("orders_local"));
        // Not let in on a shard.
        let p = explain("Code: 516. DB::Exception: Received from 127.0.0.2:9000. DB::Exception: default: Authentication failed: password is incorrect, or there is no user with such name\n\nIf you use ClickHouse Cloud, the password can be reset\n\n. (AUTHENTICATION_FAILED) (version 26.10.3.7 (official build))", d);
        assert!(p.text == "Wrong user name or password (on server 127.0.0.2:9000)" && p.hint.as_deref().is_some_and(|h| h.contains("remote_servers")), "{p:?}");
        // A shard out of reach.
        let p = explain("Code: 279. DB::Exception: All connection tries failed. Log: \n\nCode: 210. DB::NetException: Connection refused (ch-4:9000). (NETWORK_ERROR) (version 24.3.1.1)\n\n. (ALL_CONNECTION_TRIES_FAILED) (version 24.3.1.1)", d);
        assert!(p.text.contains("«ch-4:9000»") && p.hint.as_deref().is_some_and(|h| h.contains("skip_unavailable_shards")), "{p:?}");
        // No such cluster.
        let p = explain("Code: 701. DB::Exception: Requested cluster 'prod' not found. (CLUSTER_DOESNT_EXIST) (version 24.3.1.1)", d);
        assert!(p.text == "No cluster «prod»" && p.hint.as_deref().is_some_and(|h| h.contains("system.clusters")), "{p:?}");
        // A distributed IN without GLOBAL: that IN underlined.
        let sql = "select * from events where a global in (select 1) and user_id in (select id from users_dist)";
        let (p, r) = understand("Code: 288. DB::Exception: Double-distributed IN/JOIN subqueries is denied (distributed_product_mode = 'deny'). You may rewrite query to use local tables in subqueries, or use GLOBAL keyword, or set distributed_product_mode to suitable value. (DISTRIBUTED_IN_JOIN_SUBQUERY_DENIED)", None, sql, &[], &[], d);
        assert!(p.hint.as_deref().is_some_and(|h| h.contains("GLOBAL IN")), "{p:?}");
        assert_eq!(r, Some(sql.rfind(" in ").unwrap() + 1..sql.rfind(" in ").unwrap() + 3));
        let sql = "select * from events e left any join users_dist u on u.id = e.uid";
        let (_, r) = understand("Code: 288. DB::Exception: Double-distributed IN/JOIN subqueries is denied. (DISTRIBUTED_IN_JOIN_SUBQUERY_DENIED)", None, sql, &[], &[], d);
        assert_eq!(at(sql, r).as_deref(), Some("left any join"));
        // Replicas, Keeper, macros.
        assert!(explain("Code: 242. DB::Exception: Table is in readonly mode (replica path: /clickhouse/tables/01/t/replicas/r1). (TABLE_IS_READ_ONLY)", d).hint.is_some_and(|h| h.contains("RESTART REPLICA")));
        let p = explain("Code: 62. DB::Exception: No macro 'shard' in config while processing substitutions in '/clickhouse/tables/{shard}/t'. (SYNTAX_ERROR)", d);
        assert!(p.text.contains("«shard»") && p.hint.as_deref().is_some_and(|h| h.contains("system.macros")), "{p:?}");
    }

    #[test]
    fn the_right_place_of_a_name() {
        crate::i18n::set_ru(false);
        let d = Dialect::ClickHouse;
        // A column: not the table of that name, not its qualifier.
        let sql = "select g.id from price join goods g on g.price_id = price.id where price > 1";
        let (_, r) = understand("Code: 47. DB::Exception: Unknown expression identifier `price` in scope … (UNKNOWN_IDENTIFIER)", None, sql, &[], &[], d);
        assert_eq!(r.map(|r| r.start), Some(sql.rfind("price").unwrap()));
        // A table: where tables go.
        let sql = "select users.id, users from users";
        let (_, r) = understand("Code: 60. DB::Exception: Unknown table expression identifier 'users' in scope … (UNKNOWN_TABLE)", None, sql, &[], &[], d);
        assert_eq!(r.map(|r| r.start), Some(sql.rfind("users").unwrap()));
    }

    #[test]
    fn slips_said() {
        crate::i18n::set_ru(false);
        let sql = "select a, count(*) from t where count(*) > 1 group by a";
        let (p, r) = understand("42803: aggregate functions are not allowed in WHERE", Some(32), sql, &[], &[], Dialect::Postgres);
        assert!(p.hint.as_deref().is_some_and(|h| h.contains("HAVING")), "{p:?}");
        assert_eq!(r.map(|r| &sql[r]), Some("count"));
        let sql = "select * from orders on total > 1";
        let (p, _) = understand("42601: syntax error at or near \"on\"", Some(21), sql, &[], &[], Dialect::Postgres);
        assert!(p.hint.as_deref().is_some_and(|h| h.contains("WHERE")), "{p:?}");
        let sql = "select case when x = 1 then 'a' else 'b' and as k from dual";
        let (p, _) = understand("ORA-00905: missing keyword", None, sql, &[], &[], Dialect::Oracle);
        assert!(p.hint.as_deref().is_some_and(|h| h.contains("END")), "{p:?}");
    }

    #[test]
    fn postgres() {
        crate::i18n::set_ru(true);
        let sql = "select totl from zz";
        let p = explain("42703: столбец \"totl\" не существует\nHINT: Возможно, предполагалась ссылка на столбец \"zz.total\".", Dialect::Postgres);
        assert_eq!(p.code.as_deref(), Some("42703"));
        assert_eq!(p.text, "Нет такого поля «totl»");
        assert_eq!(p.sentence(), "Нет такого поля «totl» — может быть, «total»?");
        assert_eq!(place(sql, Some(7), &p, Dialect::Postgres), Some(r(sql, "totl")));
        let sql = "select z.totl from zz z";
        let p = explain("42703: столбец z.totl не существует\nHINT: Возможно, предполагалась ссылка на столбец \"z.total\".", Dialect::Postgres);
        assert_eq!(p.text, "Нет такого поля «z.totl»");
        assert_eq!(place(sql, Some(7), &p, Dialect::Postgres), Some(r(sql, "z.totl")));
        let p = explain("42883: функция lenght(text) не существует\nHINT: Функция с данными именем…", Dialect::Postgres);
        assert!(p.text.starts_with("Нет такой функции «lenght»"), "{}", p.text);
        let sql = "select * from zz where";
        let p = explain("42601: ошибка синтаксиса в конце", Dialect::Postgres);
        assert!(p.at_end);
        assert_eq!(place(sql, None, &p, Dialect::Postgres), Some(r(sql, "where")));
        let p = explain("23505: повторяющееся значение ключа нарушает ограничение уникальности \"zz_pkey\"\nКлюч \"(id)=(1)\" уже существует.", Dialect::Postgres);
        assert_eq!(p.text, "Такое значение уже есть (должно быть уникальным): id = 1");
        let sql = "select 'abc'::int";
        let p = explain("22P02: неверный синтаксис для типа integer: \"abc\"", Dialect::Postgres);
        assert_eq!(place(sql, Some(7), &p, Dialect::Postgres), Some(r(sql, "'abc'")));
    }

    #[test]
    fn clickhouse() {
        crate::i18n::set_ru(true);
        let p = explain("Code: 47. DB::Exception: Unknown expression identifier `totl`. Maybe you meant: ['total']. In scope SELECT totl FROM zz. (UNKNOWN_IDENTIFIER)", Dialect::ClickHouse);
        assert_eq!((p.code.as_deref(), p.sentence().as_str()), (Some("47 UNKNOWN_IDENTIFIER"), "Нет такого поля «totl» — может быть, «total»?"));
        let p = explain("Code: 46. DB::Exception: Function with name `lenght` does not exist. Maybe you meant: ['length']. In scope SELECT lenght(name) FROM zz. (UNKNOWN_FUNCTION)", Dialect::ClickHouse);
        assert_eq!(p.text, "Нет такой функции «lenght»");
        let p = explain("Code: 60. DB::Exception: Unknown table expression identifier 'zzz'. Maybe you meant default.zz? In scope SELECT * FROM zzz. (UNKNOWN_TABLE)", Dialect::ClickHouse);
        assert_eq!(p.sentence(), "Нет такой таблицы «zzz» — может быть, «default.zz»?");
        let sql = "select from where";
        let p = explain("Code: 62. DB::Exception: Syntax error: failed at position 26 (JSONCompactEachRowWithNamesAndTypes) (line 2, col 8): JSONCompactEachRowWithNamesAndTypes. Expected one of: token sequence, Dot, OR, AND, end of query. (SYNTAX_ERROR)", Dialect::ClickHouse);
        assert!(p.at_end);
        assert_eq!(place(sql, Some(25), &p, Dialect::ClickHouse), Some(r(sql, "where")));
        let p = explain("Code: 62. DB::Exception: Syntax error: failed at position 8 (fro) (line 1, col 8): fro x. Expected one of: FROM, WHERE, alias, token. (SYNTAX_ERROR) (version 25.1)", Dialect::ClickHouse);
        assert_eq!((p.text.as_str(), p.hint.as_deref()), ("Синтаксическая ошибка у «fro»", Some("Ожидалось: FROM, WHERE, alias")));
        let p = explain("Code: 215. DB::Exception: Column 'default.zz.total' is not under aggregate function and not in GROUP BY keys. In query SELECT total, count() FROM zz. (NOT_AN_AGGREGATE)", Dialect::ClickHouse);
        assert_eq!(p.name, Some(("total".into(), Thing::Column)));
        let p = explain("Code: 81. DB::Exception: Database nodb does not exist. (UNKNOWN_DATABASE)", Dialect::ClickHouse);
        assert_eq!(p.text, "Нет такой базы данных «nodb»");
        let p = explain("Code: 42. DB::Exception: Number of arguments for function plus doesn't match: passed 1, should be 2: In scope SELECT plus(1). (NUMBER_OF_ARGUMENTS_DOESNT_MATCH)", Dialect::ClickHouse);
        assert_eq!((p.text.as_str(), p.hint.as_deref()), ("Не то число аргументов у функции «plus»", Some("передано 1, нужно 2")));
    }

    #[test]
    fn oracle() {
        crate::i18n::set_ru(true);
        let sql = "select z.totl from dual z";
        let p = explain("OCI Error: ORA-00904: \"Z\".\"TOTL\": invalid identifier\nHelp: https://docs.oracle.com/error-help/db/ora-00904/", Dialect::Oracle);
        assert_eq!((p.code.as_deref(), p.text.as_str()), (Some("ORA-00904"), "Нет такого поля «TOTL»"));
        assert_eq!(place(sql, Some(7), &p, Dialect::Oracle), Some(r(sql, "totl")));
        let p = explain("OCI Error: ORA-00942: table or view \"ZAPROS\".\"ZZZ\" does not exist\nHelp: …", Dialect::Oracle);
        assert_eq!(p.text, "Нет таблицы или представления «ZZZ»");
        let p = explain("OCI Error: ORA-01722: unable to convert string value containing 'a' to a number: \nORA-03302: (ORA-01722 details) invalid string value: abc\nHelp: …", Dialect::Oracle);
        assert_eq!(p.text, "Строку «abc» не перевести в число");
        let p = explain("OCI Error: ORA-06550: line 1, column 7:\nPLS-00201: identifier 'NOSUCH' must be declared\nORA-06550: line 1, column 7:\nPL/SQL: Statement ignored", Dialect::Oracle);
        assert_eq!((p.code.as_deref(), p.text.as_str()), (Some("ORA-06550 PLS-00201"), "Не объявлено: «NOSUCH»"));
    }

    #[test]
    fn sqlite_and_guesses() {
        crate::i18n::set_ru(true);
        let sql = "select totl from orders";
        let rels = rels();
        let (p, at) = understand("no such column: totl in select totl from orders at offset 7", Some(7), sql, &rels, &[], Dialect::Sqlite);
        assert_eq!(p.sentence(), "Нет такого поля «totl» — может быть, «total»?");
        assert_eq!(at, Some(r(sql, "totl")));
        let p = explain("no such column: totl in select totl from orders at offset 7", Dialect::Sqlite);
        let u = explain("UNIQUE constraint failed: orders.id\n[SQLITE_CONSTRAINT_PRIMARYKEY]", Dialect::Sqlite);
        assert_eq!((u.code.as_deref(), u.text.as_str()), (Some("SQLITE_CONSTRAINT_PRIMARYKEY"), "Такое значение уже есть (должно быть уникальным): orders.id"));
        assert_eq!(place(sql, Some(7), &p, Dialect::Sqlite), Some(r(sql, "totl")));
        let p = explain("near \"form\": syntax error in select 1 form t at offset 9", Dialect::Sqlite);
        assert_eq!(p.text, "Синтаксическая ошибка у «form»");
        assert_eq!(alike("lenght", &["length".into(), "left".into(), "upper".into()]), vec!["length".to_string()]);
        // A part of the name.
        let cols: Vec<String> = ["id", "customer_id", "total", "created_at"].map(String::from).to_vec();
        assert_eq!(alike("customer", &cols), vec!["customer_id".to_string()]);
        assert_eq!(alike("created", &cols), vec!["created_at".to_string()]);
    }

    /// A UNION's lower side lacks the column: that side is named and lit,
    /// not the upper one (whatever place the server gave, or none).
    #[test]
    fn union_side_with_the_error() {
        crate::i18n::set_ru(true);
        let rels = rels();
        let second = |sql: &str, w: &str| {
            let a = sql.rfind(w).unwrap();
            a..a + w.len()
        };
        let sql = "select t.id, t.total from orders t\nunion all\nselect t.id, t.total from customers t";
        let at = sql.rfind("t.total").unwrap();
        let (p, r) = understand("42703: column t.total does not exist", Some(at), sql, &rels, &[], Dialect::Postgres);
        assert_eq!(p.sentence(), "У таблицы «customers» (t) нет поля «total»");
        assert_eq!(r, Some(second(sql, "total")));
        // No place given: the first «total» would be the upper one.
        let sql = "select o.id, o.note from orders o union all select o.id, o.note from customers o";
        let (p, r) = understand("no such column: o.note", None, sql, &rels, &[], Dialect::Sqlite);
        assert_eq!(p.sentence(), "У таблицы «customers» (o) нет поля «note»");
        assert_eq!(r, Some(second(sql, "note")));
        // MySQL points at the first name it finds.
        let sql = "select id, total from orders union all select id, total from customers";
        let (p, r) = understand("ERROR 1054 (42S22): Unknown column 'total' in 'field list'", Some(11), sql, &rels, &[], Dialect::MySql);
        assert_eq!(p.sentence(), "Нет такого поля «total»");
        assert_eq!(p.hint.as_deref(), Some("Такое поле есть у таблицы «orders» — но она в другой части запроса (UNION, подзапрос)"));
        assert_eq!(r, Some(second(sql, "total")));
        // A subquery's table isn't seen outside it.
        let sql = "select x.amount from (select p.amount from payments p) x join orders o on o.id = x.amount where o.amount > 1";
        let (p, r) = understand("42703: column o.amount does not exist", Some(sql.rfind("o.amount").unwrap()), sql, &rels, &[], Dialect::Postgres);
        assert_eq!(p.text, "У таблицы «orders» (o) нет поля «amount»");
        assert_eq!(r, Some(second(sql, "amount")));
        // Both sides fine where the server says: left as it is.
        let sql = "select id from orders union select id from customers";
        let (_, r) = understand("ERROR 1054 (42S22): Unknown column 'id' in 'field list'", Some(7), sql, &rels, &[], Dialect::MySql);
        assert_eq!(r, Some(7..9));
    }

    /// A shard lacks a table the query JOINs without GLOBAL (the shard's
    /// own statement shows the others went GLOBAL): said so, that JOIN lit.
    #[test]
    fn clickhouse_join_without_global() {
        crate::i18n::set_ru(true);
        let d = Dialect::ClickHouse;
        let raw = "Code: 60. DB::Exception: Received from clickhouse-2-bigdata:9000. DB::Exception: Unknown table expression identifier 'default.call_credits' in scope SELECT 1 AS n, __table1.CALL_ID AS id, __table8.dcpl_dcpl_id AS discount_id FROM default.CALLS_ALL_local AS __table1 GLOBAL ALL INNER JOIN _data_1178_4332 AS __table2 ON __table2.subs_id = __table1.SUBS_SUBS_ID GLOBAL ALL LEFT JOIN _data_5660_9622 AS __table6 ON (__table6.clnt_clnt_id = __table2.clnt_clnt_id) ALL INNER JOIN default.call_credits AS __table8 ON __table8.clcr_id = __table1.CLCR_CLCR_ID WHERE (__table1.IN_BALANCE__USD > 0). (UNKNOWN_TABLE)";
        let sql = "select 1 as n, c.CALL_ID as id, cc.dcpl_dcpl_id as discount_id\nfrom CALLS_ALL c\nglobal join subs s on s.subs_id = c.SUBS_SUBS_ID\nglobal left join clients k on k.clnt_clnt_id = s.clnt_clnt_id\njoin call_credits cc on cc.clcr_id = c.CLCR_CLCR_ID\nwhere c.IN_BALANCE__USD > 0\nunion all\nselect 2, 3, 4";
        let (p, r) = understand(raw, None, sql, &[], &[], d);
        assert_eq!(p.text, "Таблицы «call_credits» нет на сервере clickhouse-2-bigdata:9000 — а JOIN к ней без GLOBAL выполняет каждый шард сам");
        assert!(p.hint.as_deref().unwrap().starts_with("Напишите GLOBAL JOIN") && p.hint.as_deref().unwrap().contains("уже GLOBAL: 2"), "{:?}", p.hint);
        assert_eq!(r.map(|r| &sql[r]), Some("join call_credits"));
        // With its words and schema.
        let sql2 = "select * from CALLS_ALL c global join s on 1 = 1 all inner join default.call_credits cc on cc.clcr_id = c.CLCR_CLCR_ID";
        let (_, r) = understand(raw, None, sql2, &[], &[], d);
        assert_eq!(r.map(|r| &sql2[r]), Some("all inner join default.call_credits"));
        // Joined GLOBAL already: the shard's missing table as before.
        let g = raw.replace("ALL INNER JOIN default.call_credits", "GLOBAL ALL INNER JOIN default.call_credits");
        assert!(explain(&g, d).join_of.is_none());
    }

    fn rels() -> Vec<super::super::Relation> {
        let rel = |name: &str, cols: &[&str]| super::super::Relation { schema: "main".into(), name: name.into(), cols: cols.iter().map(|c| (c.to_string(), "int".into())).collect(), qualify: false, written: false };
        vec![rel("orders", &["id", "customer_id", "total", "note"]), rel("customers", &["id", "name", "email", "active"]), rel("payments", &["id", "amount", "paid_at"])]
    }

    /// What the code around an unknown name says, whatever the server's
    /// words: (statement, the server's text, its position) → (sentence,
    /// hint, underlined).
    #[test]
    fn names_in_context() {
        crate::i18n::set_ru(true);
        let rels = rels();
        let q = "select x.total, c.name from orders o join customers c on c.id = o.customer_id";
        let cases: &[(Dialect, &str, &str, Option<usize>, &str, Option<&str>, &str)] = &[
            // An alias that isn't there: the aliases with that column.
            (Dialect::Postgres, q, "42P01: missing FROM-clause entry for table \"x\"", Some(7), "В запросе нет таблицы или алиаса «x» — может быть, «o.total»?", Some("В запросе есть: «o» (orders), «c» (customers)"), "x"),
            (Dialect::Oracle, q, "ORA-00904: \"X\".\"TOTAL\": invalid identifier", Some(7), "В запросе нет таблицы или алиаса «x» — может быть, «o.total»?", Some("В запросе есть: «o» (orders), «c» (customers)"), "x"),
            (Dialect::Sqlite, q, "no such column: x.total", None, "В запросе нет таблицы или алиаса «x» — может быть, «o.total»?", Some("В запросе есть: «o» (orders), «c» (customers)"), "x"),
            // x.*: the alias is wrong, that's all.
            (Dialect::Sqlite, "select x.* from orders o", "no such table: x", None, "В запросе нет таблицы или алиаса «x»", Some("В запросе есть: «o» (orders)"), "x"),
            // A typo after a right alias: that table's columns.
            (Dialect::Postgres, "select o.totl from orders o", "42703: column o.totl does not exist", Some(7), "У таблицы «orders» (o) нет поля «totl» — может быть, «o.total»?", None, "totl"),
            // A column of the other table.
            (Dialect::Sqlite, "select o.name from orders o join customers c on c.id = o.customer_id", "no such column: o.name", None, "У таблицы «orders» (o) нет поля «name»", Some("Такое поле есть у таблицы «customers»: c.name"), "name"),
            // A bare column with a typo, two tables: with its alias.
            (Dialect::ClickHouse, "select amout from payments p join orders o on o.id = p.id", "Code: 47. DB::Exception: Unknown expression identifier `amout`. In scope … (UNKNOWN_IDENTIFIER)", Some(7), "Нет такого поля «amout» — может быть, «p.amount»?", None, "amout"),
            // In a table the statement doesn't name.
            (Dialect::Sqlite, "select email from orders", "no such column: email", None, "Нет такого поля «email»", Some("Такое поле есть в таблице «customers» — её нет в запросе"), "email"),
            // Looks like a call: a function (Oracle calls it an identifier).
            (Dialect::Oracle, "select lenght(note) from orders", "ORA-00904: \"LENGHT\": invalid identifier", Some(7), "Нет такой функции «lenght» — может быть, «length»?", None, "lenght"),
            (Dialect::Sqlite, "select note(1) from orders", "no such function: note", None, "Нет такой функции «note»", Some("«note» — это поле, а не функция: уберите скобки"), "note"),
            // After FROM: a table.
            (Dialect::Postgres, "select * from order o", "42601: syntax error at or near \"order\"", Some(14), "Синтаксическая ошибка у «order»", None, "order"),
            (Dialect::Postgres, "select * from ordrs o", "42P01: relation \"ordrs\" does not exist", Some(14), "Нет такой таблицы «ordrs» — может быть, «orders»?", None, "ordrs"),
            // "Bob" is a name, not a string.
            (Dialect::Postgres, "select * from customers where name = \"Bob\"", "42703: column \"Bob\" does not exist", Some(37), "Нет такого поля «Bob»", Some("Строки пишутся в одинарных кавычках: 'Bob'"), "\"Bob\""),
        ];
        for (d, sql, raw, at, sentence, hint, under) in cases {
            let (p, place) = understand(raw, *at, sql, &rels, &[], *d);
            assert_eq!(p.sentence(), *sentence, "{d:?} {sql}");
            assert_eq!(p.hint.as_deref(), *hint, "{d:?} {sql}");
            assert_eq!(place.map(|r| &sql[r]), Some(*under), "{d:?} {sql}");
        }
    }
}
