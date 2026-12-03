//! A query's plan, whatever the database printed (PostgreSQL's EXPLAIN text,
//! Oracle's DBMS_XPLAN, MySQL's tree or table, SQLite's QUERY PLAN,
//! ClickHouse's EXPLAIN), read into one tree of steps — what each does and
//! on what, its cost, rows and time, the details under it, what's worth a
//! look — and shown as a tree, a diagram or the heaviest steps first.

use std::collections::BTreeSet;

use egui::{Align2, Color32, CornerRadius, FontId, Pos2, Rect, RichText, Sense, Stroke, Vec2, pos2, vec2};

use crate::db::Table;
use crate::i18n::t;

/// One step of the plan.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Node {
    /// What it does: "Seq Scan", "HASH JOIN", "Table scan".
    pub op: String,
    /// On what: a table (and its alias), an index.
    pub object: String,
    /// Lines under it: conditions, keys, buffers…
    pub details: Vec<String>,
    /// The database's cost of it and what's under it.
    pub cost: Option<f64>,
    /// Rows it's expected to give.
    pub rows: Option<f64>,
    /// Rows it gave (EXPLAIN ANALYZE).
    pub actual_rows: Option<f64>,
    /// Time it took with what's under it, ms (all loops).
    pub time: Option<f64>,
    pub depth: usize,
    pub children: Vec<usize>,
    /// What's worth a look here.
    pub warns: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub nodes: Vec<Node>,
    pub roots: Vec<usize>,
    /// Lines about the whole: planning and execution time, notes.
    pub extra: Vec<String>,
    /// Which database's way it was read.
    pub source: &'static str,
}

/// How a plan is shown.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Tree,
    Diagram,
    Heavy,
}

impl Plan {
    /// A step's own share: its cost (or time) less its children's.
    pub fn own(&self, i: usize) -> f64 {
        let n = &self.nodes[i];
        let (me, kids): (Option<f64>, f64) = if self.has_time() {
            (n.time, n.children.iter().filter_map(|&c| self.nodes[c].time).sum())
        } else if self.has_cost() {
            (n.cost, n.children.iter().filter_map(|&c| self.nodes[c].cost).sum())
        } else {
            (n.rows.or(n.actual_rows), 0.0)
        };
        me.map_or(0.0, |m| (m - kids).max(0.0))
    }

    pub fn has_time(&self) -> bool {
        self.nodes.iter().any(|n| n.time.is_some())
    }

    pub fn has_cost(&self) -> bool {
        self.nodes.iter().any(|n| n.cost.is_some())
    }

    /// Each step's share of the whole, 0..1.
    pub fn shares(&self) -> Vec<f64> {
        let own: Vec<f64> = (0..self.nodes.len()).map(|i| self.own(i)).collect();
        let sum: f64 = own.iter().sum();
        own.iter().map(|o| if sum > 0.0 { o / sum } else { 0.0 }).collect()
    }

    /// The steps in the order shown (each before its children).
    pub fn order(&self) -> Vec<usize> {
        let mut out = Vec::new();
        fn walk(p: &Plan, i: usize, out: &mut Vec<usize>) {
            out.push(i);
            for &c in &p.nodes[i].children {
                walk(p, c, out);
            }
        }
        for &r in &self.roots {
            walk(self, r, &mut out);
        }
        out
    }

    /// The whole's cost, rows, time (its roots').
    pub fn total_cost(&self) -> Option<f64> {
        let v: Vec<f64> = self.roots.iter().filter_map(|&r| self.nodes[r].cost).collect();
        (!v.is_empty()).then(|| v.iter().sum())
    }

    fn push(&mut self, n: Node) -> usize {
        // Its parent: the last step above it less deep.
        let i = self.nodes.len();
        match self.nodes.iter().rposition(|p| p.depth < n.depth) {
            Some(p) => self.nodes[p].children.push(i),
            None => self.roots.push(i),
        }
        self.nodes.push(n);
        i
    }
}

/// Whether a statement asked for a plan.
pub fn is_plan_sql(sql: &str) -> bool {
    let low = sql.trim_start().to_lowercase();
    low.starts_with("explain") || low.contains("dbms_xplan")
}

/// The plan in a result, if it's one.
pub fn parse(table: &Table) -> Option<Plan> {
    let names: Vec<String> = table.cols.iter().map(|c| c.name.to_lowercase()).collect();
    let has = |n: &str| names.iter().any(|x| x == n);
    let mut p = if has("detail") && has("parent") {
        sqlite(table, &names)?
    } else if has("select_type") && has("table") {
        mysql_table(table, &names)?
    } else {
        // One column of text: its lines (a cell may hold many).
        let text: Vec<String> = table.rows.iter().filter_map(|r| r.first().cloned().flatten()).flat_map(|c| c.replace("\\n", "\n").lines().map(str::to_string).collect::<Vec<_>>()).collect();
        if text.iter().any(|l| l.trim_start().starts_with("| Id") || l.starts_with("Plan hash value")) {
            oracle(&text)?
        } else if text.iter().any(|l| l.trim_start().starts_with("-> ")) && !text.iter().any(|l| l.contains("(cost=") && !l.trim_start().starts_with("-> ")) {
            mysql_tree(&text)?
        } else if text.iter().any(|l| l.contains("(cost=") || l.contains("(actual")) {
            postgres(&text)?
        } else {
            clickhouse(&text)?
        }
    };
    if p.nodes.is_empty() {
        return None;
    }
    warn(&mut p);
    Some(p)
}

/// "1.5K" / "2M" / "19 891" → a number.
fn num(s: &str) -> Option<f64> {
    let s = s.trim().replace([' ', '\u{a0}'], "");
    let (n, k) = match s.chars().last()? {
        'K' | 'k' => (&s[..s.len() - 1], 1e3),
        'M' => (&s[..s.len() - 1], 1e6),
        'G' => (&s[..s.len() - 1], 1e9),
        _ => (s.as_str(), 1.0),
    };
    n.parse::<f64>().ok().map(|v| v * k)
}

/// The value after `key` in "(cost=0.00..431.00 rows=10 width=4)": the
/// part after "..", if a range.
fn field(s: &str, key: &str) -> Option<f64> {
    let i = s.find(key)? + key.len();
    let v: String = s[i..].chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | '+' | '-')).collect();
    let v = v.rsplit("..").next().unwrap_or(&v).trim_end_matches('.');
    v.parse().ok()
}

/// "Seq Scan on orders o" → ("Seq Scan", "orders o"); "Index Scan using ix on t" → ("Index Scan", "t", "using ix").
fn split_on(head: &str) -> (String, String, Option<String>) {
    let head = head.trim();
    if let Some((op, rest)) = head.split_once(" using ").filter(|(op, _)| !op.contains(" on ")) {
        if let Some((ix, obj)) = rest.split_once(" on ") {
            return (op.trim().into(), obj.trim().into(), Some(format!("using {}", ix.trim())));
        }
    }
    match head.split_once(" on ") {
        Some((op, obj)) => {
            let (obj, using) = match obj.split_once(" using ") {
                Some((o, u)) => (o, Some(format!("using {}", u.trim()))),
                None => (obj, None),
            };
            (op.trim().into(), obj.trim().into(), using)
        }
        None => (head.to_string(), String::new(), None),
    }
}

// ---------------------------------------------------------------- PostgreSQL

fn postgres(lines: &[String]) -> Option<Plan> {
    let mut p = Plan { source: "PostgreSQL", ..Default::default() };
    let mut last: Option<(usize, usize)> = None; // (node, its column)
    for l in lines {
        if l.trim().is_empty() {
            continue;
        }
        let ind = l.len() - l.trim_start().len();
        let body = l.trim_start();
        let arrow = body.strip_prefix("->");
        let node_line = (arrow.is_some() || p.nodes.is_empty() && ind == 0) && (body.contains("(cost=") || body.contains("(actual") || body.contains("never executed"));
        if node_line {
            let text = arrow.unwrap_or(body).trim_start();
            let col = ind + (body.len() - text.len());
            let head = text.split(" (cost=").next().unwrap_or(text).split(" (actual").next().unwrap_or(text);
            let (op, object, using) = split_on(head);
            let loops = field(text, "loops=").unwrap_or(1.0);
            let actual = text.find("(actual").map(|i| &text[i..]);
            let mut n = Node { op, object, cost: field(text, "cost="), rows: text.find("(cost=").and_then(|i| field(&text[i..], "rows=")), depth: col, ..Default::default() };
            if let Some(a) = actual {
                n.time = field(a, "time=").map(|v| v * loops);
                n.actual_rows = field(a, "rows=").map(|v| v * loops);
            }
            if let Some(u) = using {
                n.details.push(u);
            }
            if text.contains("never executed") {
                n.details.push("never executed".into());
            }
            let i = p.push(n);
            last = Some((i, col));
        } else {
            match last {
                // Under a step (deeper than its arrow): its detail.
                Some((i, col)) if ind >= col => p.nodes[i].details.push(body.to_string()),
                _ => p.extra.push(body.to_string()),
            }
        }
    }
    // (Depths by column: made 0, 1, 2…)
    renumber(&mut p);
    Some(p)
}

/// Depths as levels from the roots (the parsers set columns).
fn renumber(p: &mut Plan) {
    fn walk(p: &mut Plan, i: usize, d: usize) {
        p.nodes[i].depth = d;
        for c in p.nodes[i].children.clone() {
            walk(p, c, d + 1);
        }
    }
    for r in p.roots.clone() {
        walk(p, r, 0);
    }
}

// -------------------------------------------------------------------- Oracle

fn oracle(lines: &[String]) -> Option<Plan> {
    let mut p = Plan { source: "Oracle", ..Default::default() };
    let head = lines.iter().position(|l| l.trim_start().starts_with("| Id"))?;
    let cols: Vec<String> = lines[head].split('|').map(|c| c.trim().to_lowercase()).collect();
    let at = |name: &str| cols.iter().position(|c| c.starts_with(name));
    let (op_c, name_c, rows_c, cost_c, time_c) = (at("operation")?, at("name"), at("rows"), at("cost"), at("time"));
    let mut by_id: Vec<(u32, usize)> = Vec::new();
    let mut k = head + 1;
    while k < lines.len() {
        let l = &lines[k];
        k += 1;
        if l.trim_start().starts_with('-') {
            if !p.nodes.is_empty() {
                break;
            }
            continue;
        }
        if !l.trim_start().starts_with('|') {
            continue;
        }
        let f: Vec<&str> = l.split('|').collect();
        let Some(op_raw) = f.get(op_c) else { continue };
        let id: u32 = f.get(1).map(|s| s.trim().trim_start_matches('*').trim()).and_then(|s| s.parse().ok()).unwrap_or(by_id.len() as u32);
        // (Its depth: the spaces before the operation, one a level.)
        let depth = op_raw.len() - op_raw.trim_start().len();
        let n = Node {
            op: op_raw.trim().to_string(),
            object: name_c.and_then(|c| f.get(c)).map_or(String::new(), |s| s.trim().to_string()),
            rows: rows_c.and_then(|c| f.get(c)).and_then(|s| num(s)),
            cost: cost_c.and_then(|c| f.get(c)).and_then(|s| num(s.split('(').next().unwrap_or(""))),
            details: time_c.and_then(|c| f.get(c)).map(|s| s.trim()).filter(|s| !s.is_empty()).map(|s| vec![format!("time {s}")]).unwrap_or_default(),
            depth,
            ..Default::default()
        };
        by_id.push((id, p.push(n)));
    }
    // Predicates and notes after the table.
    let mut section = String::new();
    for l in &lines[k.min(lines.len())..] {
        let s = l.trim();
        if s.is_empty() || s.chars().all(|c| c == '-') {
            continue;
        }
        if !l.starts_with(' ') && !s.starts_with('-') {
            section = s.to_string();
            continue;
        }
        // "   3 - filter("P"."ID">1)" → step 3's.
        let pred = s.split_once(" - ").and_then(|(id, rest)| id.trim().parse::<u32>().ok().map(|id| (id, rest)));
        match pred.and_then(|(id, rest)| by_id.iter().find(|(x, _)| *x == id).map(|(_, i)| (*i, rest))) {
            Some((i, rest)) if section.starts_with("Predicate") => p.nodes[i].details.push(rest.trim().to_string()),
            _ => p.extra.push(s.trim_start_matches("- ").to_string()),
        }
    }
    renumber(&mut p);
    Some(p)
}

// --------------------------------------------------------------------- MySQL

/// EXPLAIN FORMAT=TREE: "-> Nested loop inner join  (cost=0.9 rows=1)".
fn mysql_tree(lines: &[String]) -> Option<Plan> {
    let mut p = Plan { source: "MySQL", ..Default::default() };
    for l in lines {
        let ind = l.len() - l.trim_start().len();
        let Some(text) = l.trim_start().strip_prefix("-> ") else {
            if !l.trim().is_empty() {
                p.extra.push(l.trim().to_string());
            }
            continue;
        };
        let head = text.split("  (cost=").next().unwrap_or(text).split("  (actual").next().unwrap_or(text).split(" (cost=").next().unwrap_or(text);
        // "Filter: (o.total > 1.00)": the condition's a detail.
        let (head, cond) = match head.split_once(": ") {
            Some((h, c)) => (h, Some(c.to_string())),
            None => (head, None),
        };
        let (op, object, using) = split_on(head);
        let loops = field(text, "loops=").unwrap_or(1.0);
        let mut n = Node { op, object, cost: field(text, "cost="), rows: text.find("(cost=").and_then(|i| field(&text[i..], "rows=")), depth: ind, ..Default::default() };
        if let Some(a) = text.find("(actual").map(|i| &text[i..]) {
            n.time = field(a, "time=").map(|v| v * loops);
            n.actual_rows = field(a, "rows=").map(|v| v * loops);
        }
        n.details.extend(cond);
        n.details.extend(using);
        p.push(n);
    }
    renumber(&mut p);
    Some(p)
}

/// The classic EXPLAIN table: a row a table, in the join's order.
fn mysql_table(table: &Table, names: &[String]) -> Option<Plan> {
    let mut p = Plan { source: "MySQL", ..Default::default() };
    let col = |n: &str| names.iter().position(|x| x == n);
    let get = |r: &Vec<Option<String>>, n: &str| col(n).and_then(|i| r.get(i).cloned().flatten()).unwrap_or_default();
    for r in &table.rows {
        let ty = get(r, "type");
        let op = match ty.as_str() {
            "ALL" => "Full table scan".to_string(),
            "index" => "Full index scan".into(),
            "range" => "Index range scan".into(),
            "ref" | "eq_ref" | "const" | "ref_or_null" => format!("Index lookup ({ty})"),
            "" => get(r, "select_type"),
            other => other.to_string(),
        };
        let mut details = Vec::new();
        for (k, label) in [("key", "key"), ("ref", "ref"), ("possible_keys", "possible keys"), ("extra", "")] {
            let v = get(r, k);
            if !v.is_empty() && v != "NULL" {
                details.push(if label.is_empty() { v } else { format!("{label}: {v}") });
            }
        }
        let rows = num(&get(r, "rows")).map(|n| n * num(&get(r, "filtered")).unwrap_or(100.0) / 100.0);
        p.push(Node { op, object: get(r, "table"), details, rows, depth: 0, ..Default::default() });
    }
    Some(p)
}

// -------------------------------------------------------------------- SQLite

fn sqlite(table: &Table, names: &[String]) -> Option<Plan> {
    let mut p = Plan { source: "SQLite", ..Default::default() };
    let col = |n: &str| names.iter().position(|x| x == n);
    let (id_c, par_c, det_c) = (col("id")?, col("parent")?, col("detail")?);
    let mut ids: Vec<(i64, usize)> = Vec::new();
    for r in &table.rows {
        let get = |c: usize| r.get(c).cloned().flatten().unwrap_or_default();
        let (id, parent, detail) = (get(id_c).parse::<i64>().unwrap_or(0), get(par_c).parse::<i64>().unwrap_or(0), get(det_c));
        // "SCAN orders" / "SEARCH c USING INTEGER PRIMARY KEY (rowid=?)"
        let mut w = detail.splitn(2, ' ');
        let (verb, rest) = (w.next().unwrap_or("").to_string(), w.next().unwrap_or("").to_string());
        let (op, object, details) = match verb.as_str() {
            "SCAN" | "SEARCH" => {
                let (obj, how) = rest.split_once(" USING ").map_or((rest.clone(), None), |(o, h)| (o.to_string(), Some(format!("USING {h}"))));
                (verb, obj, how.into_iter().collect())
            }
            _ => (detail.clone(), String::new(), Vec::new()),
        };
        let depth = ids.iter().find(|(x, _)| *x == parent).map_or(0, |(_, i)| p.nodes[*i].depth + 1);
        let n = Node { op, object, details, depth, ..Default::default() };
        let i = p.nodes.len();
        match ids.iter().find(|(x, _)| *x == parent) {
            Some((_, pi)) => p.nodes[*pi].children.push(i),
            None => p.roots.push(i),
        }
        p.nodes.push(n);
        ids.push((id, i));
    }
    Some(p)
}

// ---------------------------------------------------------------- ClickHouse

/// EXPLAIN's text: steps by indentation ("│ ", "└──" drawn or plain
/// spaces); "Key: value" lines, and those under them, are details.
fn clickhouse(lines: &[String]) -> Option<Plan> {
    let mut p = Plan { source: "ClickHouse", ..Default::default() };
    // (detail's column, its node) while inside a detail block.
    let mut block: Option<usize> = None;
    for l in lines {
        if l.trim().is_empty() {
            continue;
        }
        // Tree glyphs to spaces.
        let plain: String = l.chars().map(|c| if matches!(c, '│' | '└' | '├' | '─') { ' ' } else { c }).collect();
        let ind = plain.chars().count() - plain.trim_start().chars().count();
        let body = plain.trim().replace("\\'", "'");
        let drawn_node = l.contains("└──") || l.contains("├──");
        let detail_line = !drawn_node && (body.contains(": ") || body.ends_with(':') || block.is_some_and(|c| ind > c) || l.trim_start().starts_with('│'));
        if detail_line && !p.nodes.is_empty() {
            if body.ends_with(':') && block.is_none_or(|c| ind <= c) {
                block = Some(ind);
            }
            let last = p.nodes.len() - 1;
            let n = &mut p.nodes[last];
            // Granules read of all: how much of the table it reads.
            if let Some(g) = body.strip_prefix("Granules: ").and_then(|g| g.split_once('/')) {
                if let (Some(a), Some(b)) = (num(g.0), num(g.1)) {
                    n.rows = Some(a);
                    n.actual_rows = Some(b);
                }
            }
            n.details.push(body);
            continue;
        }
        if detail_line {
            p.extra.push(body);
            continue;
        }
        block = None;
        // "ReadFromMergeTree (default.events)" → its object.
        let (op, object) = match body.split_once(" (") {
            Some((op, rest)) if op.starts_with("ReadFrom") => (op.to_string(), rest.trim_end_matches(')').to_string()),
            Some((op, rest)) => (op.to_string(), rest.trim_end_matches(')').trim_start_matches('(').to_string()),
            None => (body.clone(), String::new()),
        };
        p.push(Node { op, object, depth: ind, ..Default::default() });
    }
    renumber(&mut p);
    Some(p)
}

// ------------------------------------------------------------ Worth a look

/// What a step's kind is, for its colour.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Scan,
    Index,
    Join,
    Sort,
    Other,
}

pub fn kind(op: &str) -> Kind {
    let o = op.to_lowercase();
    if o.contains("index") || o.starts_with("search") || o.contains("lookup") || o.contains("primary key") {
        Kind::Index
    } else if o.contains("scan") || o.contains("full") || o.contains("readfrom") || o == "table access" {
        Kind::Scan
    } else if o.contains("join") || o.contains("nested loop") || o.contains("hash") && !o.contains("aggregate") && !o.contains("group") || o.contains("merge") {
        Kind::Join
    } else if o.contains("sort") || o.contains("aggregat") || o.contains("group") || o.contains("order") || o.contains("temp b-tree") || o.contains("distinct") {
        Kind::Sort
    } else {
        Kind::Other
    }
}

pub fn kind_color(k: Kind, dark: bool) -> Color32 {
    let (a, b) = match k {
        Kind::Scan => (Color32::from_rgb(232, 140, 60), Color32::from_rgb(196, 98, 20)),
        Kind::Index => (Color32::from_rgb(96, 190, 110), Color32::from_rgb(40, 140, 60)),
        Kind::Join => (Color32::from_rgb(100, 150, 240), Color32::from_rgb(40, 90, 200)),
        Kind::Sort => (Color32::from_rgb(180, 130, 230), Color32::from_rgb(130, 70, 190)),
        Kind::Other => (Color32::from_rgb(150, 160, 175), Color32::from_rgb(100, 110, 125)),
    };
    if dark { a } else { b }
}

/// Steps worth a look, in plain words.
fn warn(p: &mut Plan) {
    for i in 0..p.nodes.len() {
        let n = &p.nodes[i];
        let o = n.op.to_lowercase();
        let rows = n.actual_rows.or(n.rows).unwrap_or(0.0);
        let mut w: Vec<String> = Vec::new();
        let full = o == "seq scan" || o.contains("table access full") || o == "full table scan" || o.starts_with("table scan") || o == "scan";
        if full && (rows >= 1000.0 || p.source == "SQLite" || p.source == "MySQL" && rows >= 100.0) {
            w.push(t("Читается вся таблица — может, нужен индекс по условию", "The whole table is read: an index on the condition may help").into());
        }
        if o.contains("cartesian") {
            w.push(t("Декартово произведение: каждая строка с каждой — проверьте условия соединения", "A cartesian product, every row with every row: check the join conditions").into());
        }
        if n.details.iter().any(|d| d.contains("external merge") || d.contains("Disk:")) {
            w.push(t("Сортировка не уместилась в память и идёт на диске (work_mem)", "The sort didn't fit in memory and spills to disk (work_mem)").into());
        }
        if n.details.iter().any(|d| d.contains("Using filesort") || d.contains("Using temporary")) || o.contains("temp b-tree") {
            w.push(t("Сортировка или группировка через временную таблицу", "Sorting or grouping through a temporary table").into());
        }
        if let (Some(est), Some(act)) = (n.rows, n.actual_rows.filter(|_| p.source != "ClickHouse")) {
            let (a, b) = (est.max(1.0), act.max(1.0));
            let k = if a > b { a / b } else { b / a };
            if k >= 10.0 && a.max(b) >= 100.0 {
                w.push(format!("{} {k:.0}× ({} {est:.0}, {} {act:.0}) — {}", t("Оценка строк ошиблась в", "Rows misestimated"), t("ожидалось", "expected"), t("вышло", "got"), t("обновите статистику (ANALYZE)", "update the statistics (ANALYZE)")));
            }
        }
        if p.source == "ClickHouse" {
            if let (Some(read), Some(all)) = (n.rows, n.actual_rows) {
                if all > 1.0 && read >= all {
                    w.push(t("Читаются все гранулы: первичный ключ не помогает отбору", "Every granule is read: the primary key doesn't narrow it").into());
                }
            }
        }
        p.nodes[i].warns = w;
    }
}

// --------------------------------------------------------------------- Show

/// "19891" → "19 891"; "1.5" stays.
pub fn fmt_num(v: f64) -> String {
    if v.fract() != 0.0 && v < 100.0 {
        return format!("{v:.2}").trim_end_matches('0').trim_end_matches('.').to_string();
    }
    let s = format!("{:.0}", v);
    let mut out = String::new();
    for (k, c) in s.chars().enumerate() {
        if k > 0 && (s.len() - k) % 3 == 0 {
            out.push('\u{2009}');
        }
        out.push(c);
    }
    out
}

pub fn fmt_ms(ms: f64) -> String {
    if ms >= 1000.0 { format!("{:.2} s", ms / 1000.0) } else if ms >= 10.0 { format!("{ms:.0} ms") } else { format!("{ms:.2} ms") }
}

/// Green to red by a share.
fn heat(share: f64) -> Color32 {
    let s = share.clamp(0.0, 1.0) as f32;
    let (a, b, c) = ([80.0, 180.0, 100.0], [235.0, 190.0, 60.0], [230.0, 70.0, 60.0]);
    let mix = |x: [f32; 3], y: [f32; 3], k: f32| Color32::from_rgb((x[0] + (y[0] - x[0]) * k) as u8, (x[1] + (y[1] - x[1]) * k) as u8, (x[2] + (y[2] - x[2]) * k) as u8);
    if s < 0.5 { mix(a, b, s * 2.0) } else { mix(b, c, (s - 0.5) * 2.0) }
}

fn bar(ui: &mut egui::Ui, share: f64, w: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(w, 10.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(3), ui.visuals().faint_bg_color.gamma_multiply(2.0));
    let mut f = r;
    f.set_width((w * share as f32).max(if share > 0.0 { 2.0 } else { 0.0 }));
    p.rect_filled(f, CornerRadius::same(3), heat(share));
}

/// The whole's summary line.
pub fn summary(ui: &mut egui::Ui, p: &Plan) {
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(p.source).small().strong());
        if let Some(c) = p.total_cost() {
            ui.label(RichText::new(format!("{} {}", t("стоимость", "cost"), fmt_num(c))).small());
        }
        if let Some(r) = p.roots.first().and_then(|&r| p.nodes[r].actual_rows.or(p.nodes[r].rows)) {
            ui.label(RichText::new(format!("≈ {} {}", fmt_num(r), t("строк", "rows"))).small());
        }
        for e in p.extra.iter().filter(|e| e.contains("Time:") || e.contains("time:")) {
            ui.label(RichText::new(e).small().weak());
        }
        let w: usize = p.nodes.iter().map(|n| n.warns.len()).sum();
        if w > 0 {
            ui.label(RichText::new(format!("⚠ {w}")).small().color(Color32::from_rgb(235, 160, 50))).on_hover_text(t("Мест, на которые стоит посмотреть", "Places worth a look"));
        }
    });
}

/// The tree: a line a step, indented, with its share and numbers; its
/// details under it once opened (or all, `details`).
pub fn tree(ui: &mut egui::Ui, id: &str, p: &Plan, details: bool) {
    let shares = p.shares();
    let dark = ui.visuals().dark_mode;
    let open_id = egui::Id::new(("plan-open", id));
    let mut open: BTreeSet<usize> = ui.ctx().data(|d| d.get_temp(open_id)).unwrap_or_default();
    let weak = ui.visuals().weak_text_color();
    egui::ScrollArea::both().id_salt(("plan-tree", id)).auto_shrink([false, false]).show(ui, |ui| {
        for i in p.order() {
            let n = &p.nodes[i];
            let shown = details || open.contains(&i);
            let r = ui.horizontal(|ui| {
                ui.add_space(6.0 + n.depth as f32 * 18.0);
                let arrow = if n.details.is_empty() { " " } else if shown { "▾" } else { "▸" };
                ui.label(RichText::new(arrow).color(weak).monospace());
                bar(ui, shares[i], 70.0);
                ui.label(RichText::new(format!("{:>3.0}%", shares[i] * 100.0)).monospace().small().color(if shares[i] >= 0.3 { heat(shares[i]) } else { weak }));
                ui.label(RichText::new(&n.op).strong().color(kind_color(kind(&n.op), dark)));
                if !n.object.is_empty() {
                    ui.label(RichText::new(&n.object).monospace());
                }
                let mut nums = Vec::new();
                if let Some(c) = n.cost {
                    nums.push(format!("{} {}", t("ст.", "cost"), fmt_num(c)));
                }
                match (n.rows, n.actual_rows) {
                    (Some(e), Some(a)) if p.source != "ClickHouse" => nums.push(format!("{} ≈{} → {}", t("строк", "rows"), fmt_num(e), fmt_num(a))),
                    (Some(e), Some(a)) => nums.push(format!("{} {}/{}", t("гранул", "granules"), fmt_num(e), fmt_num(a))),
                    (Some(e), None) => nums.push(format!("{} ≈{}", t("строк", "rows"), fmt_num(e))),
                    (None, Some(a)) => nums.push(format!("{} {}", t("строк", "rows"), fmt_num(a))),
                    _ => {}
                }
                if let Some(tm) = n.time {
                    nums.push(fmt_ms(tm));
                }
                if !nums.is_empty() {
                    ui.label(RichText::new(nums.join(" · ")).small().color(weak));
                }
                for w in &n.warns {
                    ui.label(RichText::new("⚠").color(Color32::from_rgb(235, 160, 50))).on_hover_text(w);
                }
            });
            let resp = r.response.interact(Sense::click());
            if resp.clicked() && !n.details.is_empty() {
                if !open.remove(&i) {
                    open.insert(i);
                }
            }
            if shown {
                for d in &n.details {
                    ui.horizontal(|ui| {
                        ui.add_space(6.0 + n.depth as f32 * 18.0 + 28.0);
                        ui.label(RichText::new(d).monospace().small().color(weak));
                    });
                }
            }
            for w in n.warns.iter().filter(|_| shown) {
                ui.horizontal(|ui| {
                    ui.add_space(6.0 + n.depth as f32 * 18.0 + 28.0);
                    ui.label(RichText::new(format!("⚠ {w}")).small().color(Color32::from_rgb(235, 160, 50)));
                });
            }
        }
        if !p.extra.is_empty() {
            ui.add_space(6.0);
            for e in &p.extra {
                ui.label(RichText::new(e).small().color(weak));
            }
        }
    });
    ui.ctx().data_mut(|d| d.insert_temp(open_id, open));
}

/// The heaviest steps first, and what's worth a look.
pub fn heavy(ui: &mut egui::Ui, id: &str, p: &Plan) {
    let shares = p.shares();
    let dark = ui.visuals().dark_mode;
    let weak = ui.visuals().weak_text_color();
    let mut idx: Vec<usize> = (0..p.nodes.len()).collect();
    idx.sort_by(|a, b| shares[*b].partial_cmp(&shares[*a]).unwrap_or(std::cmp::Ordering::Equal));
    egui::ScrollArea::vertical().id_salt(("plan-heavy", id)).auto_shrink([false, false]).show(ui, |ui| {
        let warns: Vec<(usize, &String)> = p.order().into_iter().flat_map(|i| p.nodes[i].warns.iter().map(move |w| (i, w))).collect();
        if !warns.is_empty() {
            ui.label(RichText::new(t("Стоит посмотреть", "Worth a look")).strong());
            for (i, w) in warns {
                let n = &p.nodes[i];
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("⚠").color(Color32::from_rgb(235, 160, 50)));
                    ui.label(RichText::new(&n.op).strong().color(kind_color(kind(&n.op), dark)));
                    if !n.object.is_empty() {
                        ui.label(RichText::new(&n.object).monospace());
                    }
                    ui.label(RichText::new(format!("— {w}")).color(weak));
                });
            }
            ui.add_space(8.0);
        }
        let has_share = shares.iter().any(|s| *s > 0.0);
        ui.label(RichText::new(if has_share { t("Шаги по доле стоимости", "Steps by their share of the cost") } else { t("Шаги (у плана нет стоимости)", "Steps (the plan has no costs)") }).strong());
        egui::Grid::new(("plan-heavy-grid", id)).num_columns(4).spacing([10.0, 4.0]).striped(true).show(ui, |ui| {
            for i in idx {
                let n = &p.nodes[i];
                bar(ui, shares[i], 160.0);
                ui.label(RichText::new(format!("{:.1}%", shares[i] * 100.0)).monospace());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&n.op).strong().color(kind_color(kind(&n.op), dark)));
                    if !n.object.is_empty() {
                        ui.label(RichText::new(&n.object).monospace());
                    }
                });
                let mut nums = Vec::new();
                if let Some(tm) = n.time {
                    nums.push(fmt_ms(tm));
                }
                if let Some(r) = n.actual_rows.or(n.rows) {
                    nums.push(format!("{} {}", fmt_num(r), t("строк", "rows")));
                }
                ui.label(RichText::new(nums.join(" · ")).small().color(weak));
                ui.end_row();
            }
        });
    });
}

/// The diagram: boxes, the plan's root on top, what feeds it under it;
/// a box's colour by its share, the links by how many rows go along.
pub fn diagram(ui: &mut egui::Ui, id: &str, p: &Plan) {
    const W: f32 = 210.0;
    const H: f32 = 62.0;
    const GAP_X: f32 = 24.0;
    const GAP_Y: f32 = 44.0;
    let shares = p.shares();
    let dark = ui.visuals().dark_mode;
    // Positions: leaves along x in order, a parent over its children's middle.
    let mut x = vec![0.0f32; p.nodes.len()];
    let mut next = 0.0f32;
    fn place(p: &Plan, i: usize, x: &mut [f32], next: &mut f32) {
        let kids = &p.nodes[i].children;
        if kids.is_empty() {
            x[i] = *next;
            *next += W + GAP_X;
        } else {
            for &c in kids {
                place(p, c, x, next);
            }
            x[i] = (x[kids[0]] + x[*kids.last().unwrap()]) / 2.0;
        }
    }
    for &r in &p.roots {
        place(p, r, &mut x, &mut next);
    }
    let depth = p.nodes.iter().map(|n| n.depth).max().unwrap_or(0);
    let size = vec2(next.max(W) + 20.0, (depth + 1) as f32 * (H + GAP_Y) + 20.0);
    let max_rows = p.nodes.iter().filter_map(|n| n.actual_rows.or(n.rows)).fold(1.0f64, f64::max);
    egui::ScrollArea::both().id_salt(("plan-diagram", id)).auto_shrink([false, false]).show(ui, |ui| {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let o = rect.min + vec2(10.0, 10.0);
        let at = |i: usize| -> Rect { Rect::from_min_size(o + vec2(x[i], p.nodes[i].depth as f32 * (H + GAP_Y)), vec2(W, H)) };
        let painter = ui.painter_at(rect);
        let line = ui.visuals().weak_text_color();
        // Links first (under the boxes): thicker for more rows.
        for (i, n) in p.nodes.iter().enumerate() {
            for &c in &n.children {
                let (a, b) = (at(i), at(c));
                let rows = p.nodes[c].actual_rows.or(p.nodes[c].rows).unwrap_or(1.0);
                let w = 1.0 + 5.0 * ((rows.max(1.0).ln() / max_rows.max(2.0).ln()) as f32).clamp(0.0, 1.0);
                let mid = (a.bottom() + b.top()) / 2.0;
                let pts = vec![pos2(b.center().x, b.top()), pos2(b.center().x, mid), pos2(a.center().x, mid), pos2(a.center().x, a.bottom())];
                painter.add(egui::Shape::line(pts, Stroke::new(w, line.gamma_multiply(0.7))));
                if let Some(r) = p.nodes[c].actual_rows.or(p.nodes[c].rows) {
                    painter.text(pos2(b.center().x + 6.0, mid - 2.0 + (b.top() - mid) / 2.0), Align2::LEFT_CENTER, fmt_num(r), FontId::proportional(10.0), line);
                }
            }
        }
        let resp = ui.interact(rect, egui::Id::new(("plan-diagram-hover", id)), Sense::hover());
        let hover = resp.hover_pos();
        for i in 0..p.nodes.len() {
            let n = &p.nodes[i];
            let r = at(i);
            let k = kind_color(kind(&n.op), dark);
            let fill = if dark { Color32::from_gray(38) } else { Color32::from_gray(248) };
            painter.rect(r, CornerRadius::same(6), fill, Stroke::new(1.0, k.gamma_multiply(0.8)), egui::StrokeKind::Inside);
            // The share along the box's bottom.
            let mut b = Rect::from_min_size(pos2(r.left() + 1.0, r.bottom() - 5.0), vec2((W - 2.0) * shares[i] as f32, 4.0));
            b.set_width(b.width().max(if shares[i] > 0.0 { 2.0 } else { 0.0 }));
            painter.rect_filled(b, CornerRadius::same(2), heat(shares[i]));
            painter.rect_filled(Rect::from_min_size(r.min, vec2(4.0, H)), CornerRadius { nw: 6, sw: 6, ne: 0, se: 0 }, k);
            let text = ui.visuals().text_color();
            let clip = |s: &str, n: usize| if s.chars().count() > n { format!("{}…", s.chars().take(n - 1).collect::<String>()) } else { s.to_string() };
            painter.text(r.min + vec2(10.0, 8.0), Align2::LEFT_TOP, clip(&n.op, 28), FontId::proportional(12.5), k);
            if !n.object.is_empty() {
                painter.text(r.min + vec2(10.0, 25.0), Align2::LEFT_TOP, clip(&n.object, 30), FontId::monospace(11.0), text);
            }
            let mut nums = vec![format!("{:.0}%", shares[i] * 100.0)];
            if let Some(tm) = n.time {
                nums.push(fmt_ms(tm));
            } else if let Some(c) = n.cost {
                nums.push(fmt_num(c));
            }
            painter.text(r.min + vec2(10.0, 42.0), Align2::LEFT_TOP, nums.join(" · "), FontId::proportional(10.5), ui.visuals().weak_text_color());
            if !n.warns.is_empty() {
                painter.text(pos2(r.right() - 8.0, r.top() + 8.0), Align2::RIGHT_TOP, "⚠", FontId::proportional(13.0), Color32::from_rgb(235, 160, 50));
            }
            if hover.is_some_and(|h| r.contains(h)) {
                let mut tip = format!("{} {}", n.op, n.object);
                for d in n.details.iter().chain(n.warns.iter()) {
                    tip += &format!("\n{d}");
                }
                resp.clone().on_hover_text_at_pointer(tip);
            }
        }
    });
}

/// The small pictures of the views (drawn: no font has them all).
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Tree,
    Diagram,
    Heavy,
    Table,
    Text,
}

fn paint_icon(p: &egui::Painter, r: Rect, icon: Icon, c: Color32) {
    let s = Stroke::new(1.3, c);
    let (x0, y0, w, h) = (r.left(), r.top(), r.width(), r.height());
    let at = |x: f32, y: f32| pos2(x0 + x * w, y0 + y * h);
    match icon {
        Icon::Tree => {
            // A trunk and three steps off it, deeper each.
            p.line_segment([at(0.18, 0.15), at(0.18, 0.85)], s);
            for (k, y) in [0.2f32, 0.5, 0.8].iter().enumerate() {
                let x = 0.18 + 0.16 * k as f32;
                p.line_segment([at(0.18, *y), at(x + 0.16, *y)], s);
                p.circle_filled(at(x + 0.3, *y), w * 0.09, c);
            }
        }
        Icon::Diagram => {
            // A box on top, two under it, joined.
            let bx = |cx: f32, cy: f32| Rect::from_center_size(at(cx, cy), vec2(w * 0.34, h * 0.26));
            for b in [bx(0.5, 0.18), bx(0.2, 0.82), bx(0.8, 0.82)] {
                p.rect_stroke(b, CornerRadius::same(1), s, egui::StrokeKind::Inside);
            }
            p.line_segment([at(0.5, 0.31), at(0.5, 0.5)], s);
            p.line_segment([at(0.2, 0.5), at(0.8, 0.5)], s);
            p.line_segment([at(0.2, 0.5), at(0.2, 0.69)], s);
            p.line_segment([at(0.8, 0.5), at(0.8, 0.69)], s);
        }
        Icon::Heavy => {
            // Bars, longest first.
            for (k, len) in [0.9f32, 0.62, 0.36].iter().enumerate() {
                let y = 0.2 + 0.3 * k as f32;
                p.rect_filled(Rect::from_min_max(at(0.05, y - 0.09), at(0.05 + len, y + 0.09)), CornerRadius::same(1), c);
            }
        }
        Icon::Table => {
            let b = Rect::from_min_max(at(0.05, 0.12), at(0.95, 0.88));
            p.rect_stroke(b, CornerRadius::same(1), s, egui::StrokeKind::Inside);
            p.line_segment([at(0.05, 0.38), at(0.95, 0.38)], s);
            p.line_segment([at(0.05, 0.63), at(0.95, 0.63)], s);
            p.line_segment([at(0.4, 0.12), at(0.4, 0.88)], s);
        }
        Icon::Text => {
            // Lines of text, one changed (a mark beside it).
            for (k, len) in [0.7f32, 0.5, 0.62].iter().enumerate() {
                let y = 0.2 + 0.3 * k as f32;
                p.line_segment([at(0.3, y), at(0.3 + len * 0.7, y)], s);
            }
            p.line_segment([at(0.05, 0.5), at(0.2, 0.5)], s);
            p.line_segment([at(0.125, 0.38), at(0.125, 0.62)], s);
        }
    }
}

/// A view's switch: its drawn picture, then its name.
pub fn icon_label(ui: &mut egui::Ui, selected: bool, icon: Icon, text: &str) -> egui::Response {
    // (Room for the picture: an em space before the name.)
    let r = ui.selectable_label(selected, format!("\u{2003} {text}"));
    let size = ui.text_style_height(&egui::TextStyle::Body) * 0.85;
    let rect = Rect::from_min_size(pos2(r.rect.left() + 6.0, r.rect.center().y - size / 2.0), vec2(size, size));
    let c = if selected { ui.visuals().selection.stroke.color } else if r.hovered() { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
    paint_icon(ui.painter(), rect, icon, c);
    r
}

#[allow(dead_code)]
fn _unused(_: Pos2, _: Vec2) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Col;

    fn text_table(name: &str, lines: &str) -> Table {
        Table { cols: vec![Col { name: name.into(), ..Default::default() }], rows: lines.lines().map(|l| vec![Some(l.to_string())]).collect(), more: false }
    }

    #[test]
    fn postgres_analyze() {
        let t = text_table(
            "QUERY PLAN",
            "Sort  (cost=576.78..578.03 rows=500 width=20) (actual time=12.972..12.983 rows=500.00 loops=1)
  Sort Key: (count(*)) DESC
  Sort Method: quicksort  Memory: 44kB
  ->  HashAggregate  (cost=549.36..554.36 rows=500 width=20) (actual time=12.891..12.916 rows=500.00 loops=1)
        Group Key: c.name
        ->  Hash Join  (cost=16.25..449.91 rows=19891 width=12) (actual time=7.666..11.387 rows=19886.00 loops=1)
              Hash Cond: (o.customer_id = c.id)
              ->  Seq Scan on orders o  (cost=0.00..381.00 rows=19891 width=4) (actual time=0.023..2.472 rows=19886.00 loops=1)
                    Filter: (total > '10'::numeric)
              ->  Hash  (cost=10.00..10.00 rows=500 width=16) (actual time=7.632..7.632 rows=500.00 loops=1)
                    ->  Seq Scan on customers c  (cost=0.00..10.00 rows=500 width=16) (actual time=0.046..7.588 rows=500.00 loops=1)
Planning Time: 0.599 ms
Execution Time: 13.054 ms",
        );
        let p = parse(&t).unwrap();
        assert_eq!(p.source, "PostgreSQL");
        assert_eq!(p.nodes.len(), 6);
        assert_eq!((p.nodes[3].op.as_str(), p.nodes[3].object.as_str(), p.nodes[3].depth), ("Seq Scan", "orders o", 3));
        assert_eq!(p.nodes[3].details, ["Filter: (total > '10'::numeric)"]);
        assert_eq!(p.nodes[2].children, [3, 4]);
        assert_eq!(p.nodes[0].cost, Some(578.03));
        assert_eq!(p.nodes[3].rows, Some(19891.0));
        assert_eq!(p.nodes[3].time, Some(2.472));
        assert!(p.extra.iter().any(|e| e.starts_with("Execution Time")));
        // The scan of 19 891 rows: worth a look; shares add up to 1.
        assert!(!p.nodes[3].warns.is_empty());
        assert!((p.shares().iter().sum::<f64>() - 1.0).abs() < 1e-9);
        let o = p.order();
        assert_eq!(o, [0, 1, 2, 3, 4, 5]);
    }

    #[test]
    fn oracle_xplan() {
        let t = text_table(
            "PLAN_TABLE_OUTPUT",
            "Plan hash value: 1038977370

------------------------------------------------------------------------------
| Id  | Operation           | Name   | Rows  | Bytes | Cost (%CPU)| Time     |
------------------------------------------------------------------------------
|   0 | SELECT STATEMENT    |        |     4 |   260 |     5  (40)| 00:00:01 |
|   1 |  SORT ORDER BY      |        |     4 |   260 |     5  (40)| 00:00:01 |
|   2 |   HASH GROUP BY     |        |  1.5K |   260 |     5  (40)| 00:00:01 |
|*  3 |    TABLE ACCESS FULL| PEOPLE |  20M  |   260 |     3   (0)| 00:00:01 |
------------------------------------------------------------------------------

Predicate Information (identified by operation id):
---------------------------------------------------

   3 - filter(\"P\".\"ID\">1)

Note
-----
   - dynamic statistics used: dynamic sampling (level=2)",
        );
        let p = parse(&t).unwrap();
        assert_eq!(p.source, "Oracle");
        assert_eq!(p.nodes.len(), 4);
        assert_eq!((p.nodes[3].op.as_str(), p.nodes[3].object.as_str(), p.nodes[3].depth), ("TABLE ACCESS FULL", "PEOPLE", 3));
        assert_eq!(p.nodes[2].rows, Some(1500.0));
        assert_eq!(p.nodes[3].cost, Some(3.0));
        assert!(p.nodes[3].details.iter().any(|d| d.starts_with("filter(")), "{:?}", p.nodes[3].details);
        assert!(p.extra.iter().any(|e| e.contains("dynamic statistics")), "{:?}", p.extra);
        assert!(!p.nodes[3].warns.is_empty());
    }

    #[test]
    fn mysql_both_ways() {
        let t = text_table("EXPLAIN", "-> Sort: count(*) DESC\n    -> Table scan on <temporary>\n        -> Aggregate using temporary table\n            -> Nested loop inner join  (cost=0.9 rows=1)\n                -> Filter: (o.total > 1.00)  (cost=0.55 rows=1)\n                    -> Table scan on o  (cost=0.55 rows=3)\n                -> Single-row index lookup on c using PRIMARY (id=o.customer_id)  (cost=0.35 rows=1)\n");
        // (One cell with every line.)
        let t = Table { rows: vec![vec![Some(t.rows.iter().map(|r| r[0].clone().unwrap()).collect::<Vec<_>>().join("\n"))]], ..t };
        let p = parse(&t).unwrap();
        assert_eq!(p.source, "MySQL");
        assert_eq!(p.nodes.len(), 7);
        assert_eq!((p.nodes[5].op.as_str(), p.nodes[5].object.as_str(), p.nodes[5].depth), ("Table scan", "o", 5));
        assert_eq!((p.nodes[4].op.as_str(), p.nodes[4].details[0].as_str()), ("Filter", "(o.total > 1.00)"));
        assert_eq!((p.nodes[6].op.as_str(), p.nodes[6].object.as_str()), ("Single-row index lookup", "c"));
        assert_eq!(p.nodes[3].children, [4, 6]);
        let cols = ["id", "select_type", "table", "partitions", "type", "possible_keys", "key", "key_len", "ref", "rows", "filtered", "Extra"];
        let row = |v: [&str; 12]| v.iter().map(|s| if *s == "NULL" { None } else { Some(s.to_string()) }).collect::<Vec<_>>();
        let t = Table {
            cols: cols.iter().map(|c| Col { name: c.to_string(), ..Default::default() }).collect(),
            rows: vec![row(["1", "SIMPLE", "o", "NULL", "ALL", "orders_customer", "NULL", "NULL", "NULL", "3000", "33.33", "Using where; Using filesort"]), row(["1", "SIMPLE", "c", "NULL", "eq_ref", "PRIMARY", "PRIMARY", "4", "shop.o.customer_id", "1", "100.00", "NULL"])],
            more: false,
        };
        let p = parse(&t).unwrap();
        assert_eq!(p.nodes.len(), 2);
        assert_eq!((p.nodes[0].op.as_str(), p.nodes[0].object.as_str()), ("Full table scan", "o"));
        assert_eq!(p.nodes[1].op, "Index lookup (eq_ref)");
        assert!(p.nodes[0].warns.len() >= 2, "{:?}", p.nodes[0].warns);
    }

    #[test]
    fn sqlite_and_clickhouse() {
        let t = Table {
            cols: ["id", "parent", "notused", "detail"].iter().map(|c| Col { name: c.to_string(), ..Default::default() }).collect(),
            rows: vec![
                vec![Some("3".into()), Some("0".into()), Some("0".into()), Some("SCAN c".into())],
                vec![Some("5".into()), Some("0".into()), Some("0".into()), Some("SEARCH o USING INDEX orders_customer (customer_id=?)".into())],
                vec![Some("9".into()), Some("0".into()), Some("0".into()), Some("USE TEMP B-TREE FOR ORDER BY".into())],
            ],
            more: false,
        };
        let p = parse(&t).unwrap();
        assert_eq!(p.source, "SQLite");
        assert_eq!((p.nodes[1].op.as_str(), p.nodes[1].object.as_str(), p.nodes[1].details[0].as_str()), ("SEARCH", "o", "USING INDEX orders_customer (customer_id=?)"));
        assert!(!p.nodes[0].warns.is_empty() && p.nodes[1].warns.is_empty() && !p.nodes[2].warns.is_empty());
        let ch = text_table(
            "explain",
            "Expression ((Project names + Projection))
Aggregating
│  Keys: kind
│  Aggregates: count()
└──Filter ((WHERE + Change column names to column identifiers))
   │  Filter column: kind = \\'buy\\'
   └──ReadFromMergeTree (default.events)
         Read type: Default
         Indexes:
           PrimaryKey
             Keys:
               kind
             Condition: (kind in [\\'buy\\', \\'buy\\'])
             Parts: 1/1
             Granules: 123/123",
        );
        let p = parse(&ch).unwrap();
        assert_eq!(p.source, "ClickHouse");
        let ops: Vec<&str> = p.nodes.iter().map(|n| n.op.as_str()).collect();
        assert_eq!(ops, ["Expression", "Aggregating", "Filter", "ReadFromMergeTree"]);
        assert_eq!(p.nodes[3].object, "default.events");
        assert_eq!(p.nodes[3].depth, 2);
        assert!(p.nodes[3].details.iter().any(|d| d == "Granules: 123/123"));
        assert!(!p.nodes[3].warns.is_empty(), "{:?}", p.nodes[3]);
        assert!(p.nodes[2].details.iter().any(|d| d.contains("kind = 'buy'")));
    }

    #[test]
    fn plan_sql_seen() {
        assert!(is_plan_sql("  EXPLAIN select 1"));
        assert!(is_plan_sql("SELECT plan_table_output AS plan FROM TABLE(DBMS_XPLAN.DISPLAY())"));
        assert!(!is_plan_sql("select 1"));
        assert_eq!(fmt_num(19891.0), "19\u{2009}891");
    }
}
