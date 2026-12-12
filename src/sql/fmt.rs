//! SQL laid out river style: clause words end where SELECT does (the
//! "river"), lists go on below with a leading comma, AND / OR start lines
//! of their own on the river, JOIN keeps its ON, a subquery sits two in
//! from its clause with the same rules inside; WITH starts the line, its
//! queries two in and each next one at ", name AS ("; CREATE TABLE has a
//! column to a line two in, commas leading. Keywords and built-in
//! functions in capitals (then put in the case the settings ask for).
//! Taken from listok's code-block tidier, fed by this crate's lexer.

use std::ops::Range;

use super::lex::{self, Tk};
use super::{Case, Dialect};

const RIVER: usize = 6;

/// How a statement is laid out (set for the time of one `format`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Style {
    /// Clause words right-aligned on a "river" (else at the left, items
    /// `indent` in from it).
    river: bool,
    /// Commas start lines (else end them).
    leading_commas: bool,
    /// Spaces a level goes in (CASE's WHENs, a table's columns, subqueries).
    indent: usize,
    /// A line longer than this: a long item's call or chain goes over
    /// several lines (0: never).
    wrap: usize,
    /// A statement this short stays on one line (0: never).
    one_line: usize,
    /// A call or window longer than this goes over several lines, however
    /// long the line (0: only by `wrap`).
    split: usize,
    /// SELECT's optimizer hint /*+ … */ ends its line.
    break_hint: bool,
    /// SELECT DISTINCT ends its line.
    break_distinct: bool,
    /// In brackets: a space before / after a comma, after ( and before ).
    comma_before: bool,
    comma_after: bool,
    pad_open: bool,
    pad_close: bool,
    /// A long IN (…) as a block of rows and columns (else a value a line).
    square_in: bool,
}

thread_local! {
    static STYLE: std::cell::Cell<Style> = const { std::cell::Cell::new(Style { river: true, leading_commas: true, indent: 2, wrap: 0, one_line: 0, split: 0, break_hint: false, break_distinct: false, comma_before: false, comma_after: true, pad_open: false, pad_close: false, square_in: false }) };
}

fn style() -> Style {
    STYLE.with(|s| s.get())
}

fn ind() -> usize {
    style().indent
}

const KEYWORDS: &[&str] = &[
    "ADD", "ALL", "ALTER", "AND", "ANY", "AS", "ASC", "BETWEEN", "BY", "CASCADE", "CASE", "CHECK", "COLUMN", "CONFLICT", "CONSTRAINT", "CREATE", "CROSS", "CURRENT_DATE", "CURRENT_TIMESTAMP", "DEFAULT", "DELETE", "DESC",
    "DISTINCT", "DO", "DROP", "ELSE", "END", "EXCEPT", "EXISTS", "FALSE", "FETCH", "FILTER", "FIRST", "FOLLOWING", "FOR", "FOREIGN", "FROM", "FULL", "GROUP", "HAVING", "IF", "ILIKE", "IN", "INDEX", "INNER", "INSERT",
    "INTERSECT", "INTERVAL", "INTO", "IS", "JOIN", "KEY", "LAST", "LATERAL", "LEFT", "LIKE", "LIMIT", "NATURAL", "NOT", "NOTHING", "NULL", "NULLS", "OFFSET", "ON", "OR", "ORDER", "OUTER", "OVER", "PARTITION",
    "PRECEDING", "PRIMARY", "RANGE", "RECURSIVE", "REFERENCES", "RETURNING", "RIGHT", "ROWS", "SELECT", "SET", "TABLE", "THEN", "TO", "TRUE", "UNBOUNDED", "UNION", "UNIQUE", "UPDATE", "USING", "VALUES", "VIEW",
    "WHEN", "WHERE", "WINDOW", "WITH",
];

const FUNCTIONS: &[&str] = &[
    "ABS", "ARRAY_AGG", "AVG", "BOOL_AND", "BOOL_OR", "CAST", "CEIL", "CEILING", "CHAR_LENGTH", "COALESCE", "CONCAT", "CONCAT_WS", "CONVERT", "COUNT", "CUME_DIST", "DATE", "DATE_PART", "DATE_TRUNC", "DATEADD",
    "DATEDIFF", "DENSE_RANK", "EXP", "EXTRACT", "FIRST_VALUE", "FLOOR", "FORMAT", "GENERATE_SERIES", "GREATEST", "GROUP_CONCAT", "IFNULL", "IIF", "INITCAP", "ISNULL", "JSON_AGG", "JSON_BUILD_OBJECT",
    "JSONB_AGG", "JSONB_BUILD_OBJECT", "LAG", "LAST_VALUE", "LEAD", "LEAST", "LEFT", "LENGTH", "LN", "LOG", "LOWER", "LPAD", "LTRIM", "MAX", "MIN", "MOD", "NOW", "NTILE", "NULLIF", "NVL", "PERCENT_RANK",
    "POSITION", "POWER", "RANK", "REGEXP_REPLACE", "REPLACE", "REVERSE", "RIGHT", "ROUND", "ROW_NUMBER", "RPAD", "RTRIM", "SIGN", "SPLIT_PART", "SQRT", "STDDEV", "STRING_AGG", "STRFTIME", "SUBSTR", "SUBSTRING",
    "SUM", "TO_CHAR", "TO_DATE", "TO_TIMESTAMP", "TRIM", "TRUNC", "UPPER", "VARIANCE",
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum K {
    Word,
    Keyword,
    Func,
    Text,
    Open,
    Close,
    Comma,
    Semi,
    Dot,
    Op,
    LineComment,
    BlockComment,
}

#[derive(Clone, Debug)]
struct Tok {
    k: K,
    s: String,
    /// First on its line in the source.
    own: bool,
}

fn tokens(src: &str, d: Dialect) -> Vec<Tok> {
    let mut out: Vec<Tok> = Vec::new();
    let mut own = true;
    for t in lex::lex(src, d) {
        let text = t.text(src);
        let k = match t.kind {
            Tk::Space => {
                if text.contains('\n') {
                    own = true;
                }
                continue;
            }
            Tk::LineComment => K::LineComment,
            Tk::BlockComment => K::BlockComment,
            Tk::Str => K::Text,
            Tk::Open if text == "(" => K::Open,
            Tk::Close if text == ")" => K::Close,
            Tk::Comma => K::Comma,
            Tk::Semi => K::Semi,
            Tk::Dot => K::Dot,
            Tk::Open | Tk::Close | Tk::Op | Tk::Slash | Tk::Other => K::Op,
            _ => K::Word,
        };
        let s = if k == K::LineComment { text.trim_end().to_string() } else { text.to_string() };
        out.push(Tok { k, s, own: std::mem::take(&mut own) });
    }
    // Capitals: keywords; built-in functions where they're called; not
    // after a dot (t.date is a column).
    for j in 0..out.len() {
        if out[j].k != K::Word || (j > 0 && out[j - 1].k == K::Dot) {
            continue;
        }
        let up = out[j].s.to_uppercase();
        if d == Dialect::ClickHouse && up == "DEFAULT" && ch_default_is_name(&out, j) {
            continue;
        }
        // (CROSS APPLY (…) is no call.)
        let apply = up == "APPLY" && j > 0 && matches!(out[j - 1].s.to_uppercase().as_str(), "CROSS" | "OUTER");
        let called = out.get(j + 1).is_some_and(|t| t.k == K::Open) && !apply;
        if called && (FUNCTIONS.contains(&up.as_str()) || super::functions(d).iter().any(|f| f.eq_ignore_ascii_case(&up))) {
            // ClickHouse's functions are case-sensitive: kept as written.
            let s = if d == Dialect::ClickHouse { out[j].s.clone() } else { up };
            out[j] = Tok { k: K::Func, s, ..out[j].clone() };
        } else if KEYWORDS.contains(&up.as_str()) || (!called && super::is_keyword(&up, d)) {
            out[j] = Tok { k: K::Keyword, s: up, ..out[j].clone() };
        }
    }
    // A sign before a number with no operand before it stays on it: -12.
    let mut j = 0;
    while j + 1 < out.len() {
        let unary = out[j].k == K::Op
            && matches!(out[j].s.as_str(), "-" | "+")
            && (j == 0
                || matches!(out[j - 1].k, K::Open | K::Comma | K::Op)
                || out[j - 1].k == K::Keyword
                    && matches!(
                        out[j - 1].s.as_str(),
                        "SELECT" | "THEN" | "ELSE" | "WHEN" | "AND" | "OR" | "NOT" | "RETURN" | "IN" | "BETWEEN" | "BY" | "VALUES" | "IS" | "LIKE" | "WHERE" | "ON" | "SET" | "LIMIT" | "OFFSET" | "DEFAULT" | "INTERVAL" | "HAVING"
                    ))
            && out[j + 1].k == K::Word
            && out[j + 1].s.starts_with(|c: char| c.is_ascii_digit() || c == '.');
        if unary {
            let num = out.remove(j + 1);
            out[j] = Tok { k: K::Word, s: format!("{}{}", out[j].s, num.s), own: out[j].own };
        }
        j += 1;
    }
    out
}

/// Tokens with parentheses gathered into groups.
#[derive(Clone, Debug)]
enum Node {
    T(Tok),
    Group(Vec<Node>),
}

fn tree(toks: &[Tok], i: &mut usize) -> Vec<Node> {
    let mut out = Vec::new();
    while *i < toks.len() {
        let t = &toks[*i];
        *i += 1;
        match t.k {
            K::Open => out.push(Node::Group(tree(toks, i))),
            K::Close => return out,
            _ => out.push(Node::T(t.clone())),
        }
    }
    out
}

/// A call or window `len` long (brackets in), starting at column `col`:
/// too long for its line, or longer than the style lets a construct be.
fn too_long(col: usize, len: usize) -> bool {
    let st = style();
    (st.wrap > 0 && col + len > st.wrap) || (st.split > 0 && len > st.split)
}

fn is_kw(n: Option<&Node>, w: &str) -> bool {
    matches!(n, Some(Node::T(t)) if t.k == K::Keyword && t.s == w)
}

fn is_subquery(g: &[Node]) -> bool {
    let first = g.iter().find(|n| !matches!(n, Node::T(t) if matches!(t.k, K::LineComment | K::BlockComment)));
    is_kw(first, "SELECT") || is_kw(first, "WITH") || matches!(first, Some(Node::Group(inner)) if is_subquery(inner))
}

/// A group on one line, in its brackets: (a, b), the spaces as the style
/// has them (a query's own commas stay usual).
fn bracket(g: &[Node]) -> String {
    let st = style();
    let body = inline_with(g, !is_subquery(g));
    if body.is_empty() {
        return "()".into();
    }
    format!("({}{body}{})", if st.pad_open { " " } else { "" }, if st.pad_close { " " } else { "" })
}

fn bracket_len(g: &[Node]) -> usize {
    bracket(g).chars().count()
}

/// Nodes written on one line.
fn inline(nodes: &[Node]) -> String {
    inline_with(nodes, false)
}

/// `args`: they're in brackets, their commas spaced as the style has it.
fn inline_with(nodes: &[Node], args: bool) -> String {
    let st = style();
    let mut s = String::new();
    let mut prev: Option<&Node> = None;
    for n in nodes {
        let piece = match n {
            // On one line a -- comment would hide what follows it.
            Node::T(t) if t.k == K::LineComment => format!("/* {} */", t.s.trim_start_matches('-').trim()),
            Node::T(t) => t.s.clone(),
            Node::Group(g) => bracket(g),
        };
        if let Some(p) = prev {
            let comma = |n: &Node| args && matches!(n, Node::T(t) if t.k == K::Comma);
            if if comma(n) { st.comma_before } else if comma(p) { st.comma_after } else { space_between(p, n) } {
                s.push(' ');
            }
        }
        s += &piece;
        prev = Some(n);
    }
    s
}

fn space_between(prev: &Node, cur: &Node) -> bool {
    let pk = match prev {
        Node::T(t) => Some(t),
        Node::Group(_) => None,
    };
    match cur {
        Node::T(t) if matches!(t.k, K::Comma | K::Semi | K::Dot) => false,
        Node::T(t) if t.k == K::Op && t.s == "::" => false,
        // f(x) but IN (1, 2), AS (…).
        Node::Group(_) => !matches!(pk, Some(t) if matches!(t.k, K::Word | K::Func)),
        _ => !matches!(pk, Some(t) if t.k == K::Dot || (t.k == K::Op && t.s == "::")),
    }
}

/// Lines being written: each with its text.
struct Out {
    lines: Vec<String>,
    cur: String,
    /// The next start() goes on this line (a subquery right after its "(").
    cont: bool,
}

impl Out {
    fn flush(&mut self) {
        let l = self.cur.trim_end().to_string();
        if !l.trim().is_empty() {
            self.lines.push(l);
        }
        self.cur.clear();
    }

    fn start(&mut self, indent: usize) {
        if std::mem::take(&mut self.cont) {
            let n = self.col();
            if n < indent {
                self.cur += &" ".repeat(indent - n);
            }
            return;
        }
        self.flush();
        self.cur = " ".repeat(indent);
    }

    /// The column the next char goes to.
    fn col(&self) -> usize {
        self.cur.chars().count()
    }

    /// Writes a word (a space before it if asked); returns its column.
    fn word(&mut self, w: &str, space: bool) -> usize {
        if space && !self.cur.trim().is_empty() && !self.cur.ends_with(' ') && !self.cur.ends_with('(') {
            self.cur.push(' ');
        }
        let c = self.col();
        self.cur += w;
        c
    }
}

/// Subqueries and CASEs this short stay on one line.
const INLINE_MAX: usize = 50;
/// A WHEN … THEN longer than this has its THEN on a line of its own.
const WHEN_MAX: usize = 60;

/// The clause a keyword starts, with the words it takes along
/// (GROUP BY, LEFT OUTER JOIN, UNION ALL…). None: not a clause.
fn clause_at(nodes: &[Node], i: usize) -> Option<Vec<String>> {
    let Some(Node::T(t)) = nodes.get(i) else { return None };
    if t.k != K::Keyword {
        return None;
    }
    let w = |k: usize| match nodes.get(i + k) {
        Some(Node::T(t)) if t.k == K::Keyword => Some(t.s.as_str()),
        _ => None,
    };
    let s = t.s.as_str();
    let prev = i.checked_sub(1).and_then(|k| match nodes.get(k) {
        Some(Node::T(t)) => Some((t.k, t.s.as_str())),
        _ => None,
    });
    let words: Vec<&str> = match s {
        // MySQL's upsert: one clause.
        "ON" if w(1) == Some("DUPLICATE") && w(2) == Some("KEY") && w(3) == Some("UPDATE") => vec!["ON", "DUPLICATE", "KEY", "UPDATE"],
        "UPDATE" if prev.is_some_and(|p| p.1 == "KEY") => return None,
        // VALUES(col) after "=": MySQL's function, not the clause.
        "VALUES" if prev.is_some_and(|p| matches!(p.0, K::Op | K::Comma | K::Open)) => return None,
        "SELECT" | "FROM" | "WHERE" | "HAVING" | "LIMIT" | "OFFSET" | "VALUES" | "SET" | "RETURNING" | "WITH" | "WINDOW" | "JOIN" | "UPDATE" | "PREWHERE" | "QUALIFY" | "SETTINGS" => vec![s],
        "GROUP" | "ORDER" | "PARTITION" if w(1) == Some("BY") => vec![s, "BY"],
        "UNION" | "INTERSECT" | "EXCEPT" | "MINUS" => {
            if w(1) == Some("ALL") {
                vec![s, "ALL"]
            } else {
                vec![s]
            }
        }
        "INSERT" if w(1) == Some("INTO") => vec![s, "INTO"],
        "DELETE" if w(1) == Some("FROM") => vec![s, "FROM"],
        // LEFT OUTER JOIN, GLOBAL ANY LEFT JOIN, LEFT ARRAY JOIN, ASOF JOIN,
        // CROSS / OUTER APPLY…: the words before JOIN go along.
        _ if super::join_word(s) => {
            let mut k = 0;
            while w(k).is_some_and(super::join_word) {
                k += 1;
            }
            match w(k) {
                Some("JOIN") => {}
                Some("APPLY") if k == 1 && matches!(s, "CROSS" | "OUTER") => {}
                _ => return None,
            }
            (0..=k).filter_map(w).collect()
        }
        _ => return None,
    };
    Some(words.into_iter().map(String::from).collect())
}

/// Where a clause's word starts: on the river, but WITH at the statement's
/// start (its queries two in from it).
fn clause_indent(base: usize, lead: &str) -> usize {
    if lead == "WITH" || !style().river { base } else { (base + RIVER).saturating_sub(lead.len()).max(base) }
}

/// Clauses whose commas start lines (a list).
fn is_list(c: &str) -> bool {
    matches!(c, "SELECT" | "GROUP BY" | "ORDER BY" | "SET" | "RETURNING" | "WITH" | "FROM" | "VALUES" | "INSERT INTO" | "PARTITION BY")
}

/// Clauses whose AND / OR start lines.
fn breaks_logic(c: &str) -> bool {
    matches!(c, "WHERE" | "HAVING" | "PREWHERE" | "QUALIFY") || c.ends_with("JOIN")
}

/// A CASE … END from nodes[i] (nested ones inside): the index of its END.
fn case_end(nodes: &[Node], i: usize) -> usize {
    let mut depth = 0;
    for (k, n) in nodes.iter().enumerate().skip(i) {
        if is_kw(Some(n), "CASE") {
            depth += 1;
        } else if is_kw(Some(n), "END") {
            depth -= 1;
            if depth == 0 {
                return k;
            }
        }
    }
    nodes.len() - 1
}

/// A long CASE: WHENs two in from CASE (THEN below its WHEN if long),
/// ELSE with them, END under CASE.
fn case_block(nodes: &[Node], at: usize, out: &mut Out) {
    let inner = &nodes[1..nodes.len().saturating_sub(1)];
    // Split at this CASE's own WHEN / THEN / ELSE.
    let mut parts: Vec<(String, Vec<Node>)> = vec![(String::new(), Vec::new())];
    let mut depth = 0;
    for n in inner {
        if is_kw(Some(n), "CASE") {
            depth += 1;
        } else if is_kw(Some(n), "END") {
            depth -= 1;
        }
        match n {
            Node::T(t) if depth == 0 && t.k == K::Keyword && matches!(t.s.as_str(), "WHEN" | "THEN" | "ELSE") => parts.push((t.s.clone(), Vec::new())),
            _ => parts.last_mut().unwrap().1.push(n.clone()),
        }
    }
    // CASE x WHEN …: the operand stays by CASE.
    if !parts[0].1.is_empty() {
        out.word(&inline(&parts[0].1), true);
    }
    let mut k = 1;
    while k < parts.len() {
        let (kw, body) = &parts[k];
        if kw == "WHEN" && parts.get(k + 1).is_some_and(|(t, _)| t == "THEN") {
            let when = format!("WHEN {}", inline(body));
            let then = format!("THEN {}", inline(&parts[k + 1].1));
            out.start(at + ind());
            if when.chars().count() + 1 + then.chars().count() <= WHEN_MAX {
                out.cur += &format!("{when} {then}");
            } else {
                out.cur += &when;
                out.start(at + ind());
                out.cur += &then;
            }
            k += 2;
            continue;
        }
        out.start(at + ind());
        out.cur += &format!("{kw} {}", inline(body));
        k += 1;
    }
    out.start(at);
    out.cur += "END";
}

/// A call's argument on its own line from `col`: as is, or (too long,
/// with a CASE in it) its CASE laid out as a block.
fn argument(a: &[Node], col: usize, out: &mut Out) {
    let whole = inline(a);
    let long = too_long(col, whole.chars().count()) || whole.chars().count() > INLINE_MAX;
    if !long || !a.iter().any(|n| is_kw(Some(n), "CASE")) {
        out.cur += &whole;
        return;
    }
    let mut i = 0;
    while i < a.len() {
        let space = i > 0 && space_between(&a[i - 1], &a[i]);
        if is_kw(Some(&a[i]), "CASE") {
            let j = case_end(a, i);
            let at = out.word("CASE", space);
            case_block(&a[i..=j], at, out);
            i = j + 1;
            continue;
        }
        let piece = match &a[i] {
            Node::T(t) => t.s.clone(),
            Node::Group(g) => bracket(g),
        };
        out.word(&piece, space);
        i += 1;
    }
}

/// A list's values in rows and columns, about as many of each (fewer
/// columns where the line hasn't the room), the columns even; numbers to
/// the right of theirs.
fn square(args: &[Vec<Node>], col: usize, comma: &str) -> Vec<String> {
    let items: Vec<String> = args.iter().map(|a| inline(a)).collect();
    let len = |s: &str| s.chars().count();
    let numbers = items.iter().all(|s| s.trim_start_matches(['-', '+']).starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    let gap = if style().comma_after { " " } else { "" };
    let sep = comma.len() + gap.len();
    let wrap = style().wrap;
    let widths = |n: usize| -> Vec<usize> { (0..n).map(|c| items.iter().skip(c).step_by(n).map(|s| len(s)).max().unwrap_or(0)).collect() };
    let mut n = (1..).find(|n| n * n >= items.len()).unwrap_or(1);
    // (The last one's comma is in the line too.)
    while n > 1 && wrap > 0 && col + widths(n).iter().sum::<usize>() + sep * (n - 1) + comma.len() > wrap {
        n -= 1;
    }
    let w = widths(n);
    let mut out = Vec::new();
    for (r, row) in items.chunks(n).enumerate() {
        let mut line = String::new();
        for (c, s) in row.iter().enumerate() {
            let fill = " ".repeat(w[c] - len(s));
            let last = r * n + c + 1 == items.len();
            let mark = if last { "" } else { comma };
            let cell = if numbers { format!("{fill}{s}{mark}{gap}") } else { format!("{s}{mark}{gap}{fill}") };
            line += &cell;
        }
        out.push(line.trim_end().to_string());
    }
    out
}

fn has_subquery(g: &[Node]) -> bool {
    g.iter().any(|n| matches!(n, Node::Group(x) if is_subquery(x) || has_subquery(x)))
}

fn has_line_comment(g: &[Node]) -> bool {
    g.iter().any(|n| match n {
        Node::T(t) => t.k == K::LineComment,
        Node::Group(x) => has_line_comment(x),
    })
}

/// A statement from column `base`; `anchor`: where what opened it starts
/// (its bracket's FROM / JOIN / operator, or the bracket), for comments.
fn statement(nodes: &[Node], base: usize, anchor: usize, out: &mut Out) {
    let mut clause = String::new();
    // Where a clause's word and its items start (commas go two before items).
    let mut clause_left = base;
    let mut item = base;
    // Just after the clause's words; the column of the last thing written.
    let mut fresh = false;
    let mut last_col = base;
    let mut between = false;
    let mut i = 0;
    let mut first = true;
    // CREATE TABLE t (…): its columns one to a line, two in from CREATE.
    let mut columns = is_kw(nodes.first(), "CREATE") && nodes.iter().take(8).any(|n| is_kw(Some(n), "TABLE"));
    // Right after SELECT: its hint and DISTINCT, maybe each ending a line.
    let mut head = false;
    while i < nodes.len() {
        if let Some(words) = clause_at(nodes, i) {
            let lead = &words[0];
            let indent = clause_indent(base, lead);
            out.start(indent);
            let phrase = words.join(" ");
            out.cur += &phrase;
            clause_left = indent;
            // Items' further lines: under the first (river), or a level in.
            item = if style().river { indent + phrase.len() + 1 } else { indent + ind() };
            let set_ops = matches!(lead.as_str(), "UNION" | "INTERSECT" | "EXCEPT" | "MINUS");
            head = lead == "SELECT";
            clause = phrase;
            i += words.len();
            first = false;
            fresh = true;
            between = false;
            // UNION stands on a line of its own.
            if set_ops {
                out.flush();
            }
            continue;
        }
        let n = &nodes[i];
        if head {
            match n {
                Node::T(t) if t.k == K::BlockComment && t.s.starts_with("/*+") => {
                    out.word(&t.s, true);
                    if style().break_hint {
                        out.start(item);
                    }
                    i += 1;
                    continue;
                }
                Node::T(t) if t.k == K::Keyword && matches!(t.s.as_str(), "DISTINCT" | "UNIQUE") => {
                    out.word(&t.s, true);
                    i += 1;
                    // DISTINCT ON (a, b)
                    if let (true, Some(Node::Group(g))) = (is_kw(nodes.get(i), "ON"), nodes.get(i + 1)) {
                        out.word("ON", true);
                        out.word(&bracket(g), true);
                        i += 2;
                    }
                    if style().break_distinct {
                        out.start(item);
                    }
                    continue;
                }
                _ => head = false,
            }
        }
        if first && !matches!(n, Node::T(t) if matches!(t.k, K::LineComment | K::BlockComment)) {
            out.start(base);
            first = false;
        }
        match n {
            Node::T(t) if t.k == K::Comma && is_list(&clause) => {
                if style().leading_commas {
                    // WITH's next query: its comma at WITH's start.
                    out.start(if clause == "WITH" { clause_left } else { item.saturating_sub(2) });
                    out.cur += ", ";
                } else {
                    out.cur.push(',');
                    out.start(if clause == "WITH" { clause_left } else { item });
                }
            }
            Node::Group(g) if columns && clause.is_empty() && !is_subquery(g) => {
                columns = false;
                out.word("(", true);
                let mut part: Vec<Node> = Vec::new();
                let mut k = 0;
                let column = |part: &mut Vec<Node>, out: &mut Out, k: &mut usize| {
                    if !part.is_empty() {
                        let st = style();
                        if !st.leading_commas && *k > 0 {
                            out.cur.push(',');
                        }
                        out.start(base);
                        out.cur += &if st.leading_commas {
                            format!("{}{}", if *k == 0 { " " } else { "," }, " ".repeat(st.indent.saturating_sub(1)))
                        } else {
                            " ".repeat(st.indent)
                        };
                        out.cur += &inline(part);
                        part.clear();
                        *k += 1;
                    }
                };
                for n in g {
                    match n {
                        Node::T(t) if t.k == K::Comma => column(&mut part, out, &mut k),
                        // On a line of its own: there, two in.
                        Node::T(t) if matches!(t.k, K::LineComment | K::BlockComment) && t.own => {
                            column(&mut part, out, &mut k);
                            out.flush();
                            out.lines.push(format!("{}{}", " ".repeat(base + ind()), t.s));
                        }
                        // After a column (or its comma): at its line's end.
                        Node::T(t) if t.k == K::LineComment => {
                            column(&mut part, out, &mut k);
                            out.word(&t.s, true);
                        }
                        _ => part.push(n.clone()),
                    }
                }
                column(&mut part, out, &mut k);
                out.start(base);
                out.cur.push(')');
            }
            Node::T(t) if t.k == K::Keyword && (t.s == "AND" || t.s == "OR") && breaks_logic(&clause) && !(between && t.s == "AND") => {
                out.start(if style().river { (base + RIVER).saturating_sub(t.s.len()) } else { clause_left + ind() });
                out.cur += &t.s;
                out.cur.push(' ');
            }
            // A comment on a line of its own: with what it's in — the clause
            // it's before, or the one it's inside, or at a bracket's start
            // with what opened the bracket.
            Node::T(t) if matches!(t.k, K::LineComment | K::BlockComment) && (t.own || out.cur.trim().is_empty()) => {
                // Right after a bare "(": the bracket ends its line then.
                let after_open = std::mem::take(&mut out.cont);
                let next = (i + 1..nodes.len()).find(|&j| !matches!(&nodes[j], Node::T(t) if matches!(t.k, K::LineComment | K::BlockComment)));
                let col = match next.and_then(|j| clause_at(nodes, j)) {
                    _ if clause.is_empty() => anchor,
                    Some(words) => clause_indent(base, &words[0]),
                    None => clause_left,
                };
                let line = format!("{}{}", " ".repeat(col), t.s);
                let pending = out.cur.trim();
                if (pending.is_empty() || pending == ",") && !after_open {
                    // Above the line being started (", " stays for what follows).
                    out.lines.push(line);
                } else {
                    out.flush();
                    out.lines.push(line);
                    out.cur = " ".repeat(item);
                }
            }
            Node::T(t) if t.k == K::LineComment => {
                if out.cur.trim() == "," && !out.lines.is_empty() {
                    // "a, -- note": the note stays with a, the comma goes on.
                    let last = out.lines.last_mut().unwrap();
                    *last += " ";
                    *last += &t.s;
                } else {
                    out.word(&t.s, true);
                    let cont = std::mem::take(&mut out.cont);
                    out.flush();
                    out.cur = " ".repeat(if cont { 0 } else { item });
                }
            }
            Node::T(t) if t.k == K::Keyword && t.s == "CASE" => {
                let j = case_end(nodes, i);
                let whole = inline(&nodes[i..=j]);
                let space = i > 0 && !out.cur.ends_with(", ") && !out.cur.ends_with('(');
                if whole.chars().count() <= INLINE_MAX && !has_line_comment(&nodes[i..=j]) {
                    last_col = out.word(&whole, space);
                } else {
                    let at = out.word("CASE", space);
                    last_col = at;
                    case_block(&nodes[i..=j], at, out);
                }
                i = j + 1;
                fresh = false;
                continue;
            }
            Node::Group(g) if is_subquery(g) && (has_subquery(g) || has_line_comment(g) || bracket_len(g) > INLINE_MAX || ((clause == "WITH" || (clause.is_empty() && is_kw(nodes.first(), "CREATE"))) && i > 0 && is_kw(Some(&nodes[i - 1]), "AS"))) => {
                let prev = if i > 0 { Some(&nodes[i - 1]) } else { None };
                // CREATE … AS (query): two in from CREATE.
                let create_as = clause.is_empty() && is_kw(nodes.first(), "CREATE") && is_kw(prev, "AS");
                let opened_by_clause = fresh && (clause == "FROM" || clause.ends_with("JOIN") || clause.ends_with("APPLY") || clause == "WITH");
                let as_in_with = clause == "WITH" && is_kw(prev, "AS");
                let by_operator = matches!(prev, Some(Node::T(t)) if t.k == K::Op || (t.k == K::Keyword && matches!(t.s.as_str(), "IN" | "EXISTS" | "ANY" | "ALL" | "SOME" | "AS" | "NOT")));
                if create_as {
                    out.word("(", true);
                    out.flush();
                    statement(g, base + ind(), base, out);
                    out.start(base);
                    out.cur.push(')');
                } else if opened_by_clause || as_in_with || by_operator {
                    // ( ends the line; the query two in from FROM / JOIN / the
                    // operator; ) back there.
                    let at = if opened_by_clause || as_in_with { clause_left } else { last_col };
                    out.word("(", true);
                    out.flush();
                    statement(g, at + ind(), at, out);
                    out.start(at);
                    out.cur.push(')');
                } else {
                    // Just a bracket: the query goes on right after it.
                    let open = out.word("(", true);
                    out.cont = true;
                    statement(g, open + 1, open, out);
                    out.start(open);
                    out.cur.push(')');
                }
                fresh = false;
            }
            // A window too long: OVER (
            //   PARTITION BY …
            //   ORDER BY …
            //   ROWS …
            // ) — each part a line, a level in.
            Node::Group(g) if i > 0 && is_kw(Some(&nodes[i - 1]), "OVER") && too_long(out.col(), bracket_len(g)) && g.iter().any(|x| is_kw(Some(x), "PARTITION") || is_kw(Some(x), "ORDER")) => {
                let lead = out.cur.len() - out.cur.trim_start().len();
                let back = if is_list(&clause) { item } else { lead };
                let col = back + ind();
                out.word("(", true);
                let mut parts: Vec<Vec<Node>> = Vec::new();
                for x in g {
                    let starts = ["PARTITION", "ORDER", "ROWS", "RANGE", "GROUPS"].iter().any(|w| is_kw(Some(x), w));
                    if starts || parts.is_empty() {
                        parts.push(Vec::new());
                    }
                    parts.last_mut().unwrap().push(x.clone());
                }
                for p in &parts {
                    out.start(col);
                    out.cur += &inline(p);
                }
                out.start(back);
                out.cur.push(')');
                last_col = back;
                fresh = false;
            }
            // A call too long: its arguments one to a line, a level in; its
            // ")" back under the line's start.
            Node::Group(g) if too_long(out.col(), bracket_len(g)) && g.iter().any(|x| matches!(x, Node::T(t) if t.k == K::Comma) || is_kw(Some(x), "CASE")) => {
                let lead = out.cur.len() - out.cur.trim_start().len();
                let back = if is_list(&clause) { item } else { lead };
                let col = back + ind();
                let in_list = i > 0 && is_kw(Some(&nodes[i - 1]), "IN");
                // (IN (…, as on one line.)
                out.word("(", i > 0 && space_between(&nodes[i - 1], n));
                let mut part: Vec<Node> = Vec::new();
                let args: Vec<Vec<Node>> = {
                    let mut v = Vec::new();
                    for x in g {
                        if matches!(x, Node::T(t) if t.k == K::Comma) {
                            v.push(std::mem::take(&mut part));
                        } else {
                            part.push(x.clone());
                        }
                    }
                    v.push(part);
                    v
                };
                let n_args = args.len();
                let comma = if style().comma_before { " ," } else { "," };
                if in_list && style().square_in && n_args > 1 {
                    for row in square(&args, col, comma) {
                        out.start(col);
                        out.cur += &row;
                    }
                } else {
                    for (k, a) in args.iter().enumerate() {
                        out.start(col);
                        argument(a, col, out);
                        if k + 1 < n_args {
                            out.cur += comma;
                        }
                    }
                }
                out.start(back);
                out.cur.push(')');
                last_col = back;
                fresh = false;
            }
            // A chain too long for the line: a new line before the operator,
            // a level in.
            Node::T(t)
                if style().wrap > 0
                    && t.k == K::Op
                    && matches!(t.s.as_str(), "||" | "+" | "-" | "*" | "/")
                    && i + 1 < nodes.len()
                    && out.col() + t.s.len() + 2 + match &nodes[i + 1] {
                        Node::T(x) => x.s.chars().count(),
                        Node::Group(x) => bracket_len(x),
                    } > style().wrap
                    && !out.cur.trim().is_empty() =>
            {
                let lead = out.cur.len() - out.cur.trim_start().len();
                let back = if is_list(&clause) { item } else { lead };
                out.start(back + ind());
                out.cur += &t.s;
                fresh = false;
            }
            _ => {
                let piece = match n {
                    Node::T(t) => t.s.clone(),
                    Node::Group(g) => bracket(g),
                };
                // INSERT INTO t (a, b): the column list apart from the table.
                let cols = clause == "INSERT INTO" && matches!(n, Node::Group(_));
                let space = i > 0 && !out.cur.ends_with(", ") && !out.cur.ends_with('(') && (cols || space_between(&nodes[i - 1], n));
                last_col = out.word(&piece, space);
                fresh = false;
                if let Node::T(t) = n {
                    if t.k == K::Keyword && t.s == "BETWEEN" {
                        between = true;
                    } else if t.k == K::Keyword && t.s == "AND" {
                        between = false;
                    }
                }
            }
        }
        i += 1;
    }
}

/// Formats SQL (several statements: each on its own, a blank line between).
fn format_one(src: &str, d: Dialect) -> String {
    let toks = tokens(src, d);
    let mut i = 0;
    let nodes = tree(&toks, &mut i);
    let mut parts: Vec<Vec<Node>> = vec![Vec::new()];
    for n in nodes {
        if matches!(&n, Node::T(t) if t.k == K::Semi) {
            parts.push(Vec::new());
        } else {
            parts.last_mut().unwrap().push(n);
        }
    }
    let stmts: Vec<&Vec<Node>> = parts.iter().filter(|p| !p.is_empty()).collect();
    let ended = toks.last().is_some_and(|t| t.k == K::Semi);
    let mut blocks = Vec::new();
    for (k, p) in stmts.iter().enumerate() {
        let one = style().one_line;
        let short = inline(p);
        let mut text = if one > 0 && short.chars().count() <= one && !has_line_comment(p) {
            // Short: on one line.
            short
        } else {
            let mut out = Out { lines: Vec::new(), cur: String::new(), cont: false };
            statement(p, 0, 0, &mut out);
            out.flush();
            out.lines.join("\n")
        };
        if k + 1 < stmts.len() || ended {
            // Before a comment that ends the statement, not inside it.
            match p.last() {
                Some(Node::T(t)) if t.k == K::LineComment && text.ends_with(&t.s) => {
                    let at = text.len() - t.s.len();
                    let head = text[..at].trim_end().to_string();
                    text = format!("{head}; {}", t.s);
                }
                _ => text.push(';'),
            }
        }
        blocks.push(text);
    }
    blocks.join("\n\n")
}

/// Layout options.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Options {
    pub keywords: Case,
    pub functions: Case,
    /// SQL in strings (dynamic SQL, $$ bodies) laid out too.
    pub embedded: bool,
    /// SQL in a string may be laid out over several lines (else only its
    /// keywords' case changes, the string stays as it was).
    pub split_strings: bool,
    /// Clause words on a "river" (right-aligned), else at the left.
    pub river: bool,
    /// Commas at the lines' starts (else at their ends).
    pub leading_commas: bool,
    /// Spaces per level of nesting.
    pub indent: u8,
    /// Keywords take the case while typing (SQL's own words only).
    pub case_while_typing: bool,
    /// Lines longer than this: a long item's call or chain is split (0: never).
    pub wrap: u16,
    /// Statements this short stay on one line (0: never).
    pub one_line: u16,
    /// A call (if(…), coalesce(…)) or a window (OVER (…)) longer than this
    /// is split, however long its line (0: only by the line's width).
    pub split: u16,
    /// Names quoted only where they must be (a space, another case, a
    /// keyword): "SHOP"."ORDERS" → SHOP.ORDERS, `id` → id.
    pub bare_names: bool,
    /// Pasted text, or a selection put in brackets: its statements laid
    /// out at once.
    pub on_paste: bool,
    /// Optimizer hints' names (/*+ full(t) */).
    pub hints: Case,
    /// SELECT /*+ … */ and the list from the next line.
    pub break_hint: bool,
    /// SELECT DISTINCT and the list from the next line.
    pub break_distinct: bool,
    /// On one line in brackets (a call's arguments, a list): a space before
    /// and after a comma, after the opening and before the closing bracket.
    pub comma_before: bool,
    pub comma_after: bool,
    pub pad_open: bool,
    pub pad_close: bool,
    /// A long IN (…): its values in rows and columns, not one a line.
    pub square_in: bool,
    /// Names' cases (`AsIs`: as written). ClickHouse's are case-sensitive:
    /// see names::recased.
    pub schemas: Case,
    pub tables: Case,
    pub columns: Case,
    pub table_aliases: Case,
    pub column_aliases: Case,
}

impl Options {
    fn names(&self) -> super::names::Cases {
        super::names::Cases { schemas: self.schemas, tables: self.tables, columns: self.columns, table_aliases: self.table_aliases, column_aliases: self.column_aliases }
    }
}

impl Default for Options {
    fn default() -> Self {
        Self { keywords: Case::Upper, functions: Case::Upper, embedded: true, split_strings: true, river: true, leading_commas: true, indent: 2, case_while_typing: true, wrap: 80, one_line: 0, split: 60,
            bare_names: true,
            on_paste: false,
            hints: Case::AsIs,
            break_hint: false,
            break_distinct: false,
            comma_before: false,
            comma_after: true,
            pad_open: false,
            pad_close: false,
            square_in: false,
            schemas: Case::AsIs,
            tables: Case::AsIs,
            columns: Case::AsIs,
            table_aliases: Case::AsIs,
            column_aliases: Case::AsIs,
        }
    }
}

/// Lays out a script statement by statement; PL/SQL units and bodies in
/// $$ are left as written. Comments between statements stay.
pub fn format(src: &str, d: Dialect, o: Options) -> String {
    // &x, &{…}, :{…} (a script's, or SQL*Plus's &x pasted in): kept from
    // the formatter as words, so "&" and the name stay together.
    let scripted = crate::script::has_directives(src, d);
    let (src, marks) = if src.contains(['&', '{']) { protect_marks(src, d) } else { (src.to_string(), Vec::new()) };
    let laid = format_plain(&src, d, o, scripted);
    restore_marks(laid, &marks)
}

/// Placeholders for a script's &x, &{…}, :{…} (outside comments).
fn protect_marks(src: &str, d: Dialect) -> (String, Vec<String>) {
    let toks = lex::lex(src, d);
    let comment = |i: usize| {
        let k = toks.partition_point(|t| t.end <= i);
        toks.get(k).is_some_and(|t| matches!(t.kind, Tk::LineComment | Tk::BlockComment))
    };
    let mut out = String::with_capacity(src.len());
    let mut marks = Vec::new();
    let mut prev = 0;
    for r in crate::script::marks(src, &comment) {
        out += &src[prev..r.start];
        out += &format!("zqv{}zq", marks.len());
        marks.push(src[r.clone()].to_string());
        prev = r.end;
    }
    out += &src[prev..];
    (out, marks)
}

fn restore_marks(mut s: String, marks: &[String]) -> String {
    for (i, m) in marks.iter().enumerate().rev() {
        let ph = format!("zqv{i}zq");
        while let Some(at) = s.to_ascii_lowercase().find(&ph) {
            s.replace_range(at..at + ph.len(), m);
        }
    }
    s
}

/// `pad` put before each line of `text` that doesn't start inside a string
/// or a comment.
fn pad_lines(text: &str, pad: &str, d: Dialect) -> String {
    if pad.is_empty() {
        return text.to_string();
    }
    let toks = lex::lex(text, d);
    let inside = |at: usize| toks.iter().any(|t| t.start < at && at < t.end && t.kind != Tk::Space);
    let mut out = String::with_capacity(text.len() + pad.len() * 8);
    let mut ls = 0;
    for line in text.split_inclusive('\n') {
        if !line.trim().is_empty() && !inside(ls) {
            out += pad;
        }
        out += line;
        ls += line.len();
    }
    out
}

/// A directive line laid: "-- @word …" at its block's depth (it changes
/// `depth`); None for any other line.
fn directive_line(line: &str, depth: &mut usize, ind: usize) -> Option<String> {
    let t = line.trim();
    let shape = if t.starts_with("--") { crate::script::shape(t)? } else { return None };
    use crate::script::Shape;
    let here = match shape {
        Shape::Close => {
            *depth = depth.saturating_sub(1);
            *depth
        }
        Shape::Mid => depth.saturating_sub(1),
        Shape::Open => {
            *depth += 1;
            *depth - 1
        }
        Shape::Plain => *depth,
    };
    let body = t[2..].trim_start();
    Some(format!("{}-- {body}", " ".repeat(here * ind)))
}

fn format_plain(src: &str, d: Dialect, o: Options, scripted: bool) -> String {
    let unquoted;
    let src = if o.bare_names {
        unquoted = super::complete::bare_names(src, d);
        unquoted.as_str()
    } else {
        src
    };
    STYLE.with(|s| s.set(Style { river: o.river, leading_commas: o.leading_commas, indent: (o.indent as usize).clamp(1, 8), wrap: o.wrap as usize, one_line: o.one_line as usize, split: o.split as usize, break_hint: o.break_hint, break_distinct: o.break_distinct, comma_before: o.comma_before, comma_after: o.comma_after, pad_open: o.pad_open, pad_close: o.pad_close, square_in: o.square_in }));
    let ranges = super::split(src, d, false);
    let mut s = String::new();
    let mut prev = 0;
    // A script's directive blocks: what's in them goes right by a level.
    let ind = (o.indent as usize).clamp(1, 8);
    let mut depth = 0usize;
    // Comments just above a statement stay right above it; directives
    // at their blocks' depth. (true: it starts with a block's next part
    // or end: right under what's before, no blank line.)
    let gap = |text: &str, depth: &mut usize| {
        let mut close = None;
        let lines: Vec<String> = text
            .lines()
            .map(str::trim_end)
            .filter(|l| !matches!(l.trim(), "" | "/" | ";"))
            .map(|l| {
                if !scripted {
                    return l.to_string();
                }
                if let Some(x) = directive_line(l, depth, ind) {
                    close.get_or_insert(matches!(crate::script::shape(l.trim()), Some(crate::script::Shape::Close | crate::script::Shape::Mid)));
                    return x;
                }
                close.get_or_insert(false);
                format!("{}{}", " ".repeat(*depth * ind), l.trim_start())
            })
            .collect();
        // A block ended at the top: a blank line before what follows.
        let mut g = lines.join("\n");
        if *depth == 0 && lines.last().is_some_and(|l| matches!(crate::script::shape(l.trim()), Some(crate::script::Shape::Close))) {
            g.push('\n');
        }
        (g, close.unwrap_or(false))
    };
    for r in &ranges {
        let (g, close) = gap(&src[prev..r.start], &mut depth);
        if !s.is_empty() {
            s += if close { "\n" } else { "\n\n" };
        }
        if !g.is_empty() {
            s += &g;
            s.push('\n');
        }
        let st = &src[r.clone()];
        let toks = lex::lex(st, d);
        let verbatim = super::is_plsql_block(st, d) || super::is_routine_body(st, d) || toks.iter().any(|t| t.kind == Tk::Str && t.text(st).starts_with('$')) || toks.iter().any(|t| t.open);
        let pad = " ".repeat(depth * ind);
        // Unfinished, or laid out it'd say something else: as written,
        // only cased.
        let laid = (!verbatim).then(|| if unfinished(st, &toks) { None } else { Some(cased(st, &format_one(st, d), d, o)).filter(|f| same_words(st, f, d)) });
        let laid = if let Some(f) = laid {
            f.unwrap_or_else(|| words_cased(st.trim(), d, o))
        } else {
            // Its lines as written, less its first line's indent.
            let ls = src[..r.start].rfind('\n').map_or(0, |k| k + 1);
            let had = &src[ls..r.start];
            let had = &had[..had.len() - had.trim_start().len()];
            let body = st.trim();
            if scripted && !had.is_empty() { body.lines().enumerate().map(|(k, l)| if k > 0 { l.strip_prefix(had).unwrap_or(l) } else { l }).collect::<Vec<_>>().join("\n") } else { body.to_string() }
        };
        s += &if scripted { pad_lines(&laid, &pad, d) } else { laid };
        if d == Dialect::Oracle && (src[r.end..].trim_start().starts_with('/') || super::is_plsql_block(st, d)) {
            s += "\n";
            s += &pad;
            s += "/";
        }
        prev = r.end;
    }
    let (tail, close) = gap(&src[prev..], &mut depth);
    let tail = tail.trim_end_matches('\n');
    if !tail.is_empty() {
        if !s.is_empty() {
            s += if close { "\n" } else { "\n\n" };
        }
        s += &tail;
    }
    if src.ends_with('\n') {
        s.push('\n');
    }
    if o.embedded { super::embed::format_strings(&s, d, o, 0) } else { s }
}

/// A statement still being written: a bracket not closed (or closed with
/// none open), a CASE with no END. Laid out, it'd get what it lacks made
/// up, the rest pulled into it: it stays as written.
fn unfinished(st: &str, toks: &[lex::Tok]) -> bool {
    let code: Vec<&lex::Tok> = toks.iter().filter(|t| !t.trivia()).collect();
    let mut depth = 0i32;
    let mut cases = 0i32;
    for (k, t) in code.iter().enumerate() {
        match t.kind {
            Tk::Open => depth += 1,
            Tk::Close => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            Tk::Keyword => match t.text(st).to_ascii_uppercase().as_str() {
                "CASE" if !code.get(k.wrapping_sub(1)).is_some_and(|p| p.text(st).eq_ignore_ascii_case("END")) => cases += 1,
                "END" if !code.get(k + 1).is_some_and(|n| matches!(n.text(st).to_ascii_uppercase().as_str(), "IF" | "LOOP")) => cases -= 1,
                _ => {}
            },
            _ => {}
        }
    }
    depth != 0 || cases > 0
}

/// Only its keywords (and built-in functions) put in the case asked for.
fn words_cased(st: &str, d: Dialect, o: Options) -> String {
    let funcs = super::functions(d);
    let toks = lex::lex(st, d);
    let mut out = String::with_capacity(st.len());
    for (k, t) in toks.iter().enumerate() {
        let x = t.text(st);
        let call = t.kind == Tk::Word && d != Dialect::ClickHouse && toks.get(k + 1).is_some_and(|n| n.kind == Tk::Open) && funcs.iter().any(|f| f.eq_ignore_ascii_case(x));
        out += &match t.kind {
            Tk::Keyword => o.keywords.apply(x),
            _ if call => o.functions.apply(x),
            _ => x.to_string(),
        };
    }
    out
}

/// Two texts of one statement with the same words and signs in the same
/// order (case, quotes and spaces aside, a ";" at the end aside).
fn same_words(a: &str, b: &str, d: Dialect) -> bool {
    let words = |s: &str| -> Vec<String> {
        lex::lex(s, d)
            .into_iter()
            .filter(|t| !t.trivia() && t.kind != Tk::Semi)
            .map(|t| {
                let x = t.text(s);
                if t.kind == Tk::Quoted { super::unquote(x).to_lowercase() } else if t.kind == Tk::Str { x.to_string() } else { x.to_lowercase() }
            })
            .collect()
    };
    words(a) == words(b)
}

/// Keywords and functions in the case asked for ("as is": as in `orig`).
fn cased(orig: &str, formatted: &str, d: Dialect, o: Options) -> String {
    let names = o.names();
    if o.keywords == Case::Upper && o.functions == Case::Upper && o.hints == Case::AsIs && !names.any() {
        return formatted.to_string();
    }
    let a: Vec<lex::Tok> = lex::lex(orig, d).into_iter().filter(|t| !t.trivia()).collect();
    let b = lex::lex(formatted, d);
    let same = a.len() == b.iter().filter(|t| !t.trivia()).count();
    let renamed: std::collections::HashMap<usize, String> = if names.any() { super::names::recased(formatted, &b, d, names).into_iter().collect() } else { Default::default() };
    // A hint's aliases and tables (full(o)) as they are in the statement.
    let tables: std::collections::HashSet<usize> = if renamed.is_empty() {
        Default::default()
    } else {
        super::names::classify(formatted, &b).into_iter().filter(|(_, n)| matches!(n, super::names::Name::Table | super::names::Name::TableAlias)).map(|(k, _)| k).collect()
    };
    let in_hints: std::collections::HashMap<String, String> = renamed.iter().filter(|(k, _)| tables.contains(k)).map(|(_, v)| (v.to_lowercase(), v.clone())).collect();
    let mut out = String::with_capacity(formatted.len());
    let mut k = 0;
    for (i, t) in b.iter().enumerate() {
        let text = t.text(formatted);
        if let Some(n) = renamed.get(&i) {
            out += n;
            k += 1;
            continue;
        }
        if t.trivia() {
            if (o.hints != Case::AsIs || !in_hints.is_empty()) && matches!(t.kind, Tk::BlockComment | Tk::LineComment) && (text.starts_with("/*+") || text.starts_with("--+")) {
                out += &hint_cased(text, o.hints, &in_hints);
            } else {
                out += text;
            }
            continue;
        }
        let was = a.get(k).filter(|_| same).map(|x| x.text(orig)).filter(|w| w.eq_ignore_ascii_case(text));
        k += 1;
        if !matches!(t.kind, Tk::Keyword | Tk::Word) || text.to_uppercase() != text {
            out += text;
            continue;
        }
        let up = text.to_uppercase();
        let called = b[i + 1..].iter().find(|x| x.kind != Tk::Space).is_some_and(|x| x.kind == Tk::Open);
        let case = if called && (FUNCTIONS.contains(&up.as_str()) || super::functions(d).iter().any(|f| f.eq_ignore_ascii_case(&up))) {
            o.functions
        } else if KEYWORDS.contains(&up.as_str()) || super::is_keyword(&up, d) {
            o.keywords
        } else {
            out += text;
            continue;
        };
        match case {
            Case::Upper => out += text,
            Case::Lower => out += &text.to_lowercase(),
            Case::AsIs => out += was.unwrap_or(text),
        }
    }
    out
}

/// An optimizer hint with its names in `case`; in their brackets the
/// statement's aliases and tables as they're there, the rest as written.
fn hint_cased(text: &str, case: Case, names: &std::collections::HashMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut word = String::new();
    let flush = |word: &mut String, out: &mut String, depth: usize| {
        if !word.is_empty() {
            *out += &if depth == 0 { case.apply(word) } else { names.get(&word.to_lowercase()).cloned().unwrap_or_else(|| word.clone()) };
            word.clear();
        }
    };
    for (i, c) in text.char_indices() {
        // (Past the opening /*+ or --+.)
        if i >= 3 && (c.is_alphanumeric() || c == '_' || c == '$') {
            word.push(c);
            continue;
        }
        flush(&mut word, &mut out, depth);
        match c {
            '(' if i >= 3 => depth += 1,
            ')' if i >= 3 => depth = depth.saturating_sub(1),
            _ => {}
        }
        out.push(c);
    }
    flush(&mut word, &mut out, depth);
    out
}

/// ClickHouse's `default` naming a database, user, cluster, profile…
/// (`default.orders`, `USE default`, `GRANT … TO default`), not the keyword.
fn ch_default_is_name(out: &[Tok], j: usize) -> bool {
    if out.get(j + 1).is_some_and(|t| t.k == K::Dot) {
        return true;
    }
    let before = out[..j].iter().rev().find(|t| !matches!(t.k, K::LineComment | K::BlockComment));
    before.is_some_and(|t| {
        matches!(
            t.s.to_uppercase().as_str(),
            "USE" | "DATABASE" | "DATABASES" | "USER" | "USERS" | "ROLE" | "TO" | "FROM" | "IN" | "CLUSTER" | "PROFILE" | "QUOTA" | "GRANTEES" | "EXISTS" | "IDENTIFIED"
        )
    })
}

/// The statements a change touched (`changed`: where it is in `src`, as
/// it is now) laid out, the rest as it was: the text and where `caret`
/// went (the same place among the letters and signs, the spaces aside).
/// None: nothing to lay out (a PL/SQL block, a $$ body, no statement).
pub fn reformat(src: &str, d: Dialect, o: Options, changed: Range<usize>, caret: usize) -> Option<(String, usize)> {
    let ranges = super::split(src, d, false);
    let hit: Vec<&Range<usize>> = ranges.iter().filter(|r| r.start <= changed.end && changed.start <= r.end).collect();
    let (first, last) = (hit.first()?, hit.last()?);
    let span = first.start..last.end;
    let part = &src[span.clone()];
    let toks = lex::lex(part, d);
    if hit.iter().any(|r| super::is_plsql_block(&src[(*r).clone()], d)) || toks.iter().any(|t| t.kind == Tk::Str && t.text(part).starts_with('$')) {
        return None;
    }
    // (A script's &x kept as they are.)
    let laid = if crate::script::has_directives(src, d) {
        let (prot, marks) = protect_marks(part, d);
        restore_marks(format_plain(&prot, d, o, false), &marks)
    } else {
        format(part, d, o)
    };
    let laid = laid.trim_end();
    // (format() ends a statement with ";": only if it had one.)
    let laid = if part.trim_end().ends_with(';') || !laid.ends_with(';') { laid } else { &laid[..laid.len() - 1] };
    // Its lines under its first, as indented (in a directive's block).
    let ls = src[..span.start].rfind('\n').map_or(0, |k| k + 1);
    let lead = &src[ls..span.start];
    let padded;
    let laid = if !lead.is_empty() && lead.trim().is_empty() && laid.contains('\n') {
        padded = pad_lines(laid, lead, d);
        &padded[lead.len()..]
    } else {
        laid
    };
    if laid == part {
        return None;
    }
    let mut out = String::with_capacity(src.len() + laid.len());
    out += &src[..span.start];
    out += laid;
    out += &src[span.end..];
    // The caret: after as many signs (no spaces, no quotes taken off).
    let sign = |c: char| !c.is_whitespace() && c != '"' && c != '`';
    let at = if caret <= span.start {
        caret
    } else if caret >= span.end {
        caret + laid.len() - part.len()
    } else {
        let local = caret - span.start;
        let n = part[..local].chars().filter(|&c| sign(c)).count();
        // Before a sign: before the same one; else right after the last.
        let before = part[local..].chars().next().is_some_and(sign);
        let mut seen = 0;
        let mut k = if n == 0 { 0 } else { laid.len() };
        for (i, c) in laid.char_indices() {
            if !sign(c) {
                continue;
            }
            if before && seen == n {
                k = i;
                break;
            }
            seen += 1;
            if !before && seen == n {
                k = i + c.len_utf8();
                break;
            }
        }
        span.start + k
    };
    Some((out, at))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clickhouse_default_as_a_name() {
        let f = |s: &str| format(s, Dialect::ClickHouse, Options::default());
        let a = f("select * from default.orders where x = 1");
        assert!(a.contains("default.orders"), "{a}");
        let b = f("create table t (x UInt8 default 0) engine = Memory");
        assert!(b.contains("DEFAULT 0"), "{b}");
        let c = f("grant select on default.* to default");
        assert!(c.contains("ON default.*") && c.trim_end().trim_end_matches(';').ends_with("TO default"), "{c}");
        let e = f("use default");
        assert!(e.contains("USE default"), "{e}");
        let g = f("insert into t values (default)");
        assert!(g.contains("(DEFAULT)"), "{g}");
    }

    #[test]
    fn special_joins() {
        let f = |s: &str, d| format(s, d, Options::default());
        let o = f("select * from a cross apply (select b.x from b where b.id = a.id) t outer apply f(a.id) g where a.y = 1", Dialect::Oracle);
        println!("{o}");
        assert!(o.lines().any(|l| l.trim_start().starts_with("CROSS APPLY (")) && o.lines().any(|l| l.trim_start() == "OUTER APPLY f(a.id) g"), "{o}");
        let c = f("select * from a global left join b on a.id = b.id global any left join c using id left array join a.arr as x asof join d on a.t >= d.t left semi join e on e.id = a.id paste join p", Dialect::ClickHouse);
        println!("{c}");
        for want in ["GLOBAL LEFT JOIN b ON", "GLOBAL ANY LEFT JOIN c USING", "LEFT ARRAY JOIN a.arr AS x", "ASOF JOIN d ON", "LEFT SEMI JOIN e ON", "PASTE JOIN p"] {
            assert!(c.lines().any(|l| l.trim_start().starts_with(want)), "{want}:\n{c}");
        }
        let p = f("select * from a left join lateral (select 1) l on true natural full outer join b", Dialect::Postgres);
        assert!(p.contains("LEFT JOIN LATERAL (") && p.lines().any(|l| l.trim_start().starts_with("NATURAL FULL OUTER JOIN b")), "{p}");
    }

    fn fmt_pg(s: &str) -> String {
        format_one(s, Dialect::Postgres)
    }

    #[test]
    fn scripts() {
        let o = Options::default();
        let src = "-- head\nselect a,b from t;\nbegin\n  null;\nend;\n/\n";
        assert_eq!(format(src, Dialect::Oracle, o), "-- head\nSELECT a\n     , b\n  FROM t;\n\nbegin\n  null;\nend;\n/\n");
        let src = "do $$ begin perform 1; end $$;";
        assert_eq!(format(src, Dialect::Postgres, o), src);
        let lower = Options { keywords: Case::Lower, functions: Case::Lower, ..o };
        assert_eq!(format("SELECT Count(x) FROM t", Dialect::Postgres, lower), "select count(x)\n  from t");
        let keep = Options { keywords: Case::AsIs, functions: Case::AsIs, ..o };
        assert_eq!(format("Select Count(x) from t", Dialect::Postgres, keep), "Select Count(x)\n  from t");
        assert_eq!(format("select countIf(x > 1) from t", Dialect::ClickHouse, o), "SELECT countIf(x > 1)\n  FROM t");
    }

    #[test]
    fn directive_blocks() {
        let o = Options { indent: 4, ..Options::default() };
        let src = "--@set n = 3\n-- @for i in 1..n -- shards\n-- @if i > 1\ninsert into ev_&i select * from ev_0 where d = :d and x = &{i + 1};\n-- @else\nselect count(*) from ev_&i.;\n-- @end if\n-- @end for\nselect 1;";
        let f = format(src, Dialect::ClickHouse, o);
        assert_eq!(f, "-- @set n = 3\n-- @for i in 1..n -- shards\n    -- @if i > 1\n        INSERT INTO ev_&i\n        SELECT *\n          FROM ev_0\n         WHERE d = :d\n           AND x = &{i + 1};\n    -- @else\n        SELECT count(*)\n          FROM ev_&i.;\n    -- @end if\n-- @end for\n\nSELECT 1;");
        // Laid again: the same.
        assert_eq!(format(&f, Dialect::ClickHouse, o), f);
        // A statement typed in a block: its lines under its first.
        assert_eq!(format("select 1;\n-- @for i in 1..2\nselect 2;\n-- @end for\n", Dialect::Generic, o), "SELECT 1;\n\n-- @for i in 1..2\n    SELECT 2;\n-- @end for\n");
        let typed = "-- @for i in 1..2\n    select a, b from t_&i;\n-- @end for";
        let at = typed.find(';').unwrap();
        let (r, _) = reformat(typed, Dialect::ClickHouse, o, at..at + 1, at).unwrap();
        assert!(r.contains("    SELECT a\n         , b\n      FROM t_&i;"), "{r}");
    }

    #[test]
    fn signs_and_binds_stay_put() {
        let o = Options::default();
        let f = format("select add_months(d, -12), x - 1, case when a then -1 else +2 end from t where a = :1 and b = -0.5", Dialect::Oracle, o);
        assert!(f.contains("ADD_MONTHS(d, -12)") && f.contains("x - 1") && f.contains("THEN -1 ELSE +2") && f.contains(":1") && f.contains("= -0.5"), "{f}");
    }

    #[test]
    fn river() {
        let q = "select a.id, a.name, count(b.id) as cnt from users a join orders b on b.user_id = a.id left join items i on i.order_id = b.id and i.ok = true where a.active = 1 and b.total > 100 or b.vip = 1 group by a.id, a.name having count(b.id) > 2 order by cnt desc limit 10";
        assert_eq!(
            fmt_pg(q),
            "SELECT a.id
     , a.name
     , COUNT(b.id) AS cnt
  FROM users a
  JOIN orders b ON b.user_id = a.id
  LEFT JOIN items i ON i.order_id = b.id
   AND i.ok = TRUE
 WHERE a.active = 1
   AND b.total > 100
    OR b.vip = 1
 GROUP BY a.id
        , a.name
HAVING COUNT(b.id) > 2
 ORDER BY cnt DESC
 LIMIT 10"
        );
    }

    #[test]
    fn subqueries_two_in() {
        // Opened by an operator: two in from it, ) back under it.
        let q = "select u.id from users u where u.id in (select o.user_id from orders o where o.total > 100 and o.paid) and u.ok";
        assert_eq!(
            fmt_pg(q),
            "SELECT u.id
  FROM users u
 WHERE u.id IN (
              SELECT o.user_id
                FROM orders o
               WHERE o.total > 100
                 AND o.paid
            )
   AND u.ok"
        );
        // Opened by FROM / JOIN: two in from the clause word.
        let q = "select s.n from (select count(*) n, max(x) m, min(y) k from t where t.a = 1) s join (select id, sum(v) v from w group by id having sum(v) > 0) z on z.id = s.n";
        assert_eq!(
            fmt_pg(q),
            "SELECT s.n
  FROM (
    SELECT COUNT(*) n
         , MAX(x) m
         , MIN(y) k
      FROM t
     WHERE t.a = 1
  ) s
  JOIN (
    SELECT id
         , SUM(v) v
      FROM w
     GROUP BY id
    HAVING SUM(v) > 0
  ) z ON z.id = s.n"
        );
        // Just a bracket (a list item): the query goes on right after it.
        let q = "select u.id, (select max(o.total) from orders o where o.user_id = u.id and o.paid) as mx from users u";
        assert_eq!(
            fmt_pg(q),
            "SELECT u.id
     , (SELECT MAX(o.total)
          FROM orders o
         WHERE o.user_id = u.id
           AND o.paid
       ) AS mx
  FROM users u"
        );
        // Short ones stay on one line.
        assert_eq!(fmt_pg("select a from t where id in (select id from top)"), "SELECT a\n  FROM t\n WHERE id IN (SELECT id FROM top)");
    }

    #[test]
    fn cases() {
        // Short: one line. Long: WHENs two in, ELSE with them, END under CASE.
        let q = "select case when a > 1 then 'big' when a > 0 then 'small' else 'zero' end as size, case when x then 1 end y from t";
        assert_eq!(
            fmt_pg(q),
            "SELECT CASE
         WHEN a > 1 THEN 'big'
         WHEN a > 0 THEN 'small'
         ELSE 'zero'
       END AS size
     , CASE WHEN x THEN 1 END y
  FROM t"
        );
        // A long WHEN: its THEN below it.
        let q = "select case when customer_status = 'active' and last_order_date > current_date - 30 then 'recent buyer' else 'other' end k from c";
        assert_eq!(
            fmt_pg(q),
            "SELECT CASE
         WHEN customer_status = 'active' AND last_order_date > CURRENT_DATE - 30
         THEN 'recent buyer'
         ELSE 'other'
       END k
  FROM c"
        );
    }

    #[test]
    fn keeps_what_isnt_ours() {
        // Strings, quoted names, columns named like functions, BETWEEN's AND.
        let q = "select 'it''s', \"Order\", t.date, left(x, 2) from t where d between 1 and 5 and x like 'a%' -- note\n;update t set a = 1, b = 'x' where id = 3;";
        assert_eq!(
            fmt_pg(q),
            "SELECT 'it''s'
     , \"Order\"
     , t.date
     , LEFT(x, 2)
  FROM t
 WHERE d BETWEEN 1 AND 5
   AND x LIKE 'a%'; -- note

UPDATE t
   SET a = 1
     , b = 'x'
 WHERE id = 3;"
        );
    }

    #[test]
    fn comments_with_their_construct() {
        let q = "select a, -- first\n  -- about b\n  b\nfrom (\n  -- inner\n  select x from t -- tail\n  where y = 1\n  -- second condition\n  and z = 2) s\n-- the join\njoin u on u.id = s.x";
        assert_eq!(
            fmt_pg(q),
            "SELECT a -- first
-- about b
     , b
  FROM (
  -- inner
    SELECT x
      FROM t -- tail
     WHERE y = 1
     -- second condition
       AND z = 2
  ) s
  -- the join
  JOIN u ON u.id = s.x"
        );
        // Tidying it again changes nothing.
        assert_eq!(fmt_pg(&fmt_pg(q)), fmt_pg(q));
        // In a bare bracket: from the bracket; a one-line group keeps its code.
        let q = "select (\n -- top one\n select max(v) from w) m, f(1, -- one\n 2) from t";
        assert_eq!(fmt_pg(&fmt_pg(q)), fmt_pg(q));
        assert_eq!(fmt_pg(q), "SELECT (\n       -- top one\n        SELECT MAX(v)\n          FROM w\n       ) m\n     , f(1, /* one */ 2)\n  FROM t");
    }

    #[test]
    fn ctes_and_inserts() {
        let q = "with paid as (select user_id, sum(total) s from orders group by user_id), top as (select user_id from paid) select u.name from users u join top t on t.user_id = u.id;";
        assert_eq!(
            fmt_pg(q),
            "WITH paid AS (
  SELECT user_id
       , SUM(total) s
    FROM orders
   GROUP BY user_id
)
, top AS (
  SELECT user_id
    FROM paid
)
SELECT u.name
  FROM users u
  JOIN top t ON t.user_id = u.id;"
        );
        assert_eq!(fmt_pg("insert into logs (id, msg) values (1, 'a'), (2, now());"), "INSERT INTO logs (id, msg)\nVALUES (1, 'a')\n     , (2, NOW());");
        // CREATE TABLE: a column to a line, two in from CREATE.
        assert_eq!(
            fmt_pg("create table users (id int primary key, name varchar(100) not null, created timestamp default now(), primary key (id, name));"),
            "CREATE TABLE users (\n  id int PRIMARY KEY\n, name varchar(100) NOT NULL\n, created timestamp DEFAULT NOW()\n, PRIMARY KEY (id, name)\n);"
        );
        // Tidying it again changes nothing.
        assert_eq!(fmt_pg(&fmt_pg(q)), fmt_pg(q));
        // CREATE TABLE … AS: the query laid out as ever (in brackets two in).
        assert_eq!(fmt_pg("create table t as select a, b from x where y = 1"), "CREATE TABLE t AS\nSELECT a\n     , b\n  FROM x\n WHERE y = 1");
        assert_eq!(fmt_pg("create table t as (select a, b from x where y = 1)"), "CREATE TABLE t AS (\n  SELECT a\n       , b\n    FROM x\n   WHERE y = 1\n)");
        assert_eq!(fmt_pg("create table t (a, b) as (select 1, 2)"), "CREATE TABLE t (\n  a\n, b\n) AS (\n  SELECT 1\n       , 2\n)");
        // Comments by the columns stay where they were.
        let q = "create table if not exists t (\n  id int, -- the key\n  -- values\n  v text, w int -- last\n)";
        assert_eq!(fmt_pg(q), "CREATE TABLE IF NOT EXISTS t (\n  id int -- the key\n  -- values\n, v text\n, w int -- last\n)");
        assert_eq!(fmt_pg(&fmt_pg(q)), fmt_pg(q));
        // &x (SQL*Plus's, a script's) and @@x stay whole, without directives too.
        assert_eq!(format("select * from orders_&m where id = &id and x = &&y and z=&{a.b}", Dialect::Oracle, Options::default()), "SELECT *\n  FROM orders_&m\n WHERE id = &id\n   AND x = &&y\n   AND z = &{a.b}");
        assert_eq!(format("select @@version, a$b, c#d from t$x", Dialect::Oracle, Options::default()).replace('\n', " "), "SELECT @ @version      , a$b      , c#d   FROM t$x");
        assert_eq!(format("select @@version, a$b from t", Dialect::MySql, Options::default()), "SELECT @@version\n     , a$b\n  FROM t");
                // UNION on its own line between the two.
        assert_eq!(fmt_pg("select a from x union all select a from y"), "SELECT a\n  FROM x\n UNION ALL\nSELECT a\n  FROM y");
    }
}

#[cfg(test)]
mod style_tests {
    use super::*;

    const Q: &str = "select c.name, count(o.id) as orders, case when sum(o.total) > 1000 then 'vip' else 'regular' end kind from customers c join orders o on o.customer_id = c.id where c.active = 1 and o.total > 0 group by c.name order by 2 desc";

    #[test]
    fn standard_layout_trailing_commas() {
        let o = Options { river: false, leading_commas: false, indent: 4, ..Options::default() };
        let f = format(Q, Dialect::Postgres, o);
        assert_eq!(
            f,
            "SELECT c.name,\n    COUNT(o.id) AS orders,\n    CASE\n        WHEN SUM(o.total) > 1000 THEN 'vip'\n        ELSE 'regular'\n    END kind\nFROM customers c\nJOIN orders o ON o.customer_id = c.id\nWHERE c.active = 1\n    AND o.total > 0\nGROUP BY c.name\nORDER BY 2 DESC"
        );
        // The river, as before.
        let r = format(Q, Dialect::Postgres, Options::default());
        assert!(r.starts_with("SELECT c.name\n     , COUNT(o.id) AS orders"), "{r}");
        assert!(r.contains("\n  FROM customers c\n  JOIN orders o"), "{r}");
        let t = format("create table t (id int primary key, name text not null)", Dialect::Postgres, o);
        assert_eq!(t, "CREATE TABLE t (\n    id int PRIMARY KEY,\n    name text NOT NULL\n)", "{t}");
    }
}

#[cfg(test)]
mod ch_case_tests {
    use super::*;

    #[test]
    fn clickhouse_functions_keep_their_case() {
        for o in [Options::default(), Options { keywords: Case::Lower, functions: Case::Lower, ..Options::default() }] {
            let f = format("select toDate(ts), if(a > 1, 'x', 'y'), countIf(x > 0), any(y), uniqExact(id), sum(v) from events where startsWith(name, 'a') group by toStartOfHour(ts)", Dialect::ClickHouse, o);
            for w in ["toDate(", "if(", "countIf(", "any(", "uniqExact(", "startsWith(", "toStartOfHour("] {
                assert!(f.contains(w), "{w} in {f}");
            }
        }
    }
}

#[cfg(test)]
mod wrap_tests {
    use super::*;

    #[test]
    fn long_items_wrapped_short_statements_kept() {
        let q = "select id, coalesce(customer_first_name_of_the_account, customer_last_name_of_the_account, 'unknown') as name, first_part_of_the_value || second_part_of_the_value || third_part_of_the_value as v from t";
        let f = format(q, Dialect::Postgres, Options::default());
        assert!(f.contains("COALESCE(\n"), "{f}");
        assert!(f.lines().all(|l| l.chars().count() <= 84), "{f}");
        assert!(f.lines().any(|l| l.trim_start().starts_with("|| ")), "{f}");
        // Off: one long line as before.
        let g = format(q, Dialect::Postgres, Options { wrap: 0, split: 0, ..Options::default() });
        assert!(g.lines().any(|l| l.chars().count() > 100), "{g}");
        // Short statements on one line when asked.
        let o = Options { one_line: 60, ..Options::default() };
        assert_eq!(format("select * from orders", Dialect::Postgres, o), "SELECT * FROM orders");
        assert_eq!(format("select * from orders;\nselect id, total from orders where total > 100 and note is not null order by total desc;", Dialect::Postgres, o).lines().next(), Some("SELECT * FROM orders;"));
        assert!(format("select * from orders", Dialect::Postgres, Options::default()).contains('\n'));
        println!("{f}");
    }
}

#[cfg(test)]
mod split_tests {
    use super::*;

    #[test]
    fn calls_and_windows_split_by_their_length() {
        let q = "select customer_id, if(total > 1000, 'big customer', 'small one') as kind, sum(total) over (partition by customer_id order by created_at) as running, count() as n from orders";
        let f = format(q, Dialect::ClickHouse, Options { split: 40, ..Options::default() });
        assert!(f.contains("if(\n"), "{f}");
        assert!(f.contains("OVER (\n"), "{f}");
        assert!(f.lines().any(|l| l.trim() == "PARTITION BY customer_id"), "{f}");
        assert!(f.lines().any(|l| l.trim() == "ORDER BY created_at"), "{f}");
        assert!(f.contains("count() AS n"), "{f}");
        // Off: only the line's width splits (this line fits nothing).
        let g = format(q, Dialect::ClickHouse, Options { split: 0, wrap: 0, ..Options::default() });
        assert!(g.contains("if(total > 1000, 'big customer', 'small one')"), "{g}");
        assert!(g.contains("OVER (PARTITION BY customer_id ORDER BY created_at)"), "{g}");
        println!("{f}");
    }
}


#[cfg(test)]
mod case_in_call_tests {
    use super::*;

    #[test]
    fn calls_with_a_case_split() {
        let q = "select id, sum(case when status = 'paid' then total_amount_of_the_order else 0 end) as paid_total_amount, coalesce(case when customer_first_name is null then customer_last_name else customer_first_name end, 'unknown customer name', other_value) as name from orders";
        let f = format(q, Dialect::Postgres, Options::default());
        println!("{f}");
        assert!(f.contains("SUM(
"), "{f}");
        assert!(f.contains("COALESCE(
"), "{f}");
        assert!(f.lines().any(|l| l.trim() == "END") || f.lines().any(|l| l.trim().starts_with("END")), "{f}");
        assert!(f.lines().all(|l| l.chars().count() <= 84), "{f}");
        // The same once more: it stays.
        assert_eq!(format(&f, Dialect::Postgres, Options::default()), f);
        // Short: on one line as before.
        let g = format("select sum(case when a then 1 else 0 end) as n from t", Dialect::Postgres, Options::default());
        assert!(g.contains("SUM(CASE WHEN a THEN 1 ELSE 0 END) AS n"), "{g}");
    }
}

#[cfg(test)]
mod reformat_tests {
    use super::*;

    #[test]
    fn touched_statements_only() {
        let o = Options::default();
        let src = "select 1 from dual;\n\nselect a, b from t where x in (select id from u);\n";
        let at = src.find("select id").unwrap();
        let (out, c) = reformat(src, Dialect::Postgres, o, at..at + 5, at + 7).unwrap();
        assert!(out.starts_with("select 1 from dual;\n\nSELECT"), "{out}");
        assert!(out.ends_with(";\n"), "{out:?}");
        assert!(out[c..].starts_with("ID") || out[c..].starts_with("id"), "{:?}", &out[c..]);
        // A statement without ";" gets none.
        let (out, _) = reformat("select a,b from t", Dialect::Postgres, o, 0..3, 0).unwrap();
        assert!(!out.ends_with(';'), "{out}");
        // A PL/SQL block: left alone.
        let b = "begin\n  null;\nend;\n/\n";
        assert!(reformat(b, Dialect::Oracle, o, 7..8, 7).is_none());
    }
}
#[cfg(test)]
mod name_tests {
    use super::*;

    #[test]
    fn names_hints_and_breaks() {
        let o = Options { hints: Case::Lower, break_hint: true, break_distinct: true, schemas: Case::Lower, tables: Case::Upper, columns: Case::Lower, table_aliases: Case::Upper, column_aliases: Case::Lower, ..Default::default() };
        let q = "select /*+ FULL(t) parallel(t 4) */ distinct t.a, t.B AS Bee from SHOP.t t where t.x = 1 order by bee";
        assert_eq!(
            format(q, Dialect::Oracle, o),
            "SELECT /*+ full(T) parallel(T 4) */\n       DISTINCT\n       T.a\n     , T.b AS bee\n  FROM shop.T T\n WHERE T.x = 1\n ORDER BY bee"
        );
        let plain = Options { river: false, leading_commas: false, break_hint: false, ..o };
        assert_eq!(format("select distinct on (a) a, b from t", Dialect::Postgres, plain), "SELECT DISTINCT ON (a)\n  a,\n  b\nFROM T");
        // As written by default.
        let q = "select /*+ FULL(t) */ distinct T.A, b Bee from Shop.Orders t";
        assert_eq!(format(q, Dialect::Oracle, Options::default()), "SELECT /*+ FULL(t) */ DISTINCT T.A\n     , b Bee\n  FROM Shop.Orders t");
        // ClickHouse: names stay, aliases change where all their uses are known.
        let up = Options { schemas: Case::Upper, tables: Case::Upper, columns: Case::Upper, table_aliases: Case::Upper, column_aliases: Case::Upper, ..Default::default() };
        let ch = format("select e.userId as u, count() as n from db.events e where u > 0 group by u order by n", Dialect::ClickHouse, up);
        assert_eq!(ch, "SELECT E.userId AS u\n     , count() AS N\n  FROM db.events E\n WHERE u > 0\n GROUP BY u\n ORDER BY N");
        // Quoted names stay.
        assert!(format("select \"Id\" from \"Orders\"", Dialect::Postgres, up).contains("\"Id\""));
    }
}
#[cfg(test)]
mod unfinished_tests {
    use super::*;

    #[test]
    fn unfinished_left_as_written() {
        let o = Options::default();
        let f = |s: &str| format(s, Dialect::Oracle, o);
        // A bracket or a CASE not closed: nothing made up, nothing pulled in.
        assert_eq!(f("select a, coalesce(b, from t where x = 1"), "SELECT a, COALESCE(b, FROM t WHERE x = 1");
        assert_eq!(f("select case when a = 1 then 'x' from t where y = 2"), "SELECT CASE WHEN a = 1 THEN 'x' FROM t WHERE y = 2");
        assert_eq!(f("select * from t where x in (1, 2"), "SELECT * FROM t WHERE x IN (1, 2");
        // The others around it laid out as usual.
        assert_eq!(f("select 1 from dual;\nselect nvl(x from t;\nselect 2 from dual"), "SELECT 1\n  FROM DUAL;\n\nSELECT NVL(x FROM t;\n\nSELECT 2\n  FROM DUAL");
        // A paste elsewhere in an unfinished statement: it stays put.
        let src = "select a, case when b > 1 then 'big' from t where c = 1";
        let at = src.find("where").unwrap();
        let pasted = format!("{}d = 2 and {}", &src[..at + 6], &src[at + 6..]);
        let r = reformat(&pasted, Dialect::Oracle, o, at + 6..at + 16, at + 16);
        assert!(r.as_ref().is_none_or(|(t, _)| !t.contains("END") && t.to_lowercase() == pasted.to_lowercase()), "{r:?}");
        // Finished: laid out.
        assert_eq!(f("select case when a then 1 end x from t"), "SELECT CASE WHEN a THEN 1 END x\n  FROM t");
    }
}

#[cfg(test)]
mod mysql_tests {
    use super::*;

    #[test]
    fn mysql_statements() {
        let f = |s: &str| format(s, Dialect::MySql, Options::default());
        let a = f("select `o`.id, \"it's\" as x from orders o where o.total>10 # note\norder by 1 desc limit 10, 5");
        assert!(a.contains("\"it's\" AS x") && a.contains("# note") && a.contains("LIMIT 10, 5"), "{a}");
        let u = f("insert into t (a,b) values (1,'x') on duplicate key update b=values(b)");
        assert!(u.contains("ON DUPLICATE KEY UPDATE b = VALUES"), "{u}");
        assert_eq!(u.lines().count(), 3, "{u}");
        let p = "create procedure p(in n int) begin declare i int default 0; if n > 0 then set i = n; end if; select i; end";
        assert_eq!(f(p), p);
    }
}

#[cfg(test)]
mod bracket_tests {
    use super::*;

    fn f(q: &str, o: Options) -> String {
        let a = format(q, Dialect::Postgres, o);
        assert_eq!(format(&a, Dialect::Postgres, o), a, "laid out again it stays");
        a
    }

    #[test]
    fn spaces_in_brackets() {
        let q = "select coalesce(a,b, f()) , count(*), x::numeric(10,2) from t where id in (1,2) and y = (select max(z), 1 from u)";
        let d = Options::default();
        assert!(f(q, d).contains("COALESCE(a, b, f())"));
        let g = f(q, Options { comma_before: true, comma_after: false, ..d });
        assert!(g.contains("COALESCE(a ,b ,f())") && g.contains("IN (1 ,2)") && g.contains("(SELECT MAX(z), 1 FROM u)"), "{g}");
        let g = f(q, Options { pad_open: true, pad_close: true, ..d });
        assert!(g.contains("COALESCE( a, b, f() )") && g.contains("COUNT( * )") && g.contains("IN ( 1, 2 )"), "{g}");
        let g = f(q, Options { pad_open: true, ..d });
        assert!(g.contains("COALESCE( a, b, f())"), "{g}");
        let g = f(q, Options { comma_after: false, ..d });
        assert!(g.contains("numeric(10,2)"), "{g}");
        // A call split over lines: its commas too.
        let g = f("select coalesce(customer_first_name_of_the_account, customer_last_name_of_the_account) from t", Options { comma_before: true, ..d });
        assert!(g.contains("of_the_account ,\n"), "{g}");
    }

    #[test]
    fn a_long_in_as_a_square() {
        let list = |n: usize| (0..n).map(|i| (i * 37 % 1000).to_string()).collect::<Vec<_>>().join(",");
        let d = Options::default();
        let q = format!("select * from t where id in ({}) and x = 1", list(25));
        // One a line, as before.
        let g = f(&q, d);
        assert!(g.contains("id IN (\n") && g.lines().count() > 25, "{g}");
        let sq = Options { square_in: true, ..d };
        let g = f(&q, sq);
        assert!(g.contains(" WHERE id IN (\n     0,  37,  74, 111, 148,\n   185, 222,"), "{g}");
        assert!(g.contains("\n )\n   AND x = 1"), "{g}");
        assert_eq!(g.lines().count(), 2 + 1 + 5 + 1 + 1, "{g}");
        // No wider than the line; strings to the left of their columns.
        let g = f(&format!("select * from t where id not in ({})", (0..300).map(|i| format!("'code-{}'", i * i)).collect::<Vec<_>>().join(",")), sq);
        assert!(g.lines().all(|l| l.chars().count() <= 80), "{g}");
        assert!(g.contains("NOT IN (\n   'code-0', "), "{g}");
        // Short: on its line. Other calls: an argument a line.
        assert!(f("select * from t where id in (1, 2, 3)", sq).contains("IN (1, 2, 3)"));
        let g = f("select coalesce(customer_first_name_of_the_account, customer_last_name_of_the_account, 'x') from t", sq);
        assert!(g.lines().any(|l| l.trim() == "'x'"), "{g}");
        // Rows of values, a subquery: as they are.
        let g = f(&format!("select * from t where (a, b) in ({})", (0..20).map(|i| format!("({i},'v{i}')")).collect::<Vec<_>>().join(",")), sq);
        assert!(g.contains("(0, 'v0'),"), "{g}");
        assert!(f("select a from t where id in (select id from top)", sq).contains("IN (SELECT id FROM top)"));
    }
}
