//! Snippets: a short word that unfolds into code. Their text may have
//! fields the caret goes through by Tab (`$1`, `${1:name}`; the same number
//! again: typed in all of them at once), where it stays at the end (`$0`),
//! and what's put in by itself: the picked text (`$SELECTION`), the date
//! (`$DATE`), the time (`$TIME`), the connection's user (`$USER`). A `$`
//! before anything else stays as it is (`DO $$`); `\$` is a `$` always.
//!
//! The program has its own for each database; one's own are kept in the
//! settings (a built-in one changed: an own one in its place).

use std::ops::Range;

use serde::{Deserialize, Serialize};

use crate::i18n::t;
use crate::sql::{Case, Dialect};

/// One's own snippet.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Snippet {
    /// What's typed for it.
    pub key: String,
    /// What it is (shown beside it).
    pub about: String,
    pub body: String,
    /// The databases it's for (none: all).
    pub dialects: Vec<Dialect>,
    /// The built-in one it's in place of.
    pub base: Option<String>,
}

/// The snippets of the settings: one's own, the built-in ones hidden.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Prefs {
    pub own: Vec<Snippet>,
    pub hidden: Vec<String>,
}

/// A built-in snippet: (its id, what's typed, its text, what it is in
/// Russian and English, its databases: none for all).
pub struct Builtin {
    pub id: &'static str,
    pub key: &'static str,
    pub body: &'static str,
    ru: &'static str,
    en: &'static str,
    pub dialects: &'static [Dialect],
}

impl Builtin {
    pub fn about(&self) -> &'static str {
        t(self.ru, self.en)
    }

    pub fn fits(&self, d: Dialect) -> bool {
        // (One for all databases gives way to the database's own of the word.)
        if self.dialects.is_empty() { !BUILTINS.iter().any(|b| b.key == self.key && b.dialects.contains(&d)) } else { self.dialects.contains(&d) }
    }
}

use Dialect::{ClickHouse as CH, MySql as MY, Oracle as ORA, Postgres as PG, Sqlite as LITE};

macro_rules! b {
    ($id:literal, $key:literal, $body:expr, $ru:literal, $en:literal, $d:expr) => {
        Builtin { id: $id, key: $key, body: $body, ru: $ru, en: $en, dialects: $d }
    };
}

pub const BUILTINS: &[Builtin] = &[
    b!("sel", "sel", "SELECT ${2:*}\n  FROM ${1:t}$0", "SELECT * FROM …", "SELECT * FROM …", &[]),
    b!("selc", "selc", "SELECT COUNT(*)\n  FROM ${1:t}$0", "SELECT COUNT(*) FROM …", "SELECT COUNT(*) FROM …", &[]),
    b!("selw", "selw", "SELECT ${3:*}\n  FROM ${1:t}\n WHERE ${2:1 = 1}$0", "SELECT … FROM … WHERE", "SELECT … FROM … WHERE", &[]),
    b!("case", "case", "CASE\n  WHEN ${1:cond} THEN ${2:a}\n  ELSE ${3:b}\nEND$0", "CASE WHEN … END", "CASE WHEN … END", &[]),
    b!("ins", "ins", "INSERT INTO ${1:t} (${2:cols})\nVALUES ($0)", "INSERT INTO … VALUES", "INSERT INTO … VALUES", &[]),
    b!("upd", "upd", "UPDATE ${1:t}\n   SET ${2:col} = ${3:value}\n WHERE $0", "UPDATE … SET … WHERE", "UPDATE … SET … WHERE", &[]),
    b!("del", "del", "DELETE FROM ${1:t}\n WHERE $0", "DELETE FROM … WHERE", "DELETE FROM … WHERE", &[]),
    b!("cte", "cte", "WITH ${1:q} AS (\n  ${SELECTION}$2\n)\nSELECT *\n  FROM $1$0", "WITH … AS (…); выделенное — внутрь", "WITH … AS (…); the pick goes inside", &[]),
    b!("lj", "lj", "LEFT JOIN ${1:t} ${2:x}\n  ON $2.${3:id} = $0", "LEFT JOIN … ON", "LEFT JOIN … ON", &[]),
    b!("grp", "grp", "SELECT ${2:col}, COUNT(*)\n  FROM ${1:t}\n GROUP BY $2\n ORDER BY 2 DESC$0", "сколько строк на каждое значение", "rows for each value", &[]),
    b!("dup", "dup", "SELECT ${2:col}, COUNT(*)\n  FROM ${1:t}\n GROUP BY $2\nHAVING COUNT(*) > 1$0", "повторяющиеся значения", "values found more than once", &[]),
    // Oracle.
    b!("ora-blk", "blk", "BEGIN\n  ${SELECTION}$0\nEXCEPTION\n  WHEN OTHERS THEN\n    ROLLBACK;\n    RAISE;\nEND;", "блок BEGIN … EXCEPTION … END; выделенное — внутрь", "a BEGIN … EXCEPTION … END block; the pick goes inside", &[ORA]),
    b!("ora-decl", "decl", "DECLARE\n  ${1:v_n} ${2:NUMBER};\nBEGIN\n  ${SELECTION}$0\nEND;", "анонимный блок с переменной", "an anonymous block with a variable", &[ORA]),
    b!("ora-forc", "forc", "FOR ${1:r} IN (\n  SELECT ${3:*}\n    FROM ${2:t}\n) LOOP\n  $0\nEND LOOP;", "цикл по строкам запроса", "a loop over a query's rows", &[ORA]),
    b!("ora-merge", "merge", "MERGE INTO ${1:target} t\nUSING ${2:source} s\n   ON (t.${3:id} = s.$3)\n WHEN MATCHED THEN\n   UPDATE SET t.${4:col} = s.$4\n WHEN NOT MATCHED THEN\n   INSERT (t.$3, t.$4) VALUES (s.$3, s.$4)$0;", "MERGE: обновить или вставить", "MERGE: update or insert", &[ORA]),
    b!("ora-proc", "proc", "CREATE OR REPLACE PROCEDURE ${1:p_name} (\n  ${2:p_id} IN NUMBER\n) IS\nBEGIN\n  $0NULL;\nEND $1;\n/", "процедура", "a procedure", &[ORA]),
    b!("ora-func", "func", "CREATE OR REPLACE FUNCTION ${1:f_name} (\n  ${2:p_id} IN NUMBER\n) RETURN ${3:NUMBER} IS\nBEGIN\n  RETURN $0NULL;\nEND $1;\n/", "функция", "a function", &[ORA]),
    b!("ora-pkg", "pkg", "CREATE OR REPLACE PACKAGE ${1:pkg_name} IS\n  PROCEDURE ${2:run};\nEND $1;\n/\nCREATE OR REPLACE PACKAGE BODY $1 IS\n  PROCEDURE $2 IS\n  BEGIN\n    $0NULL;\n  END $2;\nEND $1;\n/", "пакет: спецификация и тело", "a package: specification and body", &[ORA]),
    b!("ora-trg", "trg", "CREATE OR REPLACE TRIGGER ${1:trg_name}\n  BEFORE ${2:INSERT OR UPDATE} ON ${3:t}\n  FOR EACH ROW\nBEGIN\n  $0NULL;\nEND;\n/", "триггер на строку", "a row trigger", &[ORA]),
    b!("ora-put", "put", "DBMS_OUTPUT.PUT_LINE(${SELECTION}$0);", "вывод строки: DBMS_OUTPUT", "print a line: DBMS_OUTPUT", &[ORA]),
    b!("ora-top", "top", "SELECT ${2:*}\n  FROM ${1:t}\n FETCH FIRST ${3:10} ROWS ONLY$0", "первые N строк", "the first N rows", &[ORA]),
    // PostgreSQL.
    b!("pg-do", "do", "DO $$\nBEGIN\n  ${SELECTION}$0\nEND\n$$;", "анонимный блок DO $$ … $$", "an anonymous block DO $$ … $$", &[PG]),
    b!("pg-func", "func", "CREATE OR REPLACE FUNCTION ${1:f_name}(${2:p_id integer})\nRETURNS ${3:void}\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  $0\nEND;\n$$;", "функция на PL/pgSQL", "a PL/pgSQL function", &[PG]),
    b!("pg-proc", "proc", "CREATE OR REPLACE PROCEDURE ${1:p_name}(${2:p_id integer})\nLANGUAGE plpgsql\nAS $$\nBEGIN\n  $0\nEND;\n$$;", "процедура на PL/pgSQL", "a PL/pgSQL procedure", &[PG]),
    b!("pg-upsert", "upsert", "INSERT INTO ${1:t} (${2:id}, ${3:col})\nVALUES ($0)\nON CONFLICT ($2) DO UPDATE\n  SET $3 = EXCLUDED.$3;", "вставить или обновить: ON CONFLICT", "insert or update: ON CONFLICT", &[PG]),
    b!("pg-forr", "forr", "FOR ${1:r} IN\n  SELECT ${3:*}\n    FROM ${2:t}\nLOOP\n  $0\nEND LOOP;", "цикл по строкам запроса (PL/pgSQL)", "a loop over a query's rows (PL/pgSQL)", &[PG]),
    b!("pg-ret", "ret", "INSERT INTO ${1:t} (${2:cols})\nVALUES ($0)\nRETURNING ${3:id};", "вставка с RETURNING", "an insert with RETURNING", &[PG]),
    b!("pg-notice", "notice", "RAISE NOTICE '${1:%}', ${SELECTION}$0;", "сообщение: RAISE NOTICE", "a message: RAISE NOTICE", &[PG]),
    // MySQL.
    b!("my-upsert", "upsert", "INSERT INTO ${1:t} (${2:id}, ${3:col})\nVALUES ($0)\nON DUPLICATE KEY UPDATE $3 = VALUES($3);", "вставить или обновить: ON DUPLICATE KEY", "insert or update: ON DUPLICATE KEY", &[MY]),
    b!("my-proc", "proc", "CREATE PROCEDURE ${1:p_name}(IN ${2:p_id} INT)\nBEGIN\n  $0\nEND;", "процедура", "a procedure", &[MY]),
    b!("my-func", "func", "CREATE FUNCTION ${1:f_name}(${2:p_id} INT)\nRETURNS ${3:INT}\nDETERMINISTIC\nBEGIN\n  RETURN $0;\nEND;", "функция", "a function", &[MY]),
    b!("my-trg", "trg", "CREATE TRIGGER ${1:trg_name}\n  BEFORE ${2:INSERT} ON ${3:t}\n  FOR EACH ROW\nBEGIN\n  $0\nEND;", "триггер на строку", "a row trigger", &[MY]),
    // ClickHouse. (A plain UPDATE is refused by most of its tables.)
    b!("ch-upd", "upd", "ALTER TABLE ${1:t}\n  UPDATE ${2:col} = ${3:value}\n   WHERE $0;", "ALTER TABLE … UPDATE … WHERE", "ALTER TABLE … UPDATE … WHERE", &[CH]),
    b!("ch-mt", "mt", "CREATE TABLE ${1:t}\n(\n    ${2:id} UInt64,\n    $0\n)\nENGINE = MergeTree\nORDER BY $2;", "таблица MergeTree", "a MergeTree table", &[CH]),
    b!("ch-rmt", "rmt", "CREATE TABLE ${1:t}\n(\n    ${2:id} UInt64,\n    ${3:version} UInt64,\n    $0\n)\nENGINE = ReplacingMergeTree($3)\nORDER BY $2;", "таблица ReplacingMergeTree", "a ReplacingMergeTree table", &[CH]),
    b!("ch-mv", "mv", "CREATE MATERIALIZED VIEW ${1:mv_name}\nTO ${2:target}\nAS SELECT ${4:*}\n  FROM ${3:source}$0;", "материализованное представление", "a materialized view", &[CH]),
    b!("ch-parts", "parts", "SELECT partition, sum(rows) AS rows, formatReadableSize(sum(bytes_on_disk)) AS size\n  FROM system.parts\n WHERE active AND table = '${1:t}'\n GROUP BY partition\n ORDER BY partition$0", "партиции таблицы и их размер", "a table's partitions and their size", &[CH]),
    // SQLite.
    b!("lite-upsert", "upsert", "INSERT INTO ${1:t} (${2:id}, ${3:col})\nVALUES ($0)\nON CONFLICT ($2) DO UPDATE SET $3 = excluded.$3;", "вставить или обновить: ON CONFLICT", "insert or update: ON CONFLICT", &[LITE]),
    b!("lite-cols", "cols", "PRAGMA table_info(${1:t});$0", "колонки таблицы", "a table's columns", &[LITE]),
];

/// A snippet as offered: what's typed, what it is, its text, whether the
/// keywords in it take the case of the settings (the built-in ones).
#[derive(Clone, Debug, PartialEq)]
pub struct Snip {
    pub key: String,
    pub about: String,
    pub body: String,
    pub cased: bool,
}

/// The snippets for a database's code (none: any database's).
pub fn offered(p: &Prefs, d: Dialect) -> Vec<Snip> {
    let fits = |ds: &[Dialect]| ds.is_empty() || ds.contains(&d);
    let mut v: Vec<Snip> = p.own.iter().filter(|s| fits(&s.dialects) && !s.key.trim().is_empty()).map(|s| Snip { key: s.key.trim().to_string(), about: s.about.clone(), body: s.body.clone(), cased: false }).collect();
    for b in BUILTINS.iter().filter(|b| b.fits(d) && !p.hidden.iter().any(|h| h == b.id) && !p.own.iter().any(|s| s.base.as_deref() == Some(b.id))) {
        // (One's own of the same word goes first.)
        if !v.iter().any(|s| s.key == b.key) {
            v.push(Snip { key: b.key.into(), about: b.about().into(), body: b.body.into(), cased: true });
        }
    }
    v
}

/// What's put in by itself.
#[derive(Default)]
pub struct Vars<'a> {
    pub selection: &'a str,
    pub user: &'a str,
    /// The line's indent: each next line of the snippet gets it.
    pub indent: &'a str,
    /// The keywords' case (the built-in ones).
    pub case: Option<(Case, Dialect)>,
}

/// A snippet laid out: its text, its fields (by their order: $1, $2…, the
/// same number in all its places; $0 last, one empty place).
#[derive(Debug, PartialEq)]
pub struct Laid {
    pub text: String,
    pub stops: Vec<Vec<Range<usize>>>,
}

enum Piece {
    Text(String),
    Field(u32, Option<String>),
    Var(String, Option<String>),
}

const VARS: [&str; 4] = ["SELECTION", "DATE", "TIME", "USER"];

fn parse(body: &str) -> Vec<Piece> {
    parse_at(body).into_iter().map(|x| x.0).collect()
}

/// The pieces with where each is in the text.
fn parse_at(body: &str) -> Vec<(Piece, Range<usize>)> {
    let mut out: Vec<(Piece, Range<usize>)> = Vec::new();
    let mut lit_from = 0;
    let mut lit = String::new();
    let b = body.as_bytes();
    let mut i = 0;
    let flush = |lit: &mut String, out: &mut Vec<(Piece, Range<usize>)>, from: usize, to: usize| {
        if !lit.is_empty() {
            out.push((Piece::Text(std::mem::take(lit)), from..to));
        }
    };
    while i < body.len() {
        if body[i..].starts_with("\\$") {
            lit.push('$');
            i += 2;
            continue;
        }
        if b[i] == b'$' {
            let rest = &body[i + 1..];
            let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
            if digits > 0 {
                flush(&mut lit, &mut out, lit_from, i);
                out.push((Piece::Field(rest[..digits].parse().unwrap_or(0), None), i..i + 1 + digits));
                i += 1 + digits;
                lit_from = i;
                continue;
            }
            let name = rest.bytes().take_while(|c| c.is_ascii_uppercase() || *c == b'_').count();
            if name > 0 && VARS.contains(&&rest[..name]) {
                flush(&mut lit, &mut out, lit_from, i);
                out.push((Piece::Var(rest[..name].to_string(), None), i..i + 1 + name));
                i += 1 + name;
                lit_from = i;
                continue;
            }
            if let Some(inner) = rest.strip_prefix('{') {
                // ${1}, ${1:what}, ${NAME}, ${NAME:else}; "\}" a brace in it.
                let mut end = None;
                let mut k = 0;
                let ib = inner.as_bytes();
                while k < inner.len() {
                    if ib[k] == b'\\' && k + 1 < inner.len() && (ib[k + 1] == b'}' || ib[k + 1] == b'$') {
                        k += 2;
                        continue;
                    }
                    if ib[k] == b'}' {
                        end = Some(k);
                        break;
                    }
                    k += 1;
                }
                if let Some(e) = end {
                    let whole = &inner[..e];
                    let (head, def) = match whole.split_once(':') {
                        Some((h, d)) => (h, Some(d.replace("\\}", "}").replace("\\$", "$"))),
                        None => (whole, None),
                    };
                    if !head.is_empty() && head.bytes().all(|c| c.is_ascii_digit()) {
                        flush(&mut lit, &mut out, lit_from, i);
                        out.push((Piece::Field(head.parse().unwrap_or(0), def), i..i + 3 + e));
                        i += 2 + e + 1;
                        lit_from = i;
                        continue;
                    }
                    if VARS.contains(&head) {
                        flush(&mut lit, &mut out, lit_from, i);
                        out.push((Piece::Var(head.to_string(), def), i..i + 3 + e));
                        i += 2 + e + 1;
                        lit_from = i;
                        continue;
                    }
                }
            }
        }
        let c = body[i..].chars().next().unwrap();
        lit.push(c);
        i += c.len_utf8();
    }
    flush(&mut lit, &mut out, lit_from, body.len());
    out
}

/// The snippet's text with its keywords in the case wanted (its fields and
/// the rest as written).
pub fn cased_body(body: &str, case: Case, d: Dialect) -> String {
    let mut out = String::with_capacity(body.len());
    for (p, r) in parse_at(body) {
        match p {
            // (A "\$" stays one.)
            Piece::Text(_) => out.push_str(&cased(&body[r], case, d)),
            _ => out.push_str(&body[r]),
        }
    }
    out
}

/// Keywords in the case wanted (names and the rest as they are).
fn cased(s: &str, case: Case, d: Dialect) -> String {
    use crate::sql::lex::{self, Tk};
    let toks = lex::lex(s, d);
    let mut out = String::with_capacity(s.len());
    let mut at = 0;
    for tk in toks {
        out.push_str(&s[at..tk.start]);
        let w = tk.text(s);
        out.push_str(&if tk.kind == Tk::Keyword || w.eq_ignore_ascii_case("count") { case.apply(w) } else { w.to_string() });
        at = tk.end;
    }
    out.push_str(&s[at..]);
    out
}

/// The text of a picked piece, put in at a column: its own indent taken
/// off (the least of its lines'), that one given to the lines after the
/// first.
fn re_indented(sel: &str, indent: &str) -> String {
    let lines: Vec<&str> = sel.lines().collect();
    let least = lines.iter().skip(1).filter(|l| !l.trim().is_empty()).map(|l| l.len() - l.trim_start().len()).min().unwrap_or(0);
    let mut out = String::new();
    for (k, l) in lines.iter().enumerate() {
        if k > 0 {
            out.push('\n');
            if !l.trim().is_empty() {
                out.push_str(indent);
                out.push_str(&l[least.min(l.len() - l.trim_start().len())..]);
            }
        } else {
            out.push_str(l.trim_start());
        }
    }
    if sel.ends_with('\n') && !out.is_empty() {
        // (Its last line's end: the snippet goes on after it.)
    }
    out
}

/// The snippet's text laid out with what's put in by itself, the fields
/// found.
pub fn lay(body: &str, v: &Vars) -> Laid {
    let pieces = parse(body);
    // A field's text: the first one given for its number.
    let mut defaults: std::collections::HashMap<u32, String> = std::collections::HashMap::new();
    for p in &pieces {
        if let Piece::Field(n, Some(d)) = p {
            defaults.entry(*n).or_insert_with(|| d.clone());
        }
    }
    let mut text = String::new();
    let mut fields: std::collections::BTreeMap<u32, Vec<Range<usize>>> = std::collections::BTreeMap::new();
    let mut end: Option<usize> = None;
    // (A new line of the snippet: the place's indent first.)
    let put = |text: &mut String, s: &str| {
        let mut first = true;
        for part in s.split('\n') {
            if !first {
                text.push('\n');
                text.push_str(v.indent);
            }
            text.push_str(part);
            first = false;
        }
    };
    let line_indent = |text: &str| -> String {
        let ls = text.rfind('\n').map_or(0, |k| k + 1);
        text[ls..].chars().take_while(|c| *c == ' ' || *c == '\t').collect()
    };
    for p in pieces {
        match p {
            Piece::Text(s) => {
                let s = match v.case {
                    Some((c, d)) => cased(&s, c, d),
                    None => s,
                };
                put(&mut text, &s);
            }
            Piece::Field(0, _) => {
                if end.is_none() {
                    end = Some(text.len());
                }
            }
            Piece::Field(n, _) => {
                let at = text.len();
                let d = defaults.get(&n).cloned().unwrap_or_default();
                put(&mut text, &d);
                fields.entry(n).or_default().push(at..text.len());
            }
            Piece::Var(name, def) => {
                let val = match name.as_str() {
                    "SELECTION" => {
                        let ind = line_indent(&text);
                        re_indented(v.selection, &ind)
                    }
                    "DATE" => chrono::Local::now().format("%Y-%m-%d").to_string(),
                    "TIME" => chrono::Local::now().format("%H:%M:%S").to_string(),
                    "USER" => v.user.to_string(),
                    _ => String::new(),
                };
                let val = if val.is_empty() { def.unwrap_or_default() } else { val };
                if name == "SELECTION" {
                    // (Its lines have their indent already.)
                    text.push_str(&val);
                } else {
                    put(&mut text, &val);
                }
            }
        }
    }
    let end = end.unwrap_or(text.len());
    let mut stops: Vec<Vec<Range<usize>>> = fields.into_values().collect();
    stops.push(vec![end..end]);
    Laid { text, stops }
}

/// Where the text's changed from `old` to `new`: (old range, new range),
/// in order. None: too much changed to tell.
pub fn changes(old: &str, new: &str) -> Option<Vec<(Range<usize>, Range<usize>)>> {
    if old == new {
        return Some(Vec::new());
    }
    let pre = old.chars().zip(new.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum::<usize>();
    let suf = old[pre..].chars().rev().zip(new[pre..].chars().rev()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum::<usize>();
    let (oe, ne) = (old.len() - suf, new.len() - suf);
    let a: Vec<(usize, char)> = old[pre..oe].char_indices().collect();
    let b: Vec<(usize, char)> = new[pre..ne].char_indices().collect();
    let ob = |k: usize| pre + a.get(k).map_or(oe - pre, |x| x.0);
    let nb = |k: usize| pre + b.get(k).map_or(ne - pre, |x| x.0);
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return Some(vec![(pre..oe, pre..ne)]);
    }
    // Myers: the fewest letters taken out and put in.
    const MOST: usize = 400;
    let max = (n + m).min(MOST);
    let off = max as isize;
    let mut v = vec![0isize; 2 * max + 2];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut done = None;
    'd: for d in 0..=max as isize {
        trace.push(v.clone());
        let mut k = -d;
        while k <= d {
            let ki = (k + off) as usize;
            let mut x = if k == -d || k != d && v[ki - 1] < v[ki + 1] { v[ki + 1] } else { v[ki - 1] + 1 };
            let mut y = x - k;
            while (x as usize) < n && (y as usize) < m && a[x as usize].1 == b[y as usize].1 {
                x += 1;
                y += 1;
            }
            v[ki] = x;
            if x as usize >= n && y as usize >= m {
                done = Some(d);
                break 'd;
            }
            k += 2;
        }
    }
    let d_end = done?;
    // Back from the end: the pairs of letters kept.
    let mut keep: Vec<(usize, usize)> = Vec::new();
    let (mut x, mut y) = (n as isize, m as isize);
    for d in (1..=d_end).rev() {
        let v = &trace[d as usize];
        let k = x - y;
        let ki = (k + off) as usize;
        let prev_k = if k == -d || k != d && v[ki - 1] < v[ki + 1] { k + 1 } else { k - 1 };
        let px = v[(prev_k + off) as usize];
        let py = px - prev_k;
        while x > px && y > py {
            x -= 1;
            y -= 1;
            keep.push((x as usize, y as usize));
        }
        x = px;
        y = py;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        keep.push((x as usize, y as usize));
    }
    keep.reverse();
    // Between the kept ones: what changed.
    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    for &(ki, kj) in keep.iter().chain(std::iter::once(&(n, m))) {
        if ki > i || kj > j {
            out.push((ob(i)..ob(ki), nb(j)..nb(kj)));
        }
        i = ki + 1;
        j = kj + 1;
    }
    Some(out)
}

/// Where a place in the old text is in the new one. At a change's edge,
/// `right`: after what was put there.
pub fn moved(ch: &[(Range<usize>, Range<usize>)], at: usize, right: bool) -> usize {
    let mut d = 0isize;
    for (o, n) in ch {
        if at < o.start {
            break;
        }
        if at == o.start && o.is_empty() {
            return if right { n.end } else { n.start };
        }
        if at == o.start || at < o.end {
            return if at == o.start || !right { n.start } else { n.end };
        }
        d = n.end as isize - o.end as isize;
    }
    (at as isize + d) as usize
}

/// Snippets kept in a file (to give to others, or take theirs).
#[derive(Serialize, Deserialize)]
struct File {
    snippets: Vec<Snippet>,
}

pub fn to_json(list: &[Snippet]) -> String {
    serde_json::to_string_pretty(&File { snippets: list.to_vec() }).unwrap_or_default()
}

pub fn from_json(s: &str) -> Result<Vec<Snippet>, String> {
    serde_json::from_str::<File>(s).map(|f| f.snippets).map_err(|e| e.to_string())
}

/// Those taken in: new words added, the same word (for the same
/// databases) replaced. How many of each.
pub fn take_in(p: &mut Prefs, list: Vec<Snippet>) -> (usize, usize) {
    let (mut added, mut replaced) = (0, 0);
    for s in list.into_iter().filter(|s| !s.key.trim().is_empty()) {
        match p.own.iter_mut().find(|o| o.key == s.key && o.dialects == s.dialects) {
            Some(o) => {
                *o = s;
                replaced += 1;
            }
            None => {
                p.own.push(s);
                added += 1;
            }
        }
    }
    (added, replaced)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lay_s(body: &str) -> (String, Vec<Vec<String>>) {
        let l = lay(body, &Vars { indent: "  ", selection: "a\n    b", user: "SCOTT", case: None });
        let stops = l.stops.iter().map(|s| s.iter().map(|r| format!("{}..{}={}", r.start, r.end, &l.text[r.clone()])).collect()).collect();
        (l.text, stops)
    }

    #[test]
    fn fields_in_order_the_same_in_each_place() {
        let (text, stops) = lay_s("SELECT ${2:*}\nFROM ${1:t} x WHERE $1.id = $0");
        assert_eq!(text, "SELECT *\n  FROM t x WHERE t.id = ");
        assert_eq!(stops, vec![vec!["16..17=t".to_string(), "26..27=t".into()], vec!["7..8=*".into()], vec![format!("{0}..{0}=", text.len())]]);
    }

    #[test]
    fn dollars_stay_unless_they_mean_something() {
        assert_eq!(lay_s("DO $$ BEGIN $0 END $$;").0, "DO $$ BEGIN  END $$;");
        assert_eq!(lay_s("price \\$1, $USER, $user, ${2:a\\}b}").0, "price $1, SCOTT, $user, a}b");
        // No $0: the end.
        let (t, s) = lay_s("x");
        assert_eq!((t.as_str(), s), ("x", vec![vec!["1..1=".to_string()]]));
    }

    #[test]
    fn the_pick_goes_in_with_its_indent() {
        let (text, _) = lay_s("BEGIN\n  ${SELECTION}$0\nEND;");
        assert_eq!(text, "BEGIN\n    a\n    b\n  END;");
        let l = lay("BEGIN\n  ${SELECTION:NULL;}\nEND;", &Vars::default());
        assert_eq!(l.text, "BEGIN\n  NULL;\nEND;");
    }

    #[test]
    fn cased_in_its_own_text() {
        assert_eq!(cased_body("SELECT ${1:table} FROM $1 WHERE \\$x = 'Select'", Case::Lower, Dialect::Postgres), "select ${1:table} from $1 where \\$x = 'Select'");
    }

    #[test]
    fn keywords_cased_fields_not() {
        let l = lay("SELECT COUNT(*) FROM ${1:table}", &Vars { case: Some((Case::Lower, Dialect::Postgres)), ..Default::default() });
        assert_eq!(l.text, "select count(*) from table");
    }

    #[test]
    fn every_built_in_one_lays_out() {
        for b in BUILTINS {
            let l = lay(b.body, &Vars::default());
            assert!(!l.text.contains("${") && !l.text.contains("$1"), "{}: {}", b.id, l.text);
            assert_eq!(l.stops.last().unwrap().len(), 1, "{}", b.id);
            for d in Dialect::ALL {
                let keys: Vec<_> = BUILTINS.iter().filter(|x| x.fits(d)).map(|x| x.key).collect();
                let set: std::collections::BTreeSet<_> = keys.iter().collect();
                assert_eq!(set.len(), keys.len(), "{d:?}: a word twice: {keys:?}");
            }
        }
        assert_eq!(BUILTINS.iter().map(|b| b.id).collect::<std::collections::BTreeSet<_>>().len(), BUILTINS.len());
    }

    #[test]
    fn own_ones_first_and_in_place_of_built_in() {
        let mut p = Prefs::default();
        let o = offered(&p, Dialect::Oracle);
        assert!(o.iter().any(|s| s.key == "blk") && o.iter().any(|s| s.key == "sel"));
        assert!(!offered(&p, Dialect::Postgres).iter().any(|s| s.key == "blk"));
        p.hidden.push("sel".into());
        p.own.push(Snippet { key: "blk".into(), body: "mine".into(), dialects: vec![Dialect::Oracle], base: Some("ora-blk".into()), ..Default::default() });
        let o = offered(&p, Dialect::Oracle);
        assert!(!o.iter().any(|s| s.key == "sel"));
        let blk: Vec<_> = o.iter().filter(|s| s.key == "blk").collect();
        assert_eq!(blk.len(), 1);
        assert_eq!(blk[0].body, "mine");
    }

    #[test]
    fn changes_found_between_texts() {
        let ch = changes("select t from t where t.id", "select tab from tab where tab.id").unwrap();
        let new = "select tab from tab where tab.id";
        let got: Vec<String> = ch.iter().map(|(o, n)| format!("{o:?}+{}", &new[n.clone()])).collect();
        assert_eq!(got, ["8..8+ab", "15..15+ab", "23..23+ab"]);
        // Letters of two bytes.
        let ch = changes("а = а", "дом = дом").unwrap();
        assert_eq!(ch.len(), 2, "{ch:?}");
        assert_eq!(changes("x", "x").unwrap(), vec![]);
    }

    #[test]
    fn places_moved_by_the_changes() {
        let old = "a t b";
        let new = "a tab b";
        let ch = changes(old, new).unwrap();
        // The field "t" (2..3): its end after what's typed at it.
        assert_eq!((moved(&ch, 2, false), moved(&ch, 3, true)), (2, 5));
        // A place after it, before or after what's put at its start.
        assert_eq!(moved(&ch, 4, true), 6);
        let ch = changes("ab", "aXb").unwrap();
        assert_eq!((moved(&ch, 1, false), moved(&ch, 1, true)), (1, 2));
        // Taken out around it.
        let ch = changes("a table b", "a b").unwrap();
        assert_eq!((moved(&ch, 2, false), moved(&ch, 7, true)), (2, 2));
    }

    #[test]
    fn kept_in_a_file_and_taken_back() {
        let mut p = Prefs::default();
        let s = Snippet { key: "x".into(), about: "икс".into(), body: "SELECT $0".into(), dialects: vec![Dialect::MySql], base: None };
        let json = to_json(&[s.clone()]);
        let back = from_json(&json).unwrap();
        assert_eq!(back, vec![s.clone()]);
        assert_eq!(take_in(&mut p, back.clone()), (1, 0));
        assert_eq!(take_in(&mut p, back), (0, 1));
        assert!(from_json("{").is_err());
    }
}
