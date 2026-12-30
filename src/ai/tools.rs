//! What the model may do: read the tabs, schemas, boards and dashboards;
//! edit the code (the places shown); make boards, dashboards, documents;
//! keep notes of its own; run queries — only when the settings allow it.

use std::collections::BTreeMap;
use std::time::Instant;

use serde_json::{json, Value};

use super::{Call, ToolDef};
use crate::app::App;
use crate::i18n::t;

/// The tools told of: running queries only when allowed.
pub fn defs(run: bool, rag: bool) -> Vec<ToolDef> {
    let s = |v: Value| v;
    let mut v = vec![
        ToolDef { name: "list_tabs", about: "The open tabs of every workspace: id, title, kind (script, notebook, board, dashboard), connection; the current one marked.", params: s(json!({"type": "object", "properties": {}})) },
        ToolDef {
            name: "read_tab",
            about: "A tab's text (a notebook: its cells, numbered from 1), its connection and SQL dialect, its last error and how many result rows it has. No tab_id: the current tab.",
            params: s(json!({"type": "object", "properties": {"tab_id": {"type": "string"}}})),
        },
        ToolDef {
            name: "read_results",
            about: "The rows a tab's last run gave (already fetched; nothing is run). No tab_id: the current tab.",
            params: s(json!({"type": "object", "properties": {"tab_id": {"type": "string"}, "max_rows": {"type": "integer", "description": "default 50"}}})),
        },
        ToolDef {
            name: "edit_tab",
            about: "Changes a tab's code; the user sees the changed places marked and can take them back. Either `edits` (each `find` must occur exactly once in the text, replaced by `replace`) or `text` (the whole new text). A notebook: `cell` (its number) is the cell changed.",
            params: s(json!({"type": "object", "properties": {
                "tab_id": {"type": "string"},
                "cell": {"type": "integer"},
                "edits": {"type": "array", "items": {"type": "object", "properties": {"find": {"type": "string"}, "replace": {"type": "string"}}, "required": ["find", "replace"]}},
                "text": {"type": "string"}
            }})),
        },
        ToolDef {
            name: "new_tab",
            about: "Opens a new tab and writes into it: a script (text), or a notebook (cells: SQL and Markdown). Use it whenever asked to put something into a tab: the tables a script uses as a list or a `select * from t;` each, a subquery moved out into its own tab, a draft. Code taken from a tab is copied exactly as read_tab gave it (not rewritten); the tab it came from stays as it is unless the user asks to change it too. On the connection given, else the workspace's. Shown to the user at once.",
            params: s(json!({"type": "object", "properties": {"title": {"type": "string"}, "text": {"type": "string", "description": "a script's code"}, "cells": {"type": "array", "description": "a notebook's cells instead of text", "items": {"type": "object", "properties": {"kind": {"type": "string", "enum": ["sql", "markdown"]}, "text": {"type": "string"}}, "required": ["text"]}}, "conn": {"type": "string", "description": "a connection's id"}}})),
        },
        ToolDef {
            name: "show_in_app",
            about: "Opens something and points at it on the user's screen (framed for a few seconds): a tab (tab_id; cell: a notebook's cell number), a board (board_id), a dashboard (dashboard_id), a connection in the side tree (conn), a setting of zapros (setting: a few words of what it does, e.g. \"прокрутка тачпада\", \"шрифт редактора\"; matched loosely over all the settings' pages, which open on the one found), or any text on the screen (text: a button's or a label's words). Answers whether it was found.",
            params: s(json!({"type": "object", "properties": {"tab_id": {"type": "string"}, "cell": {"type": "integer"}, "board_id": {"type": "string"}, "dashboard_id": {"type": "string"}, "conn": {"type": "string"}, "setting": {"type": "string"}, "text": {"type": "string"}}})),
        },
        ToolDef { name: "list_connections", about: "The database connections: id, name, kind, whether connected.", params: s(json!({"type": "object", "properties": {}})) },
        ToolDef {
            name: "list_tables",
            about: "A connection's tables and views (as last loaded): schema, name, columns' count. No conn: the current tab's.",
            params: s(json!({"type": "object", "properties": {"conn": {"type": "string"}, "schema": {"type": "string"}, "filter": {"type": "string", "description": "part of the name"}}})),
        },
        ToolDef {
            name: "describe_table",
            about: "A table's columns with their types, its primary and foreign keys.",
            params: s(json!({"type": "object", "properties": {"conn": {"type": "string"}, "table": {"type": "string"}, "schema": {"type": "string"}}, "required": ["table"]})),
        },
        ToolDef {
            name: "search_schema",
            about: "Finds tables, columns and functions/procedures (with their parameters) whose names hold a text, e.g. \"customer\" or \"_id\": where a column is, what a function takes.",
            params: s(json!({"type": "object", "properties": {"conn": {"type": "string"}, "text": {"type": "string"}}, "required": ["text"]})),
        },
        ToolDef { name: "list_boards", about: "The boards (diagrams): id, name.", params: s(json!({"type": "object", "properties": {}})) },
        ToolDef { name: "read_board", about: "A board's items (tables, notes, shapes) and links.", params: s(json!({"type": "object", "properties": {"board_id": {"type": "string"}}, "required": ["board_id"]})) },
        ToolDef {
            name: "create_board",
            about: "Makes a board (a diagram) and opens it: database tables (by name, with their columns and keys' links), tables sketched by hand (entities), notes, and links between any of them by name.",
            params: s(json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "conn": {"type": "string"},
                "tables": {"type": "array", "items": {"type": "string"}, "description": "the database's tables to put"},
                "entities": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "fields": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "type": {"type": "string"}, "key": {"type": "boolean"}}}}}}},
                "notes": {"type": "array", "items": {"type": "string"}},
                "links": {"type": "array", "items": {"type": "object", "properties": {"from": {"type": "string"}, "to": {"type": "string"}, "label": {"type": "string"}}}}
            }, "required": ["name"]})),
        },
        ToolDef { name: "list_dashboards", about: "The dashboards: id, name.", params: s(json!({"type": "object", "properties": {}})) },
        ToolDef { name: "read_dashboard", about: "A dashboard's tiles: tile_id, title, chart, size, interval, columns, their query.", params: s(json!({"type": "object", "properties": {"dashboard_id": {"type": "string"}}, "required": ["dashboard_id"]})) },
        ToolDef {
            name: "create_dashboard",
            about: "Makes a dashboard and opens it. Each tile shows one SELECT (put in a tab of its own) as a chart: line, area, bars, stacked, hbars, pie, donut, scatter, number, gauge, heatmap, table. Only reading queries; no parameters. A tile per thing asked for: the first column is the labels (x), the next ones the values, so don't put values of different scales (a count and a sum) in one tile. Bars, pies: at most ~20 rows (ORDER BY … LIMIT 20). number: one row, one value (a second row gives the change). A dashboard needs no new_tab or run_sql first.",
            params: s(json!({"type": "object", "properties": {
                "name": {"type": "string"},
                "conn": {"type": "string"},
                "tiles": {"type": "array", "items": {"type": "object", "properties": {
                    "title": {"type": "string"}, "sql": {"type": "string"}, "chart": {"type": "string"},
                    "w": {"type": "integer", "description": "width in grid cells (of 12)"}, "h": {"type": "integer"},
                    "x_col": {"type": "string"}, "y_cols": {"type": "array", "items": {"type": "string"}},
                    "every": {"type": "integer", "description": "refresh every so many seconds (0: by hand)"}
                }, "required": ["sql"]}}
            }, "required": ["name", "tiles"]})),
        },
        ToolDef {
            name: "edit_dashboard",
            about: "Changes a dashboard (read_dashboard first). Per tile by tile_id: title, chart, every, x_col, y_cols, w, h, sql (a new query: one SELECT), or remove: true. Without tile_id: a new tile (sql needed). A changed or new query waits for the user to run it unless you may run queries; the look and interval change at once.",
            params: s(json!({"type": "object", "properties": {
                "dashboard_id": {"type": "string"},
                "name": {"type": "string", "description": "a new name"},
                "tiles": {"type": "array", "items": {"type": "object", "properties": {
                    "tile_id": {"type": "integer"}, "remove": {"type": "boolean"},
                    "title": {"type": "string"}, "sql": {"type": "string"}, "chart": {"type": "string"},
                    "w": {"type": "integer"}, "h": {"type": "integer"},
                    "x_col": {"type": "string"}, "y_cols": {"type": "array", "items": {"type": "string"}},
                    "every": {"type": "integer", "description": "refresh every so many seconds (0: by hand)"}
                }}}
            }, "required": ["dashboard_id", "tiles"]})),
        },
        ToolDef { name: "notes_list", about: "Your own notes (kept between talks): their names and first lines.", params: s(json!({"type": "object", "properties": {}})) },
        ToolDef { name: "note_read", about: "One of your notes.", params: s(json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]})) },
        ToolDef { name: "note_write", about: "Writes (or replaces) a note of your own: what's worth remembering about these databases, the user's wishes, your findings.", params: s(json!({"type": "object", "properties": {"name": {"type": "string"}, "text": {"type": "string"}}, "required": ["name", "text"]})) },
        ToolDef { name: "note_delete", about: "Deletes a note of yours.", params: s(json!({"type": "object", "properties": {"name": {"type": "string"}}, "required": ["name"]})) },
        ToolDef {
            name: "make_document",
            about: "Writes a document file: pdf, docx or md from Markdown (headings, paragraphs, lists, tables, code); xlsx from sheets of rows (the first row the header). Says where it is.",
            params: s(json!({"type": "object", "properties": {
                "format": {"type": "string", "enum": ["pdf", "docx", "xlsx", "md"]},
                "file_name": {"type": "string"},
                "title": {"type": "string"},
                "markdown": {"type": "string"},
                "sheets": {"type": "array", "items": {"type": "object", "properties": {"name": {"type": "string"}, "rows": {"type": "array", "items": {"type": "array", "items": {"type": "string"}}}}}}
            }, "required": ["format", "file_name"]})),
        },
    ];
    if rag {
        v.push(ToolDef {
            name: "search_knowledge",
            about: "Searches the user's index by meaning: the databases' tables and functions, the code of the tabs and notebooks, files and documents the user gave, your notes. Gives the nearest pieces with where they're from. Call it for any question about the user's own things before answering: their documents and rules (\"by our rules, when…\"), where something is (\"where are payments kept\", \"the query that counts churn\"), how they do something.",
            params: s(json!({"type": "object", "properties": {"text": {"type": "string", "description": "what to look for, in words"}, "k": {"type": "integer", "description": "how many pieces, default 8"}}, "required": ["text"]})),
        });
    }
    if run {
        v.push(ToolDef {
            name: "run_sql",
            about: "Runs SQL on a connection, in a session of your own (apart from the user's tabs), and gives back its rows (or what it did, or its error). It may change data: be careful, say what you'll run first.",
            params: s(json!({"type": "object", "properties": {"conn": {"type": "string"}, "sql": {"type": "string"}, "max_rows": {"type": "integer", "description": "default 100"}}, "required": ["sql"]})),
        });
    }
    v
}

/// A tool's outcome: its answer, or a query still running (its key).
pub enum Exec {
    Done(String),
    Wait(Wait),
}

/// Waited for: a query in the model's session (by `key`), or an answer
/// made on another thread (`later`).
pub struct Wait {
    pub later: Option<crossbeam_channel::Receiver<String>>,
    pub key: String,
    pub since: Instant,
    pub max_rows: usize,
    /// The session's log before it (what was there isn't this query's).
    pub from: usize,
}

fn arg<'a>(c: &'a Call, k: &str) -> Option<&'a str> {
    c.args.get(k).and_then(Value::as_str).filter(|s| !s.is_empty())
}

fn err(s: impl Into<String>) -> Exec {
    Exec::Done(format!("Error: {}", s.into()))
}

pub fn run(app: &mut App, c: &Call) -> Exec {
    match c.name.as_str() {
        "list_tabs" => Exec::Done(list_tabs(app)),
        "read_tab" => read_tab(app, arg(c, "tab_id")),
        "read_results" => read_results(app, arg(c, "tab_id"), c.args.get("max_rows").and_then(Value::as_u64).unwrap_or(50) as usize),
        "edit_tab" => edit_tab(app, c),
        "show_in_app" => show_in_app(app, c),
        "new_tab" => {
            let text = arg(c, "text").unwrap_or("").to_string();
            let conn = arg(c, "conn").filter(|id| app.spec(id).is_some()).map(str::to_string);
            let cells: Vec<crate::config::Cell> = c
                .args
                .get("cells")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|x| {
                    let text = x.get("text").and_then(Value::as_str)?.to_string();
                    let kind = if x.get("kind").and_then(Value::as_str).is_some_and(|k| k.eq_ignore_ascii_case("markdown") || k.eq_ignore_ascii_case("md")) { crate::config::CellKind::Markdown } else { crate::config::CellKind::Sql };
                    Some(crate::config::Cell { kind, text, ..Default::default() })
                })
                .collect();
            if text.trim().is_empty() && cells.is_empty() {
                return err("give its text (a script) or cells (a notebook)");
            }
            app.new_tab(arg(c, "title").map(str::to_string), if cells.is_empty() { text } else { String::new() }, conn);
            if !cells.is_empty() {
                app.tab_mut().notebook = Some(crate::config::Notebook { on: true, cells });
            }
            let title = crate::ui::tab_title(app.tab());
            app.spot = Some(crate::spot::Spot::new(&title, None).at(egui::Id::new(("tab-rect", &app.tab().id))));
            Exec::Done(format!("Opened: tab_id {}", app.tab().id))
        }
        "list_connections" => Exec::Done(list_connections(app)),
        "list_tables" => list_tables(app, arg(c, "conn"), arg(c, "schema"), arg(c, "filter")),
        "describe_table" => describe(app, arg(c, "conn"), arg(c, "schema"), arg(c, "table").unwrap_or("")),
        "search_schema" => search_schema(app, arg(c, "conn"), arg(c, "text").unwrap_or("")),
        "search_knowledge" => search_knowledge(app, c),
        "list_boards" => Exec::Done(app.boards.list.iter().map(|(id, n)| format!("{id}\t{n}")).collect::<Vec<_>>().join("\n")),
        "read_board" => read_board(app, arg(c, "board_id").unwrap_or("")),
        "create_board" => create_board(app, c),
        "list_dashboards" => Exec::Done(app.dashes.list.iter().map(|(id, n)| format!("{id}\t{n}")).collect::<Vec<_>>().join("\n")),
        "read_dashboard" => read_dashboard(app, arg(c, "dashboard_id").unwrap_or("")),
        "create_dashboard" => create_dashboard(app, c),
        "edit_dashboard" => edit_dashboard(app, c),
        "notes_list" => Exec::Done(notes_index()),
        "note_read" => Exec::Done(notes().get(arg(c, "name").unwrap_or("")).cloned().unwrap_or_else(|| "Error: no such note".into())),
        "note_write" => {
            let mut n = notes();
            n.insert(arg(c, "name").unwrap_or("note").to_string(), arg(c, "text").unwrap_or("").to_string());
            save_notes(&n);
            Exec::Done("Saved.".into())
        }
        "note_delete" => {
            let mut n = notes();
            let had = n.remove(arg(c, "name").unwrap_or("")).is_some();
            save_notes(&n);
            Exec::Done(if had { "Deleted." } else { "Error: no such note" }.into())
        }
        "make_document" => make_document(app, c),
        "run_sql" if app.settings.ai_run => run_sql(app, c),
        "run_sql" => err("running queries isn't allowed (the user hasn't turned it on in the settings)"),
        n => err(format!("no tool \"{n}\"")),
    }
}

fn list_tabs(app: &App) -> String {
    let cur = app.tab().id.clone();
    let mut out = Vec::new();
    for ws in &app.session.workspaces {
        out.push(format!("Workspace \"{}\":", ws.name));
        for tb in &ws.tabs {
            let kind = if tb.board.is_some() {
                "board"
            } else if tb.kanban {
                "kanban"
            } else if tb.dash.is_some() {
                "dashboard"
            } else if tb.notebook.is_some() {
                "notebook"
            } else if tb.compare.is_some() {
                "comparison"
            } else {
                "script"
            };
            let conn = app.tab_conn(ws, tb).and_then(|c| app.spec(&c).map(|s| format!(" conn={} ({})", c, s.name))).unwrap_or_default();
            out.push(format!("  {}\t\"{}\"\t{kind}{conn}{}", tb.id, tb.title, if tb.id == cur { "\t<- current" } else { "" }));
        }
    }
    out.join("\n")
}

/// The tab with this id (none: the current), with its workspace's index.
fn find(app: &App, id: Option<&str>) -> Option<(usize, usize)> {
    match id {
        None => Some((app.session.active, app.session.workspaces[app.session.active].active)),
        Some(id) => app.session.workspaces.iter().enumerate().find_map(|(w, ws)| ws.tabs.iter().position(|t| t.id == id).map(|k| (w, k))),
    }
}

fn read_tab(app: &mut App, id: Option<&str>) -> Exec {
    let Some((w, k)) = find(app, id) else { return err("no such tab") };
    {
        let tb = &app.session.workspaces[w].tabs[k];
        let mut seen = vec![(tb.id.clone(), tb.text.clone())];
        if let Some(nb) = &tb.notebook {
            seen.extend(nb.cells.iter().enumerate().map(|(n, x)| (format!("{}#{}", tb.id, n + 1), x.text.clone())));
        }
        app.ai.seen_new.extend(seen);
    }
    let ws = &app.session.workspaces[w];
    let tb = &ws.tabs[k];
    let conn = app.tab_conn(ws, tb);
    let mut out = format!("tab_id: {}\ntitle: {}\n", tb.id, tb.title);
    if let Some(c) = &conn {
        let kind = app.spec(c).map(|s| s.kind.name()).unwrap_or("");
        out.push_str(&format!("connection: {c} ({kind})\n"));
    }
    match &tb.notebook {
        Some(nb) => {
            for (n, cell) in nb.cells.iter().enumerate() {
                out.push_str(&format!("\n--- cell {} ({:?}) ---\n{}\n", n + 1, cell.kind, cell.text));
            }
        }
        None => out.push_str(&format!("\n{}\n", tb.full_text())),
    }
    if let Some(rt) = app.rt.get(&tb.id) {
        if let Some(e) = rt.log.iter().rev().find(|l| l.kind == crate::app::LogKind::Error) {
            out.push_str(&format!("\nlast error: {}", e.text));
            if let Some(i) = &e.err {
                out.push_str(&format!("\nserver's text: {}", i.raw));
            }
            if let Some(at) = e.at {
                out.push_str(&format!("\nat line {}", crate::app::line_of(&tb.full_text(), at)));
            }
            out.push('\n');
        }
        if let Some(r) = rt.results.last() {
            out.push_str(&format!("\nlast result: {} rows, columns: {}\n", r.table.rows.len(), r.table.cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(", ")));
        }
    }
    Exec::Done(out)
}

/// Rows as text: a header, tab-separated values.
fn rows_text(table: &crate::db::Table, max: usize) -> String {
    let mut out = table.cols.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join("\t");
    for r in table.rows.iter().take(max) {
        out.push('\n');
        out.push_str(&r.iter().map(|v| v.as_deref().unwrap_or("NULL").replace(['\t', '\n'], " ")).collect::<Vec<_>>().join("\t"));
    }
    if table.rows.len() > max || table.more {
        out.push_str(&format!("\n… ({} rows shown of {}{})", max.min(table.rows.len()), table.rows.len(), if table.more { "+" } else { "" }));
    }
    out
}

fn read_results(app: &App, id: Option<&str>, max: usize) -> Exec {
    let Some((w, k)) = find(app, id) else { return err("no such tab") };
    let tb = &app.session.workspaces[w].tabs[k];
    let Some(rt) = app.rt.get(&tb.id) else { return Exec::Done("No results.".into()) };
    if rt.results.is_empty() {
        return Exec::Done("No results.".into());
    }
    Exec::Done(rt.results.iter().map(|r| format!("-- {}\n{}", r.sql.trim(), rows_text(&r.table, max))).collect::<Vec<_>>().join("\n\n"))
}

/// Tables the new text names that aren't in the database (as the hints
/// know it) nor CTEs, and the old one didn't.
fn made_up_tables(app: &App, w: usize, k: usize, before: &str, after: &str) -> Vec<String> {
    let ws = &app.session.workspaces[w];
    let Some(conn) = app.tab_conn(ws, &ws.tabs[k]) else { return Vec::new() };
    let h = app.hints_of(Some(&conn));
    if h.rels.is_empty() {
        return Vec::new();
    }
    let d = app.dialect_of(Some(&conn));
    let known = crate::sql::check::Known::new(&h.rels);
    let no_table = t("Такой таблицы нет в базе", "No such table in the database");
    let missing = |text: &str| -> std::collections::BTreeSet<String> {
        crate::sql::check::check(text, d, Some(&known)).into_iter().filter(|i| i.msg == no_table).filter_map(|i| text.get(i.range.clone()).map(|x| x.trim_matches('"').to_lowercase())).collect()
    };
    let was = missing(before);
    missing(after).into_iter().filter(|x| !was.contains(x)).collect()
}

fn edit_tab(app: &mut App, c: &Call) -> Exec {
    let Some((w, k)) = find(app, arg(c, "tab_id")) else { return err("no such tab") };
    let cell = c.args.get("cell").and_then(Value::as_u64).map(|n| n as usize);
    let tb = &app.session.workspaces[w].tabs[k];
    if tb.board.is_some() || tb.dash.is_some() || tb.kanban || tb.compare.is_some() {
        return err("this tab has no code");
    }
    let id = tb.id.clone();
    let before = match (&tb.notebook, cell) {
        (Some(nb), Some(n)) => match nb.cells.get(n.wrapping_sub(1)) {
            Some(x) => x.text.clone(),
            None => return err("no such cell"),
        },
        (Some(_), None) => return err("a notebook: say which cell"),
        (None, _) => tb.text.clone(),
    };
    let seen_key = match cell {
        Some(n) => format!("{id}#{n}"),
        None => id.clone(),
    };
    if tb.lock == Some(true) {
        app.nudge_lock(&id);
        return err("the tab is locked: it shows the code of a database object, and only the user unlocks it, by a click on the padlock over the code (nothing changed). Ask for that, or put the new code in a new tab");
    }
    let after = if let Some(t) = c.args.get("text").and_then(Value::as_str) {
        // (Small models write a whole new text unread, losing the rest.)
        if app.ai.seen.get(&seen_key) != Some(&before) {
            return err("read_tab first: `text` replaces all of it, and you haven't seen it as it is now (nothing changed). Or give `edits` with exact `find` texts");
        }
        t.to_string()
    } else {
        let Some(edits) = c.args.get("edits").and_then(Value::as_array) else {
            return err("give `edits`: an array of {\"find\": …, \"replace\": …} objects (not a string), or `text` (nothing changed)");
        };
        let mut s = before.clone();
        for e in edits {
            let f = e.get("find").and_then(Value::as_str).unwrap_or("");
            let r = e.get("replace").and_then(Value::as_str).unwrap_or("");
            match s.matches(f).count() {
                _ if f.is_empty() => return err("an edit's `find` is empty"),
                0 => return err(format!("not found: {f:?} (nothing changed; read the tab again)")),
                1 => s = s.replacen(f, r, 1),
                n => return err(format!("{f:?} occurs {n} times: give more of the text around it (nothing changed)")),
            }
        }
        s
    };
    if after == before {
        return Exec::Done("Nothing changed.".into());
    }
    // (A table that doesn't exist put in — a part moved out and named,
    // say: the script would no longer run.)
    let made_up = made_up_tables(app, w, k, &before, &after);
    if !made_up.is_empty() {
        return err(format!(
            "refused, nothing changed: {} — no such table or view in the database, nor a CTE of the script: it wouldn't run. Leave the script as it was; to use a part moved out, put it in a WITH (CTE) in the script, or create a view first (said to the user)",
            made_up.iter().map(|t| format!("\"{t}\"")).collect::<Vec<_>>().join(", ")
        ));
    }
    app.ai.seen_new.insert(seen_key, after.clone());
    let tb = &mut app.session.workspaces[w].tabs[k];
    let cell_id = match (&mut tb.notebook, cell) {
        (Some(nb), Some(n)) => {
            let x = &mut nb.cells[n - 1];
            x.text = after.clone();
            Some(x.id.clone())
        }
        _ => {
            tb.text = after.clone();
            tb.modified = tb.path.is_some();
            None
        }
    };
    let marks = if before.len() + after.len() < 400_000 { crate::diff::words(&before, &after).1 } else { Vec::new() };
    let n = marks.len();
    let rt = app.rt.entry(id.clone()).or_default();
    // (Earlier changes not taken yet: the first "before" kept.)
    let first = rt.ai_edit.as_ref().filter(|e| e.cell == cell_id).map(|e| e.before.clone()).unwrap_or(before);
    rt.ai_edit = Some(crate::ai_ui::AiEdit { before: first, after: after.clone(), cell: cell_id.clone() });
    if cell_id.is_none() {
        rt.ed.ai_marks = marks;
        rt.ed.ai_marks_for = after;
    }
    app.touch();
    let held = hold_tiles(app, &id, cell_id.as_deref());
    Exec::Done(format!("Changed ({n} places marked for the user to see).{}", if held > 0 { format!(" It feeds {held} dashboard tile(s): they wait for the user to run them.") } else { String::new() }))
}

/// Tiles fed by a tab (or its cell) the AI changed: held till the user
/// runs them, when it may not run queries. How many.
fn hold_tiles(app: &mut App, tab: &str, cell: Option<&str>) -> usize {
    if app.settings.ai_run {
        return 0;
    }
    let mut n = 0;
    for (id, _) in app.dashes.list.clone() {
        let Some(d) = app.dashes.get(&id) else { continue };
        let mut changed = false;
        for tl in d.tiles.iter_mut().filter(|tl| tl.source.tab == tab && tl.source.cell.as_deref() == cell && !tl.held) {
            tl.held = true;
            changed = true;
            n += 1;
        }
        if changed {
            let _ = crate::dash::save(d);
        }
    }
    n
}

fn list_connections(app: &App) -> String {
    app.conns.list.iter().map(|s| format!("{}\t\"{}\"\t{}\t{}", s.id, s.name, s.kind.name(), if app.live.contains_key(&s.id) { "connected" } else { "not connected" })).collect::<Vec<_>>().join("\n")
}

/// The connection meant: given, else the current tab's.
fn conn_of(app: &App, c: Option<&str>) -> Option<String> {
    match c {
        Some(id) => app.conns.list.iter().find(|s| s.id == id || s.name.eq_ignore_ascii_case(id)).map(|s| s.id.clone()),
        None => app.tab_conn(app.ws(), app.tab()),
    }
}

fn list_tables(app: &mut App, conn: Option<&str>, schema: Option<&str>, filter: Option<&str>) -> Exec {
    let Some(conn) = conn_of(app, conn) else { return err("no such connection (list_connections)") };
    let h = app.hints_of(Some(&conn));
    if h.rels.is_empty() {
        if app.live.contains_key(&conn) {
            app.refresh_relations(&conn);
        }
        return err("its tables aren't known yet (not connected, or still loading): try again in a few seconds");
    }
    let f = filter.map(str::to_lowercase);
    let v: Vec<String> = h.rels.iter().filter(|r| schema.is_none_or(|s| r.schema.eq_ignore_ascii_case(s)) && f.as_ref().is_none_or(|f| r.name.to_lowercase().contains(f))).take(800).map(|r| format!("{}.{}\t{} columns", r.schema, r.name, r.cols.len())).collect();
    Exec::Done(if v.is_empty() { "None.".into() } else { v.join("\n") })
}

/// The tables a connection's hints know, written short for the model:
/// `schema.table(col type, …)`, keys after. None when there's nothing, or
/// more than `max` characters of it (then the tools).
pub fn schema_brief(app: &App, conn: &str, max: usize) -> Option<String> {
    let h = app.hints_of(Some(conn));
    if h.rels.is_empty() {
        return None;
    }
    let mut out = String::new();
    for r in h.rels.iter().filter(|r| !r.written) {
        let cols: Vec<String> = r.cols.iter().map(|(n, t)| if t.is_empty() { n.clone() } else { format!("{n} {}", t.to_lowercase()) }).collect();
        out.push_str(&format!("{}.{}({})", r.schema, r.name, cols.join(", ")));
        let pk: Vec<&crate::db::Constraint> = h.keys.iter().filter(|k| k.table.eq_ignore_ascii_case(&r.name) && k.schema.eq_ignore_ascii_case(&r.schema)).collect();
        for k in pk {
            if k.ref_table.is_empty() {
                out.push_str(&format!(" pk({})", k.cols.join(",")));
            } else {
                out.push_str(&format!(" fk({})->{}.{}", k.cols.join(","), k.ref_table, k.ref_cols.join(",")));
            }
        }
        out.push('\n');
        if out.len() > max {
            return None;
        }
    }
    Some(out)
}

/// Tables, columns and functions (with their parameters) whose names hold
/// the text: what the editor's hints know.
fn search_schema(app: &mut App, conn: Option<&str>, text: &str) -> Exec {
    let Some(conn) = conn_of(app, conn) else { return err("no such connection (list_connections)") };
    let h = app.hints_of(Some(&conn));
    if h.rels.is_empty() && h.routines.is_empty() {
        if app.live.contains_key(&conn) {
            app.refresh_relations(&conn);
        }
        return err("nothing known yet (not connected, or still loading): try again in a few seconds");
    }
    let q = text.trim().to_lowercase();
    if q.is_empty() {
        return err("give a text to look for");
    }
    let mut out = Vec::new();
    for r in h.rels.iter().filter(|r| !r.written) {
        let hit_t = r.name.to_lowercase().contains(&q);
        let cols: Vec<String> = r.cols.iter().filter(|(n, _)| n.to_lowercase().contains(&q)).map(|(n, t)| format!("{n} {t}")).collect();
        if hit_t {
            out.push(format!("table {}.{} ({} columns)", r.schema, r.name, r.cols.len()));
        }
        for c in cols {
            out.push(format!("column {}.{}.{c}", r.schema, r.name));
        }
    }
    for f in h.routines.iter().filter(|f| f.name.to_lowercase().contains(&q) || f.package.to_lowercase().contains(&q)) {
        let args: Vec<String> = f.args.iter().map(|a| format!("{}{} {}{}", if a.mode.is_empty() || a.mode.eq_ignore_ascii_case("in") { String::new() } else { format!("{} ", a.mode.to_lowercase()) }, a.name, a.ty.to_lowercase(), if a.default { " = …" } else { "" })).collect();
        let pkg = if f.package.is_empty() { String::new() } else { format!("{}.", f.package) };
        out.push(format!("function {}.{pkg}{}({})", f.schema, f.name, args.join(", ")));
    }
    let n = out.len();
    out.truncate(200);
    if n > 200 {
        out.push(format!("… and {} more: narrow the text", n - 200));
    }
    Exec::Done(if out.is_empty() { "None.".into() } else { out.join("\n") })
}

fn describe(app: &App, conn: Option<&str>, schema: Option<&str>, table: &str) -> Exec {
    let Some(conn) = conn_of(app, conn) else { return err("no such connection") };
    let (sch, name) = match (schema, table.rsplit_once('.')) {
        (None, Some((s, n))) => (Some(s), n),
        (s, _) => (s, table),
    };
    let h = app.hints_of(Some(&conn));
    let Some(r) = h.rels.iter().find(|r| r.name.eq_ignore_ascii_case(name) && sch.is_none_or(|s| r.schema.eq_ignore_ascii_case(s))) else { return err("no such table (list_tables)") };
    let mut out = format!("{}.{}\n", r.schema, r.name);
    for (n, ty) in &r.cols {
        out.push_str(&format!("  {n}\t{ty}\n"));
    }
    for k in h.keys.iter().filter(|k| k.table.eq_ignore_ascii_case(&r.name) && k.schema.eq_ignore_ascii_case(&r.schema)) {
        if k.ref_table.is_empty() {
            out.push_str(&format!("primary key ({})\n", k.cols.join(", ")));
        } else {
            out.push_str(&format!("foreign key ({}) -> {}.{} ({})\n", k.cols.join(", "), k.ref_schema, k.ref_table, k.ref_cols.join(", ")));
        }
    }
    for k in h.keys.iter().filter(|k| k.ref_table.eq_ignore_ascii_case(&r.name) && k.ref_schema.eq_ignore_ascii_case(&r.schema)) {
        out.push_str(&format!("referenced by {}.{} ({})\n", k.schema, k.table, k.cols.join(", ")));
    }
    Exec::Done(out)
}

fn read_board(app: &mut App, id: &str) -> Exec {
    let Some(o) = app.boards.get(id) else { return err("no such board") };
    let b = &o.board;
    let name_of = |id: u64| b.items.iter().find(|i| i.id == id).map(item_name).unwrap_or_default();
    let mut out = format!("{}\n", b.name);
    for it in &b.items {
        out.push_str(&format!("- {}\n", item_text(it)));
    }
    for l in &b.links {
        out.push_str(&format!("link: {} -> {}{}\n", name_of(l.from), name_of(l.to), if l.label.is_empty() { String::new() } else { format!(" \"{}\"", l.label) }));
    }
    Exec::Done(out)
}

fn item_name(it: &crate::board::Item) -> String {
    use crate::board::Kind;
    match &it.kind {
        Kind::Frame { text, .. } | Kind::Text { text, .. } => text.lines().next().unwrap_or("").to_string(),
        Kind::Zone { title, .. } => title.clone(),
        Kind::Entity { name, .. } | Kind::Object { name, .. } => name.clone(),
        Kind::Workspace { name, .. } => name.clone(),
        Kind::Notebook { snap, .. } => snap.title.clone(),
        _ => format!("#{}", it.id),
    }
}

fn item_text(it: &crate::board::Item) -> String {
    use crate::board::Kind;
    match &it.kind {
        Kind::Frame { text, .. } => format!("shape: {text}"),
        Kind::Text { text, .. } => format!("text: {text}"),
        Kind::Zone { title, .. } => format!("zone: {title}"),
        Kind::Entity { name, fields, note } => format!("table (sketched) {name}: {}{}", fields.iter().map(|f| format!("{} {}{}", f.name, f.ty, if f.key { " key" } else { "" })).collect::<Vec<_>>().join(", "), if note.is_empty() { String::new() } else { format!(" — {note}") }),
        Kind::Object { name, cols, path, note, .. } => format!("{} {name}: {}{}", path.first().cloned().unwrap_or_default(), cols.iter().map(|(n, t)| format!("{n} {t}")).collect::<Vec<_>>().join(", "), if note.is_empty() { String::new() } else { format!(" — {note}") }),
        Kind::Notebook { snap, .. } => format!("script \"{}\"", snap.title),
        Kind::Workspace { name, .. } => format!("workspace {name}"),
        _ => item_name(it),
    }
}

fn create_board(app: &mut App, c: &Call) -> Exec {
    use crate::board::{self, Field, Kind, Shape};
    use egui::{Pos2, Rect, Vec2};
    let name = arg(c, "name").unwrap_or("AI");
    let id = app.boards.create(name);
    let mut b = match app.boards.get(&id) {
        Some(o) => o.board.clone(),
        None => return err("couldn't make the board"),
    };
    // The database's tables: as from the tree, keys' links drawn by themselves.
    let tables: Vec<String> = c.args.get("tables").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect();
    let mut notes = Vec::new();
    if !tables.is_empty() {
        match conn_of(app, arg(c, "conn")) {
            Some(conn) => {
                let known = app.hints_of(Some(&conn)).rels.len();
                crate::board_ui::add_tables(app, &mut b, &conn, &tables, Pos2::ZERO);
                // (Names it made up, or got wrong: said, to look up.)
                let h = app.hints_of(Some(&conn));
                let missing: Vec<&String> = tables.iter().filter(|n| !h.rels.iter().any(|r| n.eq_ignore_ascii_case(&r.name) || n.eq_ignore_ascii_case(&format!("{}.{}", r.schema, r.name)))).collect();
                if known > 0 && !missing.is_empty() {
                    notes.push(format!("no such tables, not put: {} (list_tables)", missing.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(", ")));
                }
                if known == 0 {
                    notes.push("its tables aren't loaded yet: none put".to_string());
                }
            }
            None => notes.push("no connection for the tables".into()),
        }
    }
    // Below them: the sketched tables, then the notes.
    let mut y = b.items.iter().map(|i| i.rect[1] + i.rect[3]).fold(0.0_f32, f32::max) + board::GRID * 3.0;
    let mut x = 0.0;
    let mut row_h: f32 = 0.0;
    let mut place = |b: &mut crate::board::Board, w: f32, h: f32, kind: Kind, color: [u8; 3]| -> u64 {
        if x > 1400.0 {
            x = 0.0;
            y += row_h + board::GRID * 2.0;
            row_h = 0.0;
        }
        let id = b.add(Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h)), color, kind);
        let h = b.items.iter().find(|i| i.id == id).map_or(h, |i| i.rect[3]);
        x += w + board::GRID * 2.0;
        row_h = row_h.max(h);
        id
    };
    for e in c.args.get("entities").and_then(Value::as_array).into_iter().flatten() {
        let fields = e.get("fields").and_then(Value::as_array).into_iter().flatten().map(|f| Field { name: f.get("name").and_then(Value::as_str).unwrap_or("").into(), ty: f.get("type").and_then(Value::as_str).unwrap_or("").into(), key: f.get("key").and_then(Value::as_bool).unwrap_or(false), note: String::new() }).collect();
        place(&mut b, 240.0, 100.0, Kind::Entity { name: e.get("name").and_then(Value::as_str).unwrap_or("").into(), fields, note: String::new() }, [90, 140, 220]);
    }
    for n in c.args.get("notes").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str) {
        place(&mut b, 260.0, 120.0, Kind::Frame { shape: Shape::Note, text: n.to_string(), fill: true }, [240, 200, 90]);
    }
    let mut missing = Vec::new();
    for l in c.args.get("links").and_then(Value::as_array).into_iter().flatten() {
        let find = |n: &str| b.items.iter().find(|i| item_name(i).eq_ignore_ascii_case(n)).map(|i| i.id);
        let (f, t) = (l.get("from").and_then(Value::as_str).unwrap_or(""), l.get("to").and_then(Value::as_str).unwrap_or(""));
        match (find(f), find(t)) {
            (Some(a), Some(z)) => b.link(a, z, l.get("label").and_then(Value::as_str).unwrap_or("")),
            _ => missing.push(format!("{f} -> {t}")),
        }
    }
    if !missing.is_empty() {
        notes.push(format!("links not made (no such items): {}", missing.join(", ")));
    }
    let _ = board::save(&b);
    if let Some(o) = app.boards.get(&id) {
        o.board = b.clone();
        o.committed = b;
    }
    app.open_board(&id);
    app.ctx.data_mut(|d| d.insert_temp(egui::Id::new("board-fit"), true));
    Exec::Done(format!("Made and opened: board_id {id}{}", if notes.is_empty() { String::new() } else { format!(" ({})", notes.join("; ")) }))
}

fn read_dashboard(app: &mut App, id: &str) -> Exec {
    let Some(d) = app.dashes.get(id).cloned() else { return err("no such dashboard") };
    let mut out = format!("{}\n", d.name);
    for tl in &d.tiles {
        out.push_str(&format!(
            "- tile_id {}: \"{}\" {:?} {}x{} every {}s{}{}{}\n  {}\n",
            tl.id,
            tl.title,
            tl.chart,
            tl.w,
            tl.h,
            tl.every,
            if tl.x_col.is_empty() { String::new() } else { format!(" x_col {}", tl.x_col) },
            if tl.y_cols.is_empty() { String::new() } else { format!(" y_cols {}", tl.y_cols.join(",")) },
            if tl.held { " (waits for the user to run it)" } else { "" },
            tile_sql(app, &tl.source).trim()
        ));
    }
    Exec::Done(out)
}

fn tile_sql(app: &App, s: &crate::dash::Source) -> String {
    let Some(tb) = app.session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == s.tab) else { return String::new() };
    match &s.cell {
        Some(c) => tb.notebook.as_ref().and_then(|n| n.cells.iter().find(|x| x.id == *c)).map(|x| x.text.clone()).unwrap_or_default(),
        None => tb.full_text(),
    }
}

/// Changes a dashboard: tiles' look and interval as they are; a new query
/// (into the tile's tab) held till the user runs it unless it may run
/// queries; tiles added and removed.
fn edit_dashboard(app: &mut App, c: &Call) -> Exec {
    let id = arg(c, "dashboard_id").unwrap_or("").to_string();
    // (New tiles on the connection of its first one, unless said.)
    let Some(first_tab) = app.dashes.get(&id).map(|d| d.tiles.first().map(|tl| tl.source.tab.clone()).unwrap_or_default()) else { return err("no such dashboard (list_dashboards)") };
    let conn = match arg(c, "conn") {
        Some(_) => conn_of(app, arg(c, "conn")),
        None => app.session.workspaces.iter().find_map(|ws| ws.tabs.iter().find(|tb| tb.id == first_tab).and_then(|tb| app.tab_conn(ws, tb))).or_else(|| conn_of(app, None)),
    };
    let d = app.dialect_of(conn.as_deref());
    let edits: Vec<Value> = c.args.get("tiles").and_then(Value::as_array).cloned().unwrap_or_default();
    // (All checked first: nothing changed by half.)
    for e in &edits {
        if let Some(sql) = e.get("sql").and_then(Value::as_str) {
            if let Err(x) = crate::dash::one_select(sql, d) {
                return err(format!("{x} (nothing changed)"));
            }
        }
        if let Some(t) = e.get("tile_id").and_then(Value::as_u64) {
            if app.dashes.get(&id).and_then(|dd| dd.tile(t)).is_none() {
                return err(format!("no tile {t} (read_dashboard; nothing changed)"));
            }
        } else if e.get("sql").is_none() {
            return err("a new tile needs its sql (nothing changed)");
        }
    }
    let run = app.settings.ai_run;
    let mut said = Vec::new();
    for e in &edits {
        let s_ = |k: &str| e.get(k).and_then(Value::as_str).map(str::to_string);
        match e.get("tile_id").and_then(Value::as_u64) {
            Some(t) if e.get("remove").and_then(Value::as_bool) == Some(true) => {
                if let Some(dd) = app.dashes.get(&id) {
                    dd.tiles.retain(|x| x.id != t);
                    dd.rise(None);
                }
                app.rt.remove(&crate::dash::key(&id, t));
                said.push(format!("tile {t} removed"));
            }
            Some(t) => {
                // A new query: into its source.
                let mut held = false;
                if let Some(sql) = s_("sql") {
                    let src = app.dashes.get(&id).and_then(|dd| dd.tile(t)).map(|x| x.source.clone()).unwrap_or_default();
                    // (Changed in place only in the dashboard's own notebook and
                    // used by no other tile: else the user's tab or another
                    // tile's query would change; it gets a new one.)
                    let own = app.dashes.get(&id).map(|d| d.notebook.clone()).unwrap_or_default();
                    let shared = app.dashes.uses.get(&src.tab).map_or(0, |v| v.iter().filter(|u| u.cell == src.cell).count()) > 1;
                    if tile_sql(app, &src).trim() != sql.trim() && (src.tab != own || src.cell.is_none() || shared) {
                        let title = app.dashes.get(&id).and_then(|dd| dd.tile(t)).map(|x| x.title.clone()).unwrap_or_default();
                        let (source, _) = tile_source(app, &id, &conn, &title, &sql);
                        if let Some(x) = app.dashes.get(&id).and_then(|dd| dd.tile_mut(t)) {
                            x.source = source;
                        }
                        held = !run;
                    } else if tile_sql(app, &src).trim() != sql.trim() {
                        if let Some(tb) = app.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == src.tab) {
                            match (&mut tb.notebook, &src.cell) {
                                (Some(nb), Some(cid)) => {
                                    if let Some(x) = nb.cells.iter_mut().find(|x| x.id == *cid) {
                                        x.text = sql.clone();
                                    }
                                }
                                _ => tb.text = sql.clone(),
                            }
                        }
                        held = !run;
                    }
                }
                let Some(tl) = app.dashes.get(&id).and_then(|dd| dd.tile_mut(t)) else { continue };
                if let Some(v) = s_("title") {
                    tl.title = v;
                }
                if let Some(v) = s_("chart") {
                    tl.chart = chart(&v);
                }
                if let Some(v) = e.get("every").and_then(Value::as_u64) {
                    tl.every = v as u32;
                }
                if let Some(v) = s_("x_col") {
                    tl.x_col = v;
                }
                if let Some(v) = e.get("y_cols").and_then(Value::as_array) {
                    tl.y_cols = v.iter().filter_map(|x| x.as_str().map(str::to_string)).collect();
                }
                if let Some(v) = e.get("w").and_then(Value::as_i64) {
                    tl.w = v.clamp(1, 12) as i32;
                }
                if let Some(v) = e.get("h").and_then(Value::as_i64) {
                    tl.h = v.clamp(1, 12) as i32;
                }
                tl.held |= held;
                said.push(format!("tile {t} changed{}", if held { " (its new query waits for the user to run it)" } else { "" }));
            }
            None => {
                let title = s_("title").unwrap_or_default();
                let (source, again) = tile_source(app, &id, &conn, &title, &s_("sql").unwrap_or_default());
                let tile = crate::dash::Tile {
                    w: e.get("w").and_then(Value::as_i64).unwrap_or(6).clamp(1, 12) as i32,
                    h: e.get("h").and_then(Value::as_i64).unwrap_or(4).clamp(1, 12) as i32,
                    title,
                    source,
                    chart: chart(&s_("chart").unwrap_or_else(|| "line".into())),
                    every: e.get("every").and_then(Value::as_u64).unwrap_or(0) as u32,
                    x_col: s_("x_col").unwrap_or_default(),
                    y_cols: e.get("y_cols").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                    held: !run,
                    ..Default::default()
                };
                let n = app.dashes.get(&id).map(|dd| dd.add(tile)).unwrap_or_default();
                said.push(format!("tile {n} added{}{}", again.map(|a| format!(" (its query: {a}, used again)")).unwrap_or_default(), if run { "" } else { " (waits for the user to run it)" }));
            }
        }
    }
    if let Some(dd) = app.dashes.get(&id) {
        let _ = crate::dash::save(dd);
    }
    if let Some(n) = arg(c, "name") {
        if let Some(dd) = app.dashes.get(&id) {
            dd.name = n.to_string();
            let _ = crate::dash::save(dd);
        }
        app.dashes.list = crate::dash::list();
    }
    app.dashes.reindex();
    app.touch();
    Exec::Done(if said.is_empty() { "Nothing changed.".into() } else { said.join("; ") })
}

fn chart(s: &str) -> crate::dash::Chart {
    use crate::dash::Chart;
    match s.to_lowercase().as_str() {
        "number" => Chart::Number,
        "table" => Chart::Table,
        "area" => Chart::Area,
        "bars" | "bar" | "column" | "columns" => Chart::Bars,
        "stacked" => Chart::Stacked,
        "hbars" | "hbar" => Chart::HBars,
        "pie" => Chart::Pie,
        "donut" => Chart::Donut,
        "scatter" => Chart::Scatter,
        "gauge" => Chart::Gauge,
        "heatmap" => Chart::Heatmap,
        _ => Chart::Line,
    }
}

/// A query as compared: no comments' ends, case, spaces or the last ";".
fn same_sql(s: &str) -> String {
    s.trim().trim_end_matches(';').split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase()
}

/// Where a tile's query (made by the model) is kept: the same query
/// already in a tab or a notebook's cell on that connection, used again;
/// else a new cell in the dashboard's own notebook (made the first time,
/// in the current workspace). With what was used again, if so.
fn tile_source(app: &mut App, dash: &str, conn: &Option<String>, title: &str, sql: &str) -> (crate::dash::Source, Option<String>) {
    let want = same_sql(sql);
    for ws in &app.session.workspaces {
        for tb in ws.tabs.iter().filter(|tb| tb.board.is_none() && tb.dash.is_none() && tb.compare.is_none()) {
            if app.tab_conn(ws, tb) != *conn {
                continue;
            }
            match tb.notebook.as_ref().filter(|n| n.on) {
                Some(nb) => {
                    if let Some(cell) = nb.cells.iter().find(|c| c.kind == crate::config::CellKind::Sql && same_sql(&c.text) == want) {
                        return (crate::dash::Source { tab: tb.id.clone(), cell: Some(cell.id.clone()) }, Some(format!("the cell of notebook \"{}\"", crate::ui::tab_title(tb))));
                    }
                }
                None if tb.other.is_none() && same_sql(&tb.text) == want => return (crate::dash::Source { tab: tb.id.clone(), cell: None }, Some(format!("tab \"{}\"", crate::ui::tab_title(tb)))),
                None => {}
            }
        }
    }
    let (dname, nb_id) = app.dashes.get(dash).map(|d| (d.name.clone(), d.notebook.clone())).unwrap_or_default();
    let exists = !nb_id.is_empty() && app.session.workspaces.iter().any(|w| w.tabs.iter().any(|tb| tb.id == nb_id && tb.is_notebook()));
    let nb_id = if exists {
        nb_id
    } else {
        let before = app.session.workspaces[app.session.active].active;
        app.new_tab(Some(format!("📊 {dname}")), String::new(), conn.clone());
        let id = app.tab().id.clone();
        app.tab_mut().notebook = Some(crate::config::Notebook { on: true, cells: Vec::new() });
        app.session.workspaces[app.session.active].active = before;
        if let Some(d) = app.dashes.get(dash) {
            d.notebook = id.clone();
        }
        id
    };
    let cell = crate::config::Cell { text: sql.trim().to_string(), ..Default::default() };
    let cid = cell.id.clone();
    if let Some(nb) = app.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == nb_id).and_then(|tb| tb.notebook.as_mut()) {
        if !title.is_empty() {
            nb.cells.push(crate::config::Cell { kind: crate::config::CellKind::Markdown, text: format!("### {title}"), ..Default::default() });
        }
        nb.cells.push(cell);
    }
    (crate::dash::Source { tab: nb_id, cell: Some(cid) }, None)
}

fn create_dashboard(app: &mut App, c: &Call) -> Exec {
    let conn = conn_of(app, arg(c, "conn"));
    let d = app.dialect_of(conn.as_deref());
    let tiles: Vec<Value> = c.args.get("tiles").and_then(Value::as_array).cloned().unwrap_or_default();
    if tiles.is_empty() {
        return err("no tiles");
    }
    // (All checked first: nothing made of a wrong one.)
    for (k, tl) in tiles.iter().enumerate() {
        let sql = tl.get("sql").and_then(Value::as_str).unwrap_or("");
        if let Err(e) = crate::dash::one_select(sql, d) {
            return err(format!("tile {}: {e}", k + 1));
        }
    }
    let name = arg(c, "name").unwrap_or("AI");
    let id = app.dashes.create(name);
    let mut reused = Vec::new();
    for tl in &tiles {
        let title = tl.get("title").and_then(Value::as_str).unwrap_or("").to_string();
        let (source, again) = tile_source(app, &id, &conn, &title, tl.get("sql").and_then(Value::as_str).unwrap_or(""));
        reused.extend(again);
        let tile = crate::dash::Tile {
            w: tl.get("w").and_then(Value::as_i64).unwrap_or(6).clamp(1, 12) as i32,
            h: tl.get("h").and_then(Value::as_i64).unwrap_or(4).clamp(1, 12) as i32,
            title,
            source,
            chart: chart(tl.get("chart").and_then(Value::as_str).unwrap_or("line")),
            every: tl.get("every").and_then(Value::as_u64).unwrap_or(0) as u32,
            x_col: tl.get("x_col").and_then(Value::as_str).unwrap_or("").to_string(),
            y_cols: tl.get("y_cols").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_string)).collect(),
            held: !app.settings.ai_run,
            ..Default::default()
        };
        if let Some(dd) = app.dashes.get(&id) {
            dd.add(tile);
        }
    }
    if let Some(dd) = app.dashes.get(&id) {
        let _ = crate::dash::save(dd);
    }
    app.dashes.reindex();
    app.open_dash(&id);
    app.touch();
    let wait = if app.settings.ai_run { "" } else { " They wait for the user to look at the queries and run them (you may not run queries)." };
    let again = if reused.is_empty() { String::new() } else { format!(" Queries already written were used again: {}.", reused.join(", ")) };
    Exec::Done(format!("Made and opened: dashboard_id {id} ({} tiles; their new queries are cells of the notebook \"📊 {name}\").{again}{wait}", tiles.len()))
}

/// Something opened and pointed at on the screen; told once found or not.
fn show_in_app(app: &mut App, c: &Call) -> Exec {
    use crate::spot::Spot;
    let (tx, rx) = crossbeam_channel::bounded(1);
    let wait = |rx| Exec::Wait(Wait { later: Some(rx), key: String::new(), since: Instant::now(), max_rows: 0, from: 0 });
    if let Some(id) = arg(c, "tab_id") {
        let Some((w, k)) = find(app, Some(id)) else { return err("no such tab (list_tabs)") };
        app.session.active = w;
        app.session.workspaces[w].active = k;
        app.touch();
        let tb = app.session.workspaces[w].tabs[k].clone();
        if let Some(n) = c.args.get("cell").and_then(Value::as_u64) {
            let Some(cell) = tb.notebook.as_ref().and_then(|nb| nb.cells.get((n as usize).wrapping_sub(1))) else { return err("no such cell") };
            let rt = app.rt.entry(tb.id.clone()).or_default();
            rt.nb_goto = Some(cell.id.clone());
            rt.cell_focus = Some(cell.id.clone());
            app.spot = Some(Spot::new(&format!("cell {n}"), Some(tx)).at(egui::Id::new(("cell-rect", &cell.id))));
        } else {
            app.spot = Some(Spot::new(&crate::ui::tab_title(&tb), Some(tx)).at(egui::Id::new(("tab-rect", &tb.id))));
        }
        return wait(rx);
    }
    if let Some(id) = arg(c, "board_id") {
        if !app.boards.list.iter().any(|(k, _)| k == id) {
            return err("no such board (list_boards)");
        }
        app.open_board(id);
        app.spot = Some(Spot::new(&crate::ui::tab_title(app.tab()), Some(tx)).at(egui::Id::new(("tab-rect", &app.tab().id))));
        return wait(rx);
    }
    if let Some(id) = arg(c, "dashboard_id") {
        if !app.dashes.list.iter().any(|(k, _)| k == id) {
            return err("no such dashboard (list_dashboards)");
        }
        app.open_dash(id);
        app.spot = Some(Spot::new(&crate::ui::tab_title(app.tab()), Some(tx)).at(egui::Id::new(("tab-rect", &app.tab().id))));
        return wait(rx);
    }
    if let Some(id) = arg(c, "conn") {
        let Some(spec) = app.spec(id) else { return err("no such connection (list_connections)") };
        let title = spec.title();
        app.session.side_hidden = false;
        app.session.side_files = false;
        app.session.side_boards = false;
        app.session.side_sessions = false;
        app.spot = Some(Spot::new(&title, Some(tx)));
        return wait(rx);
    }
    if let Some(s) = arg(c, "setting") {
        app.settings_open = true;
        app.spot = Some(Spot::new(s, Some(tx)).in_settings());
        return wait(rx);
    }
    if let Some(s) = arg(c, "text") {
        app.spot = Some(Spot::new(s, Some(tx)));
        return wait(rx);
    }
    err("say what: tab_id, board_id, dashboard_id, conn, setting or text")
}

/// By meaning, in the index (on its thread; waited for).
fn search_knowledge(app: &mut App, c: &Call) -> Exec {
    let Some(e) = crate::ai_ui::embedder(&app.settings).filter(|_| app.settings.ai_rag) else { return err("the index is off (the user turns it on in the AI settings)") };
    let text = arg(c, "text").unwrap_or("").trim().to_string();
    if text.is_empty() {
        return err("give a text to look for");
    }
    let k = c.args.get("k").and_then(Value::as_u64).unwrap_or(8).clamp(1, 30) as usize;
    let rx = crate::ai::rag::search(&text, k, e);
    Exec::Wait(Wait { later: Some(rx), key: String::new(), since: Instant::now(), max_rows: 0, from: 0 })
}

// --- Notes ---

fn notes_path() -> std::path::PathBuf {
    crate::config::data_dir().join("ai").join("notes.json")
}

pub fn notes() -> BTreeMap<String, String> {
    crate::config::load(&notes_path())
}

fn save_notes(n: &BTreeMap<String, String>) {
    crate::config::save(&notes_path(), n).ok();
}

pub fn notes_index() -> String {
    let n = notes();
    if n.is_empty() {
        return "No notes yet.".into();
    }
    n.iter().map(|(k, v)| format!("{k}: {}", v.lines().next().unwrap_or("").chars().take(100).collect::<String>())).collect::<Vec<_>>().join("\n")
}

// --- Documents ---

pub fn docs_dir(app: &App) -> std::path::PathBuf {
    app.settings.ai_docs.clone().unwrap_or_else(|| dirs::document_dir().unwrap_or_else(|| dirs::home_dir().unwrap_or_default()).join("zapros"))
}

fn make_document(app: &mut App, c: &Call) -> Exec {
    let format = arg(c, "format").unwrap_or("pdf").to_lowercase();
    let stem: String = arg(c, "file_name").unwrap_or("document").chars().map(|ch| if "/\\:*?\"<>|".contains(ch) { '_' } else { ch }).collect();
    let stem = stem.trim_end_matches(&format!(".{format}")).to_string();
    let dir = docs_dir(app);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        return err(e.to_string());
    }
    // (Not over another file.)
    let mut path = dir.join(format!("{stem}.{format}"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem} ({n}).{format}"));
        n += 1;
    }
    let title = arg(c, "title").unwrap_or("");
    let md = arg(c, "markdown").unwrap_or("");
    let r = match format.as_str() {
        "pdf" => super::docs::write_pdf(title, &super::docs::blocks(md), &path),
        "docx" => super::docs::write_docx(title, &super::docs::blocks(md), &path),
        "md" => std::fs::write(&path, if title.is_empty() { md.to_string() } else { format!("# {title}\n\n{md}") }).map_err(|e| e.to_string()),
        "xlsx" => {
            let sheets: Vec<super::docs::Sheet> = c
                .args
                .get("sheets")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|s| super::docs::Sheet {
                    name: s.get("name").and_then(Value::as_str).unwrap_or("").into(),
                    rows: s.get("rows").and_then(Value::as_array).into_iter().flatten().map(|r| r.as_array().into_iter().flatten().map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() })).collect()).collect(),
                })
                .collect();
            if sheets.is_empty() {
                Err("no sheets".into())
            } else {
                super::docs::write_xlsx(&sheets, &path)
            }
        }
        f => Err(format!("no format \"{f}\"")),
    };
    match r {
        Ok(()) => {
            app.ai.files.push(path.clone());
            crate::ai_ui::index_file(app, &path);
            Exec::Done(format!("Written: {}", path.display()))
        }
        Err(e) => err(e),
    }
}

// --- Running ---

fn run_sql(app: &mut App, c: &Call) -> Exec {
    let Some(conn) = conn_of(app, arg(c, "conn")) else { return err("no such connection (list_connections)") };
    let sql = arg(c, "sql").unwrap_or("").to_string();
    let d = app.dialect_of(Some(&conn));
    let stmts: Vec<crate::db::Stmt> = crate::sql::split(&sql, d, false).into_iter().map(|r| crate::db::Stmt { sql: crate::sql::runnable(&sql[r.clone()], d), at: r.start }).filter(|s| !s.sql.trim().is_empty()).collect();
    if stmts.is_empty() {
        return err("no statement");
    }
    let key = format!("ai:{conn}");
    let ctx = app.ctx.clone();
    let from = app.rt.get(&key).map_or(0, |rt| rt.log.len());
    app.dispatch_now(&ctx, key.clone(), stmts, &conn);
    Exec::Wait(Wait { later: None, key, since: Instant::now(), max_rows: c.args.get("max_rows").and_then(Value::as_u64).unwrap_or(100) as usize, from })
}

/// A query the model ran: its answer once it's over.
pub fn waited(app: &App, w: &Wait) -> Option<String> {
    if let Some(rx) = &w.later {
        return match rx.try_recv() {
            Ok(s) => Some(s),
            Err(crossbeam_channel::TryRecvError::Empty) if w.since.elapsed().as_secs() < 300 => None,
            Err(_) => Some("Error: no answer from the index".into()),
        };
    }
    let rt = app.rt.get(&w.key)?;
    // (The log cleared meanwhile: all of it is new.)
    let from = if rt.log.len() < w.from { 0 } else { w.from };
    if rt.run.is_some() && w.since.elapsed().as_secs() < 600 {
        return None;
    }
    // (Not started yet: asking for a password, say.)
    if rt.run.is_none() && rt.log.len() <= from && w.since.elapsed().as_secs() < 120 {
        return None;
    }
    if rt.run.is_some() {
        return Some(t("Запрос идёт дольше 10 минут — ответ не дождался", "Still running after 10 minutes: not waited for").into());
    }
    let mut out = Vec::new();
    for l in rt.log.iter().skip(from) {
        if l.kind == crate::app::LogKind::Run {
            continue;
        }
        out.push(match &l.err {
            Some(e) => format!("Error: {} ({})", l.text, e.raw),
            None => l.text.clone(),
        });
    }
    for r in &rt.results {
        out.push(rows_text(&r.table, w.max_rows));
    }
    Some(if out.is_empty() { "Done.".into() } else { out.join("\n") })
}
