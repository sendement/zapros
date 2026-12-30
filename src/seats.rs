//! A connection's sessions: the common one every tab starts in and the
//! named ones (`config::DbSession`) tabs and notebook cells pick to run
//! apart — each a worker of its own, so they don't wait for one another.
//! `""` is the common session's id.

use std::collections::BTreeMap;

use crate::app::{App, Live};
use crate::config::{Cell, DbSession, Tab, Workspace};
use crate::db::{TxOp, Worker};
use crate::i18n::t;

/// A session in use.
pub struct Seat {
    pub worker: Worker,
    /// Each statement committed on its own (else by the Commit button).
    pub auto: bool,
    /// An open transaction holds changes not committed.
    pub pending: bool,
    /// Its link to the server is up (it's made with the first run).
    pub up: bool,
}

impl Live {
    #[cfg(test)]
    pub fn common(&self) -> &Seat {
        &self.seats[""]
    }

    /// Changes not committed in some session.
    pub fn pending(&self) -> bool {
        self.seats.values().any(|s| s.pending)
    }
}

/// Who runs in a session: a tab, or a notebook's cell with its own choice.
#[derive(Clone, Debug)]
pub struct User {
    pub ws: usize,
    pub tab: String,
    pub cell: Option<String>,
    /// As shown: "Tab" / "Tab · cell 3".
    pub label: String,
    /// Something of it runs there now.
    pub running: bool,
}

/// Whether an auto-commit starts on for `spec`'s sessions.
pub fn starts_auto(spec: &crate::db::Spec) -> bool {
    spec.auto_commit || !spec.kind.transactions()
}

/// A run's key apart: (tab, cell).
fn parts(key: &str) -> (&str, Option<&str>) {
    match key.split_once('#') {
        Some((tab, cell)) => (tab, Some(cell)),
        None => (key, None),
    }
}

impl App {
    pub fn db_session(&self, id: &str) -> Option<&DbSession> {
        self.session.db_sessions.iter().find(|s| s.id == id)
    }

    /// A session's name as shown.
    pub fn seat_name(&self, sid: &str) -> String {
        if sid.is_empty() {
            return t("Общая", "Common").into();
        }
        if sid.starts_with("ai:") {
            return format!("💬 {}", t("ИИ", "AI"));
        }
        if let Some(rest) = sid.strip_prefix("dash:") {
            let (d, tile) = rest.split_once(':').unwrap_or((rest, ""));
            let tile = tile.parse::<u64>().ok().and_then(|n| self.dashes.open.get(d).and_then(|x| x.tile(n))).map(|x| if x.title.is_empty() { format!("#{}", x.id) } else { x.title.clone() }).unwrap_or_default();
            return format!("📊 {} · {tile}", self.dashes.name(d));
        }
        self.db_session(sid).map_or_else(|| "?".into(), |s| s.name.clone())
    }

    /// A choice, when it's one of `conn`'s sessions.
    fn chosen(&self, choice: Option<&str>, conn: &str) -> Option<String> {
        let c = choice?;
        (c.is_empty() || self.db_session(c).is_some_and(|s| s.conn == conn)).then(|| c.to_string())
    }

    /// The session a tab runs in on `conn`.
    pub fn tab_seat(&self, tab: &Tab, conn: &str) -> String {
        self.chosen(tab.session.as_deref(), conn).unwrap_or_default()
    }

    /// The session a cell of `tab` runs in on `conn`.
    pub fn cell_seat(&self, tab: &Tab, cell: &Cell, conn: &str) -> String {
        self.chosen(cell.session.as_deref(), conn).unwrap_or_else(|| self.tab_seat(tab, conn))
    }

    pub fn find_tab(&self, id: &str) -> Option<&Tab> {
        self.session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == id)
    }

    /// The session the runs under `key` (a tab, or "tab#cell") go to.
    pub fn seat_of(&self, key: &str, conn: &str) -> String {
        // (Dashboards' tiles: each a session of its own, apart from the
        // tabs' and one another's, so a long one holds up nothing else.)
        if key.starts_with("dash:") || key.starts_with("ai:") {
            return key.to_string();
        }
        let (tab, cell) = parts(key);
        let Some(tab) = self.find_tab(tab) else { return String::new() };
        match cell.and_then(|c| tab.notebook.as_ref().and_then(|n| n.cells.iter().find(|x| x.id == c))) {
            Some(c) => self.cell_seat(tab, c, conn),
            None => self.tab_seat(tab, conn),
        }
    }

    /// The session the current tab — in a notebook, the cell being edited
    /// — runs in: (connection, session).
    pub fn current_seat(&self) -> Option<(String, String)> {
        let tab = self.tab();
        let conn = self.tab_conn(self.ws(), tab)?;
        let cell = self.rt.get(&tab.id).and_then(|r| r.cell_focus.as_deref()).filter(|_| tab.is_notebook());
        let sid = match cell {
            Some(c) => self.seat_of(&App::cell_key(&tab.id, c), &conn),
            None => self.tab_seat(tab, &conn),
        };
        Some((conn, sid))
    }

    /// The session `sid` of `conn`, opened when it isn't (the connection
    /// itself already in use). Its link is made with its first request.
    pub fn ensure_seat(&mut self, conn: &str, sid: &str) -> Option<&mut Seat> {
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        let l = self.live.get_mut(conn)?;
        let (spec, password, scopes) = (l.spec.clone(), l.pass.clone(), l.scopes.clone());
        Some(l.seats.entry(sid.to_string()).or_insert_with(|| {
            let auto = starts_auto(&spec);
            Seat { worker: Worker::spawn_sharing(spec, password, tx, ctx, scopes), auto, pending: false, up: false }
        }))
    }

    /// A new named session of `conn`: its id.
    pub fn new_db_session(&mut self, conn: &str) -> String {
        let taken: Vec<&str> = self.session.db_sessions.iter().filter(|s| s.conn == conn).map(|s| s.name.as_str()).collect();
        let name = (2..).map(|n| format!("{} {n}", t("Сессия", "Session"))).find(|n| !taken.contains(&n.as_str())).unwrap_or_default();
        let id = crate::db::new_id();
        self.session.db_sessions.push(DbSession { id: id.clone(), conn: conn.to_string(), name });
        self.touch();
        id
    }

    pub fn rename_db_session(&mut self, id: &str, name: &str) {
        if let Some(s) = self.session.db_sessions.iter_mut().find(|s| s.id == id) {
            s.name = name.to_string();
            self.touch();
        }
    }

    /// The tab's session picked (`None`: the common one).
    pub fn set_tab_seat(&mut self, tab: &str, choice: Option<String>) {
        if let Some(tb) = self.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == tab) {
            tb.session = choice.filter(|c| !c.is_empty());
            self.touch();
        }
    }

    /// A cell's session picked (`None`: its tab's; `""`: the common one).
    pub fn set_cell_seat(&mut self, tab: &str, cell: &str, choice: Option<String>) {
        if let Some(c) = self.session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|tb| tb.id == tab).and_then(|tb| tb.notebook.as_mut()).and_then(|n| n.cells.iter_mut().find(|c| c.id == cell)) {
            c.session = choice;
            self.touch();
        }
    }

    /// Runs going on (or waiting their turn) in a session.
    pub fn seat_runs(&self, conn: &str, sid: &str) -> Vec<String> {
        self.rt.iter().filter(|(_, r)| r.run.as_ref().is_some_and(|r| r.conn == conn && r.seat == sid)).map(|(k, _)| k.clone()).collect()
    }

    /// Something runs there now (a query, rows coming, the tree's not).
    pub fn seat_busy(&self, conn: &str, sid: &str) -> bool {
        !self.seat_runs(conn, sid).is_empty() || self.live.get(conn).and_then(|l| l.seats.get(sid)).is_some_and(|s| s.worker.busy_since().is_some())
    }

    /// A result there holds a cursor open (more rows to come).
    pub fn seat_cursor(&self, conn: &str, sid: &str) -> bool {
        self.rt.values().flat_map(|r| r.results.iter()).any(|v| v.cursor.as_ref().is_some_and(|(run, c)| c == conn && self.run_seats.get(run).map(String::as_str) == Some(sid)))
    }

    /// Who runs in each session of `conn`: by session id, the common one's
    /// first.
    pub fn seat_users(&self, conn: &str) -> BTreeMap<String, Vec<User>> {
        let mut out: BTreeMap<String, Vec<User>> = BTreeMap::new();
        out.entry(String::new()).or_default();
        for s in self.session.db_sessions.iter().filter(|s| s.conn == conn) {
            out.entry(s.id.clone()).or_default();
        }
        if let Some(l) = self.live.get(conn) {
            for sid in l.seats.keys() {
                out.entry(sid.clone()).or_default();
            }
        }
        let running = |key: &str, sid: &str| self.rt.get(key).and_then(|r| r.run.as_ref()).is_some_and(|r| r.conn == conn && r.seat == sid);
        for (wi, ws) in self.session.workspaces.iter().enumerate() {
            for tab in &ws.tabs {
                if tab.board.is_some() || tab.dash.is_some() || tab.kanban || self.tab_conn(ws, tab).as_deref() != Some(conn) {
                    continue;
                }
                let title = self.user_title(ws, tab);
                let sid = self.tab_seat(tab, conn);
                let cells = tab.notebook.as_ref().filter(|n| n.on).map(|n| n.cells.as_slice()).unwrap_or_default();
                // (Its cells following it count with it.)
                let busy = running(&tab.id, &sid) || cells.iter().any(|c| self.cell_seat(tab, c, conn) == sid && running(&App::cell_key(&tab.id, &c.id), &sid));
                out.entry(sid.clone()).or_default().push(User { ws: wi, tab: tab.id.clone(), cell: None, label: title.clone(), running: busy });
                for (i, c) in cells.iter().enumerate().filter(|(_, c)| c.kind == crate::config::CellKind::Sql) {
                    let own = self.cell_seat(tab, c, conn);
                    if own == sid {
                        continue;
                    }
                    let first = c.text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with("--")).unwrap_or("");
                    let label = format!("{title} · {} {} {}", t("блок", "cell"), i + 1, crate::app::head(first, 24));
                    let busy = running(&App::cell_key(&tab.id, &c.id), &own);
                    out.entry(own).or_default().push(User { ws: wi, tab: tab.id.clone(), cell: Some(c.id.clone()), label: label.trim_end().to_string(), running: busy });
                }
            }
        }
        out
    }

    /// A tab's name in the sessions' list (with its workspace's, when
    /// there are several).
    fn user_title(&self, ws: &Workspace, tab: &Tab) -> String {
        let name = if tab.title.is_empty() { t("без имени", "untitled") } else { tab.title.as_str() };
        if self.session.workspaces.len() > 1 { format!("{} › {name}", ws.name) } else { name.to_string() }
    }

    /// Sessions nobody runs in any more are closed — but for those with
    /// work in them (running, a cursor open, changes uncommitted) — and
    /// forgotten once nobody names them.
    pub fn tidy_seats(&mut self) {
        let mut shut: Vec<(String, String)> = Vec::new();
        for (conn, l) in &self.live {
            if l.seats.len() < 2 {
                continue;
            }
            let users = self.seat_users(conn);
            // (A dashboard's tile keeps its session while the tile is
            // there: no new link each refresh.)
            let kept = |sid: &str| sid.starts_with("ai:") || sid.strip_prefix("dash:").and_then(|r| r.split_once(':')).is_some_and(|(d, n)| self.dashes.open.get(d).is_some_and(|x| n.parse::<u64>().is_ok_and(|n| x.tile(n).is_some())));
            for (sid, seat) in l.seats.iter().filter(|(sid, _)| !sid.is_empty() && !kept(sid)) {
                if users.get(sid).is_none_or(|u| u.is_empty()) && !seat.pending && !self.seat_busy(conn, sid) && !self.seat_cursor(conn, sid) {
                    shut.push((conn.clone(), sid.clone()));
                }
            }
        }
        for (conn, sid) in shut {
            if let Some(l) = self.live.get_mut(&conn) {
                l.seats.remove(&sid);
            }
        }
        if self.session.db_sessions.is_empty() {
            return;
        }
        // Named by a tab or a cell, or still open.
        let mut named: std::collections::HashSet<&str> = self.live.values().flat_map(|l| l.seats.keys().map(String::as_str)).collect();
        for tab in self.session.workspaces.iter().flat_map(|w| w.tabs.iter()) {
            named.extend(tab.session.as_deref());
            if let Some(n) = &tab.notebook {
                named.extend(n.cells.iter().filter_map(|c| c.session.as_deref()));
            }
        }
        let gone: Vec<String> = self.session.db_sessions.iter().filter(|s| !named.contains(s.id.as_str())).map(|s| s.id.clone()).collect();
        if !gone.is_empty() {
            self.session.db_sessions.retain(|s| !gone.contains(&s.id));
            self.touch();
        }
    }

    /// The session closed and opened anew (its temporary tables, settings
    /// and variables gone); what runs in it ends. Not with changes
    /// uncommitted.
    pub fn restart_seat(&mut self, conn: &str, sid: &str) {
        if self.live.get(conn).and_then(|l| l.seats.get(sid)).is_none_or(|s| s.pending) {
            return;
        }
        if let Some(l) = self.live.get_mut(conn)
            && let Some(old) = l.seats.remove(sid)
        {
            old.worker.abandon();
        }
        self.end_runs(conn, sid, t("Сессия открыта заново", "The session was opened anew"));
        if sid.is_empty() {
            self.ensure_seat(conn, "");
        }
    }

    /// Whether the database keeps transactions (a session's controls then).
    pub fn has_tx(&self, conn: &str) -> bool {
        self.spec(conn).is_some_and(|s| s.kind.transactions())
    }

    /// Commit / roll back what's uncommitted in a session.
    pub fn finish_seat(&mut self, conn: &str, sid: &str, commit: bool) {
        self.tx_seat(conn, sid, if commit { TxOp::Commit } else { TxOp::Rollback });
    }
}
