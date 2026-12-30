//! The window drawn offscreen (wgpu) against a SQLite file (and the local
//! PostgreSQL when ZAPROS_TEST_PG is set); pictures land in
//! ZAPROS_SHOT_DIR when it's set.

use std::path::PathBuf;
use std::time::Duration;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;

use crate::app::{App, ConnState, Node};
use crate::config::{self, Connections, Session, Tab, Workspace};
use crate::db::{Kind, Spec, Tls};

use crate::edit_ui::Act;

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("zapros-ui-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(d.join("project/reports")).unwrap();
    d
}

/// A SQLite file with a couple of tables.
fn sqlite_db(path: &std::path::Path) {
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        "create table customers (id integer primary key, name text not null, email text, active int default 1);
         create table orders (id integer primary key, customer_id int references customers(id), total real, note text);
         create view big_orders as select * from orders where total > 100;
         create index orders_customer on orders(customer_id);
         with recursive n(x) as (select 1 union all select x + 1 from n where x < 300)
         insert into customers (name, email) select 'Customer ' || x, 'c' || x || '@example.com' from n;
         with recursive n(x) as (select 1 union all select x + 1 from n where x < 3000)
         insert into orders (customer_id, total, note) select 1 + x % 300, (x * 37) % 1000 + 0.5, case when x % 5 = 0 then 'gift' end from n;",
    )
    .unwrap();
}

pub const SCRIPT: &str = "-- Top customers\nselect c.name, count(o.id) as orders, sum(o.total) total,\n       case when sum(o.total) > 5000 then 'vip' else 'regular' end as kind\n  from customers c\n  join orders o on o.customer_id = c.id\n where c.active = 1\n group by c.name\n order by total desc;\n\nselect case when total > 100 then 'big'\n  from orders o where (o.total > 10;\n\nupdate orders set note = 'x';\n";

/// One window at a time: they share the process's environment.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn harness(name: &str, script: &str, pg: bool) -> (Harness<'static, App>, std::sync::MutexGuard<'static, ()>) {
    harness_at(name, script, pg, 1.0)
}

fn harness_at(name: &str, script: &str, pg: bool, scale: f32) -> (Harness<'static, App>, std::sync::MutexGuard<'static, ()>) {
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = dir(name);
    unsafe {
        std::env::set_var("ZAPROS_CONFIG", d.join("config"));
        std::env::set_var("ZAPROS_DATA", d.join("data"));
        std::env::set_var("ZAPROS_NO_KEYRING", "1");
    }
    let db = d.join("shop.db");
    sqlite_db(&db);
    std::fs::write(d.join("project/top.sql"), "select 1;\n").unwrap();
    std::fs::write(d.join("project/reports/daily.sql"), "select 2;\n").unwrap();
    let lite = Spec { id: "lite".into(), name: "shop.db".into(), kind: Kind::Sqlite, database: db.to_string_lossy().into_owned(), color: Some([76, 175, 80]), ..Default::default() };
    let mut list = vec![lite];
    if pg {
        if let Ok(v) = std::env::var("ZAPROS_TEST_PG") {
            let p: Vec<&str> = v.split(':').collect();
            list.push(Spec { id: "pg".into(), name: "demo (local)".into(), kind: Kind::Postgres, host: p[0].into(), port: p[1].parse().unwrap(), database: p[2].into(), user: p[3].into(), save_password: true, tls: Tls::Disable, color: Some([92, 140, 230]), ..Default::default() });
            unsafe { std::env::set_var("ZAPROS_DATA", d.join("data")) };
            crate::secrets::set("pg", p[4]).unwrap();
        }
    }
    config::save(&d.join("config/connections.json"), &Connections { list }).unwrap();
    let ws = |name: &str, color, conn: &str, tabs: Vec<Tab>| Workspace { name: name.into(), color, conn: Some(conn.into()), tabs, active: 0, ..Default::default() };
    let session = Session {
        workspaces: vec![
            ws("Отчёты", [92, 140, 230], "lite", vec![Tab { title: "Клиенты".into(), text: script.into(), ..Default::default() }, Tab { title: "Черновик".into(), ..Default::default() }]),
            ws("Миграции", [239, 108, 0], "lite", vec![Tab { title: "v42".into(), ..Default::default() }]),
            ws("Прод", [229, 57, 53], "lite", vec![Tab { title: "hotfix".into(), ..Default::default() }]),
        ],
        project: Some(d.join("project")),
        ..Default::default()
    };
    config::save(&d.join("data/session.json"), &session).unwrap();
    let mut h = Harness::builder().with_size([1280.0, 800.0]).with_pixels_per_point(scale).with_step_dt(1.0 / 60.0).wgpu().build_eframe(|cc| {
        let mut app = App::new(cc);
        app.settings.russian = Some(true);
        crate::i18n::set_ru(true);
        app.settings.theme = crate::config::ThemePref::Dark;
        app
    });
    settle(&mut h);
    (h, guard)
}

/// Frames until no connection, query or tree node is pending.
fn settle(h: &mut Harness<'static, App>) {
    let mut quiet = 0;
    for _ in 0..1500 {
        h.step();
        let st = h.state();
        let busy = st.rt.values().any(|r| r.run.is_some() || r.check_due.is_some()) || st.live.values().any(|l| l.state == ConnState::Connecting || l.rels_loading) || st.rt.values().any(|r| r.results.iter().any(|v| v.edit.as_ref().is_some_and(|e| e.fit.is_none() || e.sent.is_some()))) || st.tree.values().any(|n| matches!(n, Node::Loading)) || !st.tree_refreshing.is_empty();
        quiet = if busy { 0 } else { quiet + 1 };
        if quiet >= 10 {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let st = h.state();
    let runs: Vec<_> = st.rt.iter().filter(|(_, r)| r.run.is_some() || r.check_due.is_some()).map(|(k, r)| (k.clone(), r.run.is_some())).collect();
    let tree: Vec<_> = st.tree.iter().filter(|(_, n)| matches!(n, Node::Loading)).map(|(k, _)| k.clone()).collect();
    let live: Vec<_> = st.live.iter().map(|(k, l)| (k.clone(), l.state == ConnState::Connecting, l.rels_loading)).collect();
    panic!("still busy: {runs:?} {tree:?} {live:?}");
}

fn shot(h: &mut Harness<'static, App>, name: &str) {
    let img = h.render().expect("render");
    if let Some(dir) = std::env::var_os("ZAPROS_SHOT_DIR") {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        img.save(dir.join(format!("{name}.png"))).unwrap();
    }
}

fn key(h: &mut Harness<'static, App>, key: egui::Key, modifiers: egui::Modifiers) {
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        h.step();
    }
}

fn type_text(h: &mut Harness<'static, App>, s: &str) {
    for ch in s.chars() {
        h.input_mut().events.push(egui::Event::Text(ch.to_string()));
        h.step();
    }
}

fn focus_editor(h: &mut Harness<'static, App>, at: usize) {
    let id = h.state().tab().id.clone();
    h.state_mut().rt.entry(id).or_default().ed.goto = Some(at);
    h.step();
    h.step();
}

/// Alt+Shift+A: the line in /* */ with its own comments escaped (the
/// letter the system types with Alt left out); again: as it was.
#[test]
fn block_comment_by_keys() {
    let src = "select 1 /* one */ from t;\n";
    let (mut h, _g) = harness("blockc", src, false);
    focus_editor(&mut h, 3);
    let alt_shift = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
    let press = |h: &mut Harness<'static, App>| {
        h.input_mut().events.push(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: alt_shift });
        h.input_mut().events.push(egui::Event::Text("A".into()));
        h.step();
        h.input_mut().events.push(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: false, repeat: false, modifiers: alt_shift });
        h.step();
    };
    press(&mut h);
    assert_eq!(h.state().tab().text, "/*select 1 /\\* one *\\/ from t;*/\n");
    assert!(crate::sql::check::check(&h.state().tab().text, crate::sql::Dialect::Sqlite, None).is_empty());
    focus_editor(&mut h, 5);
    press(&mut h);
    assert_eq!(h.state().tab().text, src);
}

#[test]
fn runs_a_statement_and_marks_problems() {
    let (mut h, _g) = harness("run", SCRIPT, false);
    // The checker found the open CASE, the open bracket and the UPDATE without WHERE.
    let issues = h.state().rt.get(&h.state().tab().id).map(|r| r.issues.clone()).unwrap_or_default();
    let text = h.state().tab().text.clone();
    let found: Vec<&str> = issues.iter().map(|i| &text[i.range.start..(i.range.start + 6).min(i.range.end)]).collect();
    assert!(found.iter().any(|s| s.starts_with("case")), "{found:?}");
    assert!(found.iter().any(|s| s.starts_with("(o.tot")), "{found:?}");
    assert!(found.iter().any(|s| s.starts_with("update")), "{found:?}");
    // Run the first statement (cursor in it).
    focus_editor(&mut h, 30);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let rt = h.state().rt.get(&h.state().tab().id).unwrap();
    assert_eq!(rt.results.len(), 1, "{:?}", rt.log.iter().map(|l| l.text.clone()).collect::<Vec<_>>());
    assert_eq!(rt.results[0].table.rows.len(), 300);
    assert_eq!(rt.results[0].table.cols[3].name, "kind");
    // The tree shows the file's objects.
    h.state_mut().open_nodes.insert(("lite".into(), vec!["tables".into()]));
    settle(&mut h);
    h.state_mut().open_nodes.insert(("lite".into(), vec!["tables".into(), "orders".into()]));
    settle(&mut h);
    shot(&mut h, "main");
}

#[test]
fn hints_while_typing() {
    let (mut h, _g) = harness("hints", "", false);
    settle(&mut h);
    focus_editor(&mut h, 0);
    type_text(&mut h, "select o.");
    settle(&mut h);
    type_text(&mut h, "to");
    h.step();
    let st = h.state();
    let id = st.tab().id.clone();
    // No FROM yet: o is unknown; type the rest and come back.
    assert!(st.rt[&id].ed.popup.is_none() || st.rt[&id].ed.popup.as_ref().unwrap().hints.items.iter().all(|i| i.label != "total"));
    let text = "select o.\n  from orders o\n  join customers c on ";
    h.state_mut().tab_mut().text = text.into();
    h.step();
    focus_editor(&mut h, 9);
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    let labels: Vec<String> = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default();
    assert!(labels.contains(&"total".to_string()), "{labels:?}");
    shot(&mut h, "hints-columns");
    // At the end, after ON: the join condition first.
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    focus_editor(&mut h, text.len());
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    let first = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items[0].insert.clone());
    assert_eq!(first.as_deref(), Some("c.id = o.customer_id"));
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    assert!(h.state().tab().text.ends_with("on c.id = o.customer_id"), "{}", h.state().tab().text);
    shot(&mut h, "hints-join");
    // Not connected (after a restart too): the hints go on with what was
    // last loaded, kept on the disk.
    h.state_mut().disconnect("lite");
    settle(&mut h);
    assert!(!h.state().live.contains_key("lite"));
    // (Written off the UI's thread: maybe not there yet.)
    for _ in 0..400 {
        h.state_mut().hint_cache.clear();
        h.state_mut().load_hints();
        if h.state().hint_cache.get("lite").is_some_and(|c| !c.rels.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.state_mut().tab_mut().text = text.into();
    h.step();
    focus_editor(&mut h, 9);
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    let labels: Vec<String> = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default();
    assert!(labels.contains(&"total".to_string()), "offline: {labels:?}");
}

#[test]
fn formats_and_pairs() {
    let (mut h, _g) = harness("fmt", "select a,b from t where x=1 and y in (1,2)", false);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    h.step();
    assert_eq!(h.state().tab().text, "SELECT a\n     , b\n  FROM t\n WHERE x = 1\n   AND y IN (1, 2)");
    // Brackets and quotes typed in pairs.
    h.state_mut().tab_mut().text = String::new();
    focus_editor(&mut h, 0);
    type_text(&mut h, "f('x");
    h.step();
    assert_eq!(h.state().tab().text, "f('x')");
}

#[test]
fn settings_and_workspace_windows() {
    let (mut h, _g) = harness("settings", SCRIPT, false);
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 4usize));
    settle(&mut h);
    shot(&mut h, "settings-colours");
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 3usize));
    settle(&mut h);
    shot(&mut h, "settings-formatter");
    h.state_mut().settings.format.square_in = true;
    h.state_mut().settings.format.pad_open = true;
    h.state_mut().settings.format.pad_close = true;
    settle(&mut h);
    shot(&mut h, "settings-formatter-square");
    let at = h.get_by_label("Ключевые слова").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(at));
    h.step();
    for _ in 0..4 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    settle(&mut h);
    shot(&mut h, "settings-formatter-more");
    // A narrow window: the sample under the settings.
    h.set_size(egui::vec2(800.0, 640.0));
    settle(&mut h);
    shot(&mut h, "settings-formatter-narrow");
    h.set_size(egui::vec2(1280.0, 800.0));
    settle(&mut h);
    h.state_mut().settings.format = Default::default();
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 2usize));
    settle(&mut h);
    shot(&mut h, "settings-hints");
    h.get_by_label("показывать всегда").click();
    settle(&mut h);
    assert!(h.state().settings.inlay_keep);
    // One size on every page.
    let mut sizes = Vec::new();
    for page in 0..7usize {
        h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), page));
        settle(&mut h);
        sizes.push(h.ctx.memory(|m| m.area_rect(egui::Id::new("settings-window"))).map(|r| r.size()));
    }
    assert!(sizes[0].is_some() && sizes.iter().all(|s| *s == sizes[0]), "{sizes:?}");
    // Drivers: a client downloaded earlier is listed and can be picked;
    // the pick waits for a restart.
    let lib = crate::drivers::root().join("23.26.4.0.0-lite/instantclient_23_26");
    std::fs::create_dir_all(&lib).unwrap();
    std::fs::write(lib.join("libclntsh.so"), b"").unwrap();
    h.ctx.data_mut(|d| d.remove_temp::<std::sync::Arc<Vec<crate::drivers::Installed>>>(egui::Id::new("drivers-installed")));
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 6usize));
    settle(&mut h);
    h.get_by_label("23.26.4.0.0-lite").click();
    settle(&mut h);
    assert_eq!(h.state().settings.oracle_client, lib.to_string_lossy());
    let _ = h.get_by_label_contains("после перезапуска");
    shot(&mut h, "settings-drivers");
    h.state_mut().settings.oracle_client.clear();
    // A new scale waits while the settings are open, comes once closed.
    h.state_mut().settings.ui_scale = 1.25;
    settle(&mut h);
    assert_eq!(h.ctx.zoom_factor(), 1.0);
    h.state_mut().settings_open = false;
    settle(&mut h);
    assert_eq!(h.ctx.zoom_factor(), 1.25);
    h.state_mut().settings.ui_scale = 1.0;
    settle(&mut h);
    h.state_mut().ws_edit = Some(1);
    settle(&mut h);
    shot(&mut h, "workspace");
    h.state_mut().ws_edit = None;
    h.state_mut().conn_edit = Some(crate::dialogs::ConnEdit::new(None));
    settle(&mut h);
    shot(&mut h, "connection");
}

#[test]
fn postgres_tree_and_notices() {
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let script = "select vip(1);\n\ndo $$\nbegin\n  if true then\n    raise notice 'hello from plpgsql';\n  end if;\nend $$;\n\nselect * from orders o join customers c on c.id = o.customer_id limit 50;\n";
    let (mut h, _g) = harness("pg", script, true);
    {
        let st = h.state_mut();
        st.ws_mut().conn = Some("pg".into());
    }
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    for p in [vec![], vec!["public".to_string()], vec!["public".into(), "tables".into()], vec!["public".into(), "functions".into()]] {
        h.state_mut().open_nodes.insert(("pg".into(), p));
        settle(&mut h);
    }
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    settle(&mut h);
    let rt = h.state().rt.get(&h.state().tab().id).unwrap();
    let log: Vec<String> = rt.log.iter().map(|l| l.text.clone()).collect();
    // The NOTICE in the output tab (not among the messages).
    assert!(rt.output.iter().any(|l| l.text.contains("hello from plpgsql")), "{:?}", rt.output.iter().map(|l| &l.text).collect::<Vec<_>>());
    assert!(!log.iter().any(|l| l.starts_with("NOTICE") || l == "hello from plpgsql"), "{log:?}");
    assert_eq!(rt.results.len(), 2, "{log:?}");
    shot(&mut h, "pg");
    let id0 = h.state().tab().id.clone();
    h.state_mut().rt.get_mut(&id0).unwrap().shown = crate::app::Pane::Output;
    settle(&mut h);
    shot(&mut h, "pg-output");
    let id = h.state().tab().id.clone();
    h.state_mut().rt.get_mut(&id).unwrap().shown = crate::app::Pane::Messages;
    settle(&mut h);
    shot(&mut h, "pg-messages");
}

#[test]
fn mysql_tree_routine_and_error() {
    let Ok(v) = std::env::var("ZAPROS_TEST_MY") else { return };
    let p: Vec<String> = v.split(':').map(String::from).collect();
    let script = "drop procedure if exists zz_ui;\n\ncreate procedure zz_ui(in n int)\nbegin\n  declare i int default 0;\n  while i < n do\n    set i = i + 1;\n  end while;\n  select i as done;\nend;\n\ncall zz_ui(3);\n\nselect o.id, c.name, o.total, o.state, o.uid from orders o join customers c on c.id = o.customer_id;\n";
    let (mut h, _g) = harness("my", script, false);
    let my = Spec { id: "my".into(), name: "shop (MySQL)".into(), kind: Kind::MySql, host: p[0].clone(), port: p[1].parse().unwrap(), database: p[2].clone(), user: p[3].clone(), save_password: true, tls: Tls::Disable, color: Some([0, 117, 143]), ..Default::default() };
    crate::secrets::set("my", &p[4]).unwrap();
    h.state_mut().conns.list.push(my);
    h.state_mut().ws_mut().conn = Some("my".into());
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "my", None);
    settle(&mut h);
    for p in [vec![], vec!["shop".to_string()], vec!["shop".into(), "tables".into()], vec!["shop".into(), "procedures".into()], vec!["shop".into(), "events".into()]] {
        h.state_mut().open_nodes.insert(("my".into(), p));
        settle(&mut h);
    }
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    settle(&mut h);
    let rt = h.state().rt.get(&h.state().tab().id).unwrap();
    let log: Vec<String> = rt.log.iter().map(|l| l.text.clone()).collect();
    let n = rt.results.len();
    shot(&mut h, "mysql");
    assert_eq!(n, 2, "{log:?}");
    // A wrong column: in plain words, lit red where it is.
    let t = h.state_mut().tab_mut();
    t.text = "select o.id, o.totl\n  from orders o;\n".into();
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let rt = h.state().rt.get(&h.state().tab().id).unwrap();
    let log: Vec<String> = rt.log.iter().map(|l| l.text.clone()).collect();
    assert!(log.iter().any(|l| l.contains("totl")), "{log:?}");
    shot(&mut h, "mysql-error");
    h.state_mut().conn_edit = Some(crate::dialogs::ConnEdit::new(None));
    h.state_mut().conn_edit.as_mut().unwrap().spec.kind = Kind::MySql;
    h.state_mut().conn_edit.as_mut().unwrap().spec.port = 3306;
    settle(&mut h);
    shot(&mut h, "mysql-connection");
}

/// EXPLAIN's result shown as a plan: a tree, a diagram, the heaviest steps.
#[test]
fn plan_views() {
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let script = "explain analyze\nselect c.name, count(*) from customers c join orders o on o.customer_id = c.id\nwhere o.total > 10 group by c.name order by 2 desc;\n";
    let (mut h, _g) = harness("plan", script, true);
    h.state_mut().ws_mut().conn = Some("pg".into());
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    {
        let rt = h.state().rt.get(&id).unwrap();
        let v = &rt.results[0];
        let p = v.plan.as_ref().and_then(|(_, p)| p.clone()).expect("read as a plan");
        assert_eq!(p.source, "PostgreSQL");
        assert!(p.nodes.iter().any(|n| n.op == "Seq Scan" && n.object == "orders o"), "{:?}", p.nodes);
        assert_eq!(v.plan_mode, Some(crate::plan::Mode::Tree));
    }
    shot(&mut h, "plan-tree");
    for (m, name) in [(crate::plan::Mode::Diagram, "plan-diagram"), (crate::plan::Mode::Heavy, "plan-heavy")] {
        h.state_mut().rt.get_mut(&id).unwrap().results[0].plan_mode = Some(m);
        settle(&mut h);
        shot(&mut h, name);
    }
    // Ctrl+E on a plain query: the same.
    h.state_mut().tab_mut().text = "select * from orders where total > 10 order by total desc;\n".into();
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::E, egui::Modifiers::COMMAND);
    settle(&mut h);
    let rt = h.state().rt.get(&id).unwrap();
    assert!(rt.results.iter().any(|v| v.plan.as_ref().is_some_and(|(_, p)| p.is_some())));
}

/// A comparison's tab: the texts' difference, both plans, both results
/// row by row.
#[test]
fn compare_tab() {
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let (mut h, _g) = harness("compare", "select 1;", true);
    h.state_mut().ws_mut().conn = Some("pg".into());
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    // From "+": empty.
    crate::diff_ui::open(h.state_mut());
    settle(&mut h);
    assert_eq!(h.state().tab().compare.clone().map(|c| (c.left.text, c.right.text)), Some((String::new(), String::new())));
    // Ctrl+Shift+D in the code, a part picked: that part on the left.
    let first = h.state().ws().tabs.iter().position(|t| t.compare.is_none()).unwrap();
    h.state_mut().ws_mut().active = first;
    settle(&mut h);
    let code = h.state().tab().id.clone();
    h.state_mut().rt.entry(code.clone()).or_default().ed.goto = Some(0);
    h.step();
    h.step();
    let ed = egui::Id::new(("editor", &code, false));
    let mut st = egui::text_edit::TextEditState::load(&h.ctx, ed).unwrap_or_default();
    st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(8))));
    st.store(&h.ctx, ed);
    h.ctx.memory_mut(|m| m.request_focus(ed));
    h.step();
    h.step();
    key(&mut h, egui::Key::D, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    {
        let c = h.state().tab().compare.clone().expect("a comparison");
        assert_eq!((c.left.text.as_str(), c.right.text.as_str()), ("select 1", ""));
    }
    let set = |h: &mut Harness<'static, App>, l: &str, r: &str, mode: u8| {
        let c = h.state_mut().tab_mut().compare.as_mut().unwrap();
        c.left.text = l.into();
        c.right.text = r.into();
        c.mode = mode;
    };
    set(
        &mut h,
        "select id, name, active\nfrom customers\nwhere id <= 5\norder by id",
        "select id, case when id = 3 then 'Zed' else name end as name, active\nfrom customers\nwhere id between 2 and 6\norder by id",
        0,
    );
    settle(&mut h);
    shot(&mut h, "compare-text");
    // The plans.
    set(&mut h, "select * from orders where customer_id = 5", "select * from orders where total > 10", 1);
    h.state_mut().tab_mut().compare.as_mut().unwrap().mode = 1;
    focus_editor_key(&mut h, &App::cell_key(&id, "L"));
    key(&mut h, egui::Key::E, egui::Modifiers::COMMAND);
    settle(&mut h);
    for k in ["L", "R"] {
        let rt = h.state().rt.get(&App::cell_key(&id, k)).unwrap();
        assert!(rt.results.iter().any(|v| crate::plan::parse(&v.table).is_some()), "{k}: {:?}", rt.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    }
    shot(&mut h, "compare-plans");
    // The data.
    set(
        &mut h,
        "select id, name, active\nfrom customers\nwhere id <= 5\norder by id",
        "select id, case when id = 3 then 'Zed' else name end as name, active\nfrom customers\nwhere id between 2 and 6\norder by id",
        2,
    );
    focus_editor_key(&mut h, &App::cell_key(&id, "R"));
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let last = |h: &Harness<'static, App>, k: &str| h.state().rt.get(&App::cell_key(&id, k)).unwrap().results.last().unwrap().table.clone();
    let d = crate::diff::data(&last(&h, "L"), &last(&h, "R"), &[]);
    assert_eq!(d.key, ["id"]);
    assert_eq!((d.only_left.len(), d.only_right.len(), d.changed.len(), d.same), (1, 1, 1, 3), "{d:?}");
    assert_eq!(d.changed[0].cells[0].0, "name");
    shot(&mut h, "compare-data");
}

/// The editor of a key's (a comparison side's) focused, its caret at 0.
fn focus_editor_key(h: &mut Harness<'static, App>, key: &str) {
    h.state_mut().rt.entry(key.to_string()).or_default().ed.goto = Some(0);
    h.step();
    h.step();
}

#[test]
fn big_script_stays_quick() {
    let one = "select c.name, count(o.id) from customers c join orders o on o.customer_id = c.id where c.active = 1 group by c.name;\n";
    let script = one.repeat(5000);
    let (mut h, _g) = harness("big", &script, false);
    focus_editor(&mut h, 100);
    let t = std::time::Instant::now();
    for _ in 0..20 {
        h.input_mut().events.push(egui::Event::Text("x".into()));
        h.step();
    }
    let per = t.elapsed() / 20;
    eprintln!("per typed frame: {per:?} ({} KB)", script.len() / 1024);
    assert!(per < std::time::Duration::from_millis(400), "{per:?}");
}

#[test]
fn transactions_by_hand() {
    let script = "update orders set note = 'kept' where id = 1;\nselect note from orders where id = 1;\n";
    let (mut h, _g) = harness("tx", script, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    h.state_mut().tx("lite", crate::db::TxOp::Auto(false));
    settle(&mut h);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let l = &h.state().live["lite"];
    assert!(!l.common().auto && l.pending(), "auto {} pending {}", l.common().auto, l.pending());
    shot(&mut h, "tx-pending");
    // Rolled back: the change is gone, nothing pending.
    key(&mut h, egui::Key::Backspace, egui::Modifiers::COMMAND | egui::Modifiers::ALT);
    settle(&mut h);
    assert!(!h.state().live["lite"].pending());
    focus_editor(&mut h, 50);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let rt = h.state().rt.get(&h.state().tab().id).unwrap();
    assert_eq!(rt.results.last().unwrap().table.rows[0][0], None);
    // Committed this time; switching auto-commit back on asks nothing.
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND | egui::Modifiers::ALT);
    settle(&mut h);
    assert!(!h.state().live["lite"].pending());
    // Pending again: turning auto-commit on asks first.
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    h.state_mut().tx("lite", crate::db::TxOp::Auto(true));
    h.step();
    assert!(h.state().tx_ask.is_some());
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "tx-ask");
    let ctx = h.ctx.clone();
    h.state_mut().tx_ask = None;
    h.state_mut().tx_answer(&ctx, vec![("lite".into(), String::new())], crate::app::TxThen::AutoOn, true);
    settle(&mut h);
    let l = &h.state().live["lite"];
    assert!(l.common().auto && !l.pending());
    let db = rusqlite::Connection::open(&l.spec.database).unwrap();
    let note: Option<String> = db.query_row("select note from orders where id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(note.as_deref(), Some("kept"));
}

#[test]
fn light_theme_sheet() {
    let (mut h, _g) = harness("light", SCRIPT, false);
    if std::env::var_os("ZAPROS_DARK").is_none() {
        h.state_mut().settings.theme = crate::config::ThemePref::Light;
    }
    h.state_mut().session.active = 1;
    settle(&mut h);
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "light");
}

#[test]
fn typing_cyrillic() {
    let (mut h, _g) = harness("cyr", SCRIPT, false);
    for at in [0usize, 30, 120, SCRIPT.len()] {
        focus_editor(&mut h, at);
        type_text(&mut h, "привет мир ёжик ЩУКА ");
        type_text(&mut h, "(кейс 'строка' \"ид\" -- коммент\n");
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        type_text(&mut h, "фыва.пролд ");
        key(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
        key(&mut h, egui::Key::ArrowLeft, egui::Modifiers::NONE);
        key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
        type_text(&mut h, "ж");
        key(&mut h, egui::Key::Tab, egui::Modifiers::NONE);
        key(&mut h, egui::Key::Slash, egui::Modifiers::COMMAND);
        key(&mut h, egui::Key::D, egui::Modifiers::COMMAND);
        settle(&mut h);
    }
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    settle(&mut h);
}

/// Random typing (Cyrillic, brackets, quotes, keys, hints) anywhere in the
/// text: nothing may cut a letter in half.
#[test]
fn random_typing_never_panics() {
    let (mut h, _g) = harness("fuzz", "select имя, (цена * 2) from товары т where т.код = 'щ';\n", false);
    let mut seed: u64 = std::env::var("ZAPROS_FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(7);
    let mut rnd = |n: usize| {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((seed >> 33) as usize) % n
    };
    let bits = ["ж", "Щука", "ёлка ", "(", ")", "'", "\"", "[", "]", ".", " ", ",", ";", "case ", "end", "select ", "from ", "т.", "ы", "--", "$$", "€", "日本", "😀"];
    let keys = [egui::Key::Backspace, egui::Key::Delete, egui::Key::Enter, egui::Key::ArrowLeft, egui::Key::ArrowRight, egui::Key::ArrowUp, egui::Key::Tab, egui::Key::Home, egui::Key::End];
    let steps: usize = std::env::var("ZAPROS_FUZZ_STEPS").ok().and_then(|s| s.parse().ok()).unwrap_or(600);
    let start = h.state().tab().text.clone();
    focus_editor(&mut h, 10);
    for n in 0..steps {
        match rnd(10) {
            0 => {
                let len = h.state().tab().text.len();
                let at = rnd(len + 1);
                focus_editor(&mut h, at);
            }
            1..=5 => type_text(&mut h, bits[rnd(bits.len())]),
            6 | 7 => {
                let m = if rnd(4) == 0 { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
                key(&mut h, keys[rnd(keys.len())], m);
            }
            8 => {
                let k = [egui::Key::Space, egui::Key::Slash, egui::Key::D][rnd(3)];
                key(&mut h, k, egui::Modifiers::COMMAND);
            }
            _ => {
                let p = egui::pos2(300.0 + rnd(900) as f32, 100.0 + rnd(380) as f32);
                h.input_mut().events.push(egui::Event::PointerMoved(p));
                h.step();
            }
        }
        if n % 150 == 149 {
            key(&mut h, egui::Key::F, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
            settle(&mut h);
        }
    }
    settle(&mut h);
    let end = h.state().tab().text.clone();
    eprintln!("fuzz text ({} → {} bytes):\n{end}", start.len(), end.len());
    assert!(end != start && end.chars().filter(|c| !c.is_ascii()).count() > 20, "typing didn't reach the editor");
}

pub const ORA_DYNAMIC: &str = "create or replace procedure purge_orders(p_status varchar2, p_days number) is\n  v_sql varchar2(4000);\n  v_cnt number;\nbegin\n  v_sql := 'select count(*) from orders o join customers c on c.id = o.customer_id where o.status = :1 and o.created_at < sysdate - ' || p_days;\n  if p_status = 'new' then\n    v_sql := v_sql || ' and o.note is null and c.segment in (''retail'', ''vip'')';\n  end if;\n  execute immediate v_sql into v_cnt using p_status;\n  execute immediate q'[delete from order_audit where changed_at < add_months(sysdate, -12) and new_status = 'cancelled']';\n  dbms_output.put_line('Удалено: ' || v_cnt);\nend;\n/\n";

pub const PG_DYNAMIC: &str = "create or replace function sales.archive(p_table text, p_before date) returns bigint\nlanguage plpgsql as $$\ndeclare\n  n bigint;\nbegin\n  execute format('insert into archive.%I select * from sales.%I where created_at < %L and status in (''delivered'', ''cancelled'')', p_table, p_table, p_before);\n  get diagnostics n = row_count;\n  execute 'delete from sales.' || quote_ident(p_table) || ' where created_at < $1' using p_before;\n  return n;\nend $$;\n";

#[test]
fn dynamic_sql_coloured_and_formatted() {
    let (mut h, _g) = harness("dyn", ORA_DYNAMIC, false);
    // An Oracle connection that never answers: only its dialect is used.
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    let pg = Spec { id: "pgd".into(), name: "pg".into(), kind: Kind::Postgres, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    h.state_mut().conns.list.extend([ora, pg]);
    h.state_mut().tab_mut().conn = Some("ora".into());
    h.state_mut().ask = None;
    settle(&mut h);
    h.state_mut().ask = None;
    shot(&mut h, "dyn-ora");
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    h.state_mut().ask = None;
    settle(&mut h);
    let text = h.state().tab().text.clone();
    assert!(text.contains("'SELECT COUNT(*)'"), "{text}");
    assert!(text.contains("q'[DELETE"), "{text}");
    assert!(text.contains("' AND o.note IS NULL"), "{text}");
    shot(&mut h, "dyn-ora-formatted");
    h.state_mut().new_tab(Some("pg".into()), PG_DYNAMIC.into(), Some("pgd".into()));
    h.state_mut().ask = None;
    settle(&mut h);
    h.state_mut().ask = None;
    shot(&mut h, "dyn-pg");
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    h.state_mut().ask = None;
    settle(&mut h);
    let text = h.state().tab().text.clone();
    assert!(text.contains("%I") && text.contains("%L"), "{text}");
    shot(&mut h, "dyn-pg-formatted");
}

#[test]
fn package_parts_and_structure() {
    let (mut h, _g) = harness("pkg", "", false);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    h.state_mut().conns.list.push(ora);
    let pkg = include_str!("../examples/seed/ora.sql");
    let a = pkg.find("create or replace package shop_pkg").unwrap();
    let b = pkg.find("create or replace function order_vat").unwrap();
    // As the database gives it: the specification, then the body.
    h.state_mut().new_tab(Some("SHOP_PKG".into()), pkg[a..b].to_string(), Some("ora".into()));
    h.state_mut().tab_mut().split_package();
    h.state_mut().ask = None;
    settle(&mut h);
    h.state_mut().ask = None;
    assert!(h.state().tab().text.starts_with("create or replace package shop_pkg as"));
    // The body's function in the structure: a click shows the body there.
    let at_body = h.state().tab().other.as_ref().unwrap().find("function customer_ltv").unwrap();
    focus_editor(&mut h, 10);
    shot(&mut h, "pkg-spec");
    key(&mut h, egui::Key::Num2, egui::Modifiers::ALT);
    focus_editor(&mut h, at_body + 12);
    settle(&mut h);
    assert!(h.state().tab().on_body);
    assert!(h.state().tab().text.starts_with("create or replace package body shop_pkg"));
    shot(&mut h, "pkg-body");
    // Saved whole: specification first.
    let full = h.state().tab().full_text();
    assert!(full.find("package shop_pkg").unwrap() < full.find("package body shop_pkg").unwrap());
    // Each part shown without its "/", the whole script with both.
    assert!(!h.state().tab().text.trim_end().ends_with('/') && !h.state().tab().other.as_ref().unwrap().trim_end().ends_with('/'));
    assert_eq!(full.matches("\n/\n").count(), 2, "{full}");
    h.state_mut().tab_mut().join_parts();
    assert!(h.state().tab().other.is_none() && h.state().tab().text == full);
}

/// Presses and lets go a mouse button at `p`.
fn click_at(h: &mut Harness<'static, App>, p: egui::Pos2, button: egui::PointerButton) {
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: p, button, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
}

#[test]
fn bands_and_context_menu() {
    let (mut h, _g) = harness("menu", ORA_DYNAMIC, false);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    h.state_mut().conns.list.push(ora);
    h.state_mut().tab_mut().conn = Some("ora".into());
    h.state_mut().ask = None;
    settle(&mut h);
    h.state_mut().ask = None;
    // Laid out, so the bands show under the blocks.
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    h.state_mut().ask = None;
    settle(&mut h);
    shot(&mut h, "bands");
    // Select all, right click in the text: the menu; UPPER CASE.
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::A, egui::Modifiers::COMMAND);
    h.step();
    click_at(&mut h, egui::pos2(500.0, 160.0), egui::PointerButton::Secondary);
    let (p, q) = h.state().rt.get(&h.state().tab().id).unwrap().ed.cursor.unwrap();
    assert!(p.max(q) - p.min(q) > 500, "the selection stays: {p}..{q}");
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "context-menu");
    h.get_by_label_contains("ВЕРХНИЙ РЕГИСТР").click();
    for _ in 0..3 {
        h.step();
    }
    let text = h.state().tab().text.clone();
    assert!(text.contains("CREATE OR REPLACE PROCEDURE PURGE_ORDERS"), "{text}");
    // Right click elsewhere (no selection there): the caret moves there.
    click_at(&mut h, egui::pos2(420.0, 127.0), egui::PointerButton::Primary);
    click_at(&mut h, egui::pos2(700.0, 241.0), egui::PointerButton::Secondary);
    h.step();
    let rt = h.state().rt.get(&h.state().tab().id).unwrap();
    let (p, q) = rt.ed.cursor.unwrap();
    assert_eq!(p, q, "no selection after the right click");
    assert!(crate::app::line_of(&text, p) > 3, "caret went to the clicked line: {p}");
}

pub const ORA_STRINGS: &str = "create or replace procedure report(p_days number) is\n  v_sql varchar2(4000);\nbegin\n  for r in (select id\n              from orders\n             where status = 'new') loop\n    if r.id > 0 then\n      execute immediate 'select count(*)\n                           from orders o\n                           join customers c\n                             on c.id = o.customer_id\n                          where o.id = :1\n                            and c.segment in (select s\n                                                from segments)'\n        using r.id;\n    end if;\n  end loop;\n  v_sql := 'select o.id '\n        || '  from orders o '\n        || ' where o.created_at < sysdate - ' || p_days\n        || '   and o.status = ''new''';\nend;\n/\n";

#[test]
fn bands_at_scale_and_in_strings() {
    let (mut h, _g) = harness_at("bands12", ORA_STRINGS, false, 1.2);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    h.state_mut().conns.list.push(ora);
    h.state_mut().tab_mut().conn = Some("ora".into());
    h.state_mut().ask = None;
    settle(&mut h);
    h.state_mut().ask = None;
    shot(&mut h, "bands-1.2");
    let bands = crate::sql::bands::bands(ORA_STRINGS, crate::sql::Dialect::Oracle);
    let line = |b: &crate::sql::bands::Band| ORA_STRINGS[..b.range.start].matches('\n').count();
    // The string's lines (8…13) have the inner SELECT's bands.
    assert!(bands.iter().any(|b| line(b) == 9 && b.level > 1), "{bands:?}");
    // Frames: the caret in the IF, the pointer over the FOR loop's bracket.
    let id = h.state().tab().id.clone();
    h.state_mut().rt.get_mut(&id).unwrap().ed.goto = Some(ORA_STRINGS.find("using").unwrap());
    for _ in 0..3 {
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(560.0 / 1.2, 255.0 / 1.2)));
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "frames");
    // The tab's ✕ shows on hover (the tab grows to it).
    let crosses = |h: &Harness<'static, App>| h.query_all_by_label("🗙").count();
    let before = crosses(&h);
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(325.0, 62.0)));
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "tab-hover");
    assert_eq!(crosses(&h), before + 1, "the ✕ under the pointer");
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(900.0, 700.0)));
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(crosses(&h), before, "no ✕ away from it");
}

#[test]
fn frame_follows_the_text() {
    let src = "select /*+ полный скан, parallel(4) */ *\n  from orders o\n where o.id in (select /*+ хинт */ id\n                  from customers\n                 where active = 1)";
    let (mut h, _g) = harness_at("frame-hint", src, false, 1.2);
    h.state_mut().ask = None;
    settle(&mut h);
    let id = h.state().tab().id.clone();
    h.state_mut().rt.get_mut(&id).unwrap().ed.goto = Some(src.find("customers").unwrap());
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "frame-hint");
}

#[test]
fn results_in_batches_export_and_totals() {
    let (mut h, _g) = harness("batches", "select id, total, note from orders order by id;\n", false);
    focus_editor(&mut h, 5);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let loaded = |h: &Harness<'static, App>| h.state().rt[&id].results[0].table.rows.len();
    assert_eq!(loaded(&h), 500);
    assert!(h.state().rt[&id].results[0].cursor.is_some(), "the cursor stays open");
    shot(&mut h, "batches");
    // One more batch, then all the rest.
    h.get_by_label_contains("Ещё").click();
    let wait = |h: &mut Harness<'static, App>, n: usize| {
        for _ in 0..500 {
            h.step();
            if h.state().rt[&id].results[0].table.rows.len() == n && h.state().rt[&id].results[0].loading.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("rows: {}", h.state().rt[&id].results[0].table.rows.len());
    };
    wait(&mut h, 1000);
    h.get_by_label_contains("Все").click();
    wait(&mut h, 3000);
    for _ in 0..5 {
        h.step();
    }
    assert!(h.state().rt[&id].results[0].cursor.is_none(), "all in: the cursor's closed");
    // Totals only when asked: the header's menu has the actions, the value
    // shows in a row under the table.
    h.get_by_label("total").click_secondary();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label_contains("Сумма:").is_none(), "no values in the menu");
    h.get_by_label_contains("Итоги").hover();
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "totals-menu");
    h.get_by_label("Сумма").click();
    for _ in 0..3 {
        h.step();
    }
    let total: f64 = (1..=3000).map(|x: u64| ((x * 37) % 1000) as f64 + 0.5).sum();
    let got = h.state().rt[&id].results[0].totals.get(&1).map(|t| t.1.clone());
    assert_eq!(got.and_then(|v| v.parse::<f64>().ok()), Some(total));
    // Sorted by note, then by total going down.
    {
        let v = &mut h.state_mut().rt.get_mut(&id).unwrap().results[0];
        v.sort = vec![(2, true), (1, false)];
        crate::results::reorder(v);
    }
    let v = &h.state().rt[&id].results[0];
    let first: Vec<(Option<String>, f64)> = v.order.iter().take(3).map(|&r| (v.table.rows[r][2].clone(), v.table.rows[r][1].as_deref().unwrap().parse().unwrap())).collect();
    assert_eq!(first[0].0.as_deref(), Some("gift"));
    assert!(first[0].1 >= first[1].1 && first[1].1 >= first[2].1, "{first:?}");
    // Two columns picked and moved to the front.
    h.get_by_label("note").click();
    h.step();
    h.get_by_label("total").click_modifiers(egui::Modifiers::COMMAND);
    h.step();
    assert_eq!(h.state().rt[&id].results[0].picked.len(), 2);
    h.get_by_label("note").click_secondary();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label_contains("В начало").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().rt[&id].results[0].cols, vec![1, 2, 0]);
    shot(&mut h, "columns");
    // Run again: same columns, same order.
    focus_editor(&mut h, 5);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    assert_eq!(h.state().rt[&id].results[0].cols, vec![1, 2, 0], "the order's kept for the same columns");
    h.state_mut().rt.get_mut(&id).unwrap().results[0].sort.clear();
    // Saved as CSV, 1000 rows a file.
    h.get_by_label_contains("Экспорт").click();
    for _ in 0..3 {
        h.step();
    }
    let dir = std::env::temp_dir().join(format!("zapros-export-ui-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    if let Some((_, _, e)) = h.state_mut().export.as_mut() {
        e.path = dir.join("orders.csv");
        e.split = 1000;
    }
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "export");
    h.get_by_label_contains("Сохранить").click();
    // (The rows load first, the file comes after.)
    for _ in 0..500 {
        h.step();
        if dir.join("orders_3.csv").exists() && h.state().rt[&id].results[0].cursor.is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    h.step();
    let third = std::fs::read_to_string(dir.join("orders_3.csv")).unwrap();
    assert_eq!(third.lines().count(), 1001, "header + 1000 rows");
    // The columns as shown (moved above).
    assert!(third.starts_with("total,note,id\n37.5,,2001\n"), "{}", &third[..40]);
    // The rest went to the file only: the table kept its first batch.
    assert_eq!(loaded(&h), 500, "rows past the first batch not loaded into the table");
    assert!(h.state().rt[&id].results[0].exporting.is_none());
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn columns_picked_by_drag_moved_by_double_press() {
    let (mut h, _g) = harness("colpick", "select id, total, note from orders order by id;\n", false);
    focus_editor(&mut h, 5);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let v = |h: &Harness<'static, App>| {
        let r = &h.state().rt[&id].results[0];
        (r.picked.clone(), r.rows_picked.len(), r.order.len(), r.cols.clone())
    };
    let head = |h: &Harness<'static, App>, name: &str| h.get_by_label(name).rect().center();
    let press = |h: &mut Harness<'static, App>, at: egui::Pos2, down: bool| {
        h.input_mut().events.push(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: down, modifiers: egui::Modifiers::NONE });
        h.step();
    };
    // A plain press dragged over the headers: they're picked, none moved.
    let (a, b) = (head(&h, "id"), head(&h, "note"));
    drag_to(&mut h, a, b, 8);
    assert_eq!(v(&h).0.into_iter().collect::<Vec<_>>(), vec![0, 1, 2]);
    assert_eq!(v(&h).3, vec![0, 1, 2], "a plain drag doesn't move");
    shot(&mut h, "columns-run-picked");
    for _ in 0..40 {
        h.step();
    }
    // A click, then pressed again and dragged: the column moves.
    let n = head(&h, "note");
    let to = head(&h, "id") - egui::vec2(30.0, 0.0);
    h.input_mut().events.push(egui::Event::PointerMoved(n));
    h.step();
    press(&mut h, n, true);
    press(&mut h, n, false);
    press(&mut h, n, true);
    for k in 1..=8 {
        h.input_mut().events.push(egui::Event::PointerMoved(n + (to - n) * k as f32 / 8.0));
        h.step();
    }
    shot(&mut h, "columns-moving");
    press(&mut h, to, false);
    h.step();
    assert_eq!(v(&h).3, vec![2, 0, 1], "moved to the front");
    for _ in 0..40 {
        h.step();
    }
    // The corner: the whole table picked; again: nothing.
    let corner = egui::pos2(h.get_by_label("note").rect().left() - 12.0, head(&h, "note").y);
    h.input_mut().events.push(egui::Event::PointerMoved(corner));
    h.step();
    press(&mut h, corner, true);
    press(&mut h, corner, false);
    h.step();
    let got = v(&h);
    assert_eq!((got.0.len(), got.1), (3, got.2));
    shot(&mut h, "table-all-picked");
    press(&mut h, corner, true);
    press(&mut h, corner, false);
    h.step();
    assert!(v(&h).0.is_empty() && v(&h).1 == 0);
    // A column copied with its name.
    h.get_by_label("total").click_secondary();
    for _ in 0..3 {
        h.step();
    }
    h.get_by_label("Копировать колонку с заголовком").click();
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(t) => Some(t.clone()),
        _ => None,
    });
    assert!(copied.as_deref().is_some_and(|t| t.starts_with("total\n37.5\n")), "{copied:?}");
}

#[test]
fn big_result_streamed_to_a_file() {
    // 300 000 rows: written a batch at a time, none kept but the first.
    let sql = "with recursive n(i) as (select 1 union all select i + 1 from n where i < 300000)\nselect i, 'row ' || i as name, i * 1.5 as v from n;\n";
    let (mut h, _g) = harness("big-export", sql, false);
    focus_editor(&mut h, 5);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    assert_eq!(h.state().rt[&id].results[0].table.rows.len(), 500);
    let dir = std::env::temp_dir().join(format!("zapros-big-export-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (fmt, name) in [(crate::export::Format::Csv, "big.csv"), (crate::export::Format::Xlsx, "big.xlsx")] {
        if fmt == crate::export::Format::Xlsx {
            // Run again: the cursor's open anew.
            focus_editor(&mut h, 5);
            key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
            settle(&mut h);
        }
        h.get_by_label_contains("Экспорт").click();
        for _ in 0..3 {
            h.step();
        }
        if let Some((_, _, e)) = h.state_mut().export.as_mut() {
            e.format = fmt;
            e.path = dir.join(name);
            assert!(e.load_all);
        }
        h.step();
        shot(&mut h, &format!("big-export-{name}"));
        // (Clear of the clicks before: else it counts as their double click.)
        for _ in 0..50 {
            h.step();
        }
        h.get_by_label_contains("Сохранить").click();
        h.step();
        let mut seen_progress = false;
        for _ in 0..6000 {
            h.step();
            let v = &h.state().rt[&id].results[0];
            seen_progress |= v.exporting.is_some_and(|n| n > 500);
            if v.cursor.is_none() && v.exporting.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let v = &h.state().rt[&id].results[0];
        assert!(v.cursor.is_none() && v.exporting.is_none(), "done");
        assert_eq!(v.table.rows.len(), 500, "the table kept its first batch only");
        assert!(seen_progress, "progress shown while writing");
        if fmt == crate::export::Format::Csv {
            let text = std::fs::read_to_string(dir.join(name)).unwrap();
            assert_eq!(text.lines().count(), 300_001);
            assert!(text.ends_with("300000,row 300000,450000\n"), "{}", &text[text.len() - 60..]);
        } else {
            assert!(std::fs::metadata(dir.join(name)).unwrap().len() > 1_000_000);
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[test]
fn notebook_cells_with_and_export() {
    let text = "-- %% [markdown]\n-- # Крупные заказы\n--\n-- Заказы **дороже 900** и *три* самых больших.\n-- %%\nwith big as (select * from orders where total > 900)\n-- %%\nselect count(*) as n from big;\n-- %%\nwith top as (select * from big order by total desc limit 3)\nselect id, total from top;\n";
    let (mut h, _g) = harness("notebook", text, false);
    h.state_mut().toggle_notebook();
    h.step();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    assert_eq!(cells.len(), 4);
    let tab = h.state().tab().id.clone();
    // Everything, in order: the WITH cell only lends its CTE.
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, None);
    settle(&mut h);
    let key = |i: usize| crate::app::App::cell_key(&tab, &cells[i]);
    let want = (1..=3000u64).filter(|x| ((x * 37) % 1000) as f64 + 0.5 > 900.0).count().to_string();
    let rt2 = &h.state().rt[&key(2)];
    assert_eq!(rt2.results[0].table.rows[0][0].as_deref(), Some(want.as_str()), "{:?}", rt2.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    let rt3 = &h.state().rt[&key(3)];
    assert_eq!(rt3.results[0].table.rows.len(), 3, "{:?}", rt3.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    assert!(h.state().rt.get(&key(1)).is_none_or(|r| r.results.is_empty()), "a WITH cell gives nothing in a run of all");
    // Run alone, the WITH cell shows its CTE.
    h.state_mut().run_cells(&ctx, Some(cells[1].clone()));
    settle(&mut h);
    assert!(!h.state().rt[&key(1)].results.is_empty());
    shot(&mut h, "notebook");
    // Kept on disk only when pinned.
    assert!(h.state().tab().notebook.as_ref().unwrap().cells[2].saved.is_none());
    h.state_mut().pin_cell(&cells[2]);
    let saved = h.state().tab().notebook.as_ref().unwrap().cells[2].saved.clone().unwrap();
    assert_eq!(saved.tables[0].rows[0][0].as_deref(), Some(want.as_str()));
    // As one text and back: the marks, the kept output stays.
    h.state_mut().toggle_notebook();
    h.step();
    assert!(h.state().tab().text.contains("-- %%\nselect count(*) as n from big;"), "{}", h.state().tab().text);
    h.state_mut().toggle_notebook();
    h.step();
    assert!(h.state().tab().notebook.as_ref().unwrap().cells[2].saved.is_some(), "the kept output survives the round trip");
    // Every cell folded to its first line, then open again.
    h.get_by_label_contains("Свернуть все").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().tab().notebook.as_ref().unwrap().cells.iter().all(|c| c.collapsed));
    shot(&mut h, "notebook-folded");
    h.get_by_label_contains("Развернуть все").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().tab().notebook.as_ref().unwrap().cells.iter().all(|c| !c.collapsed));
    // Plain SQL: each statement with its CTEs.
    h.state_mut().export_notebook(true);
    h.step();
    let sql = h.state().tab().text.clone();
    assert!(sql.starts_with("-- # Крупные заказы"), "{sql}");
    assert!(sql.contains("WITH big as (select * from orders where total > 900)\nselect count(*) as n from big;"), "{sql}");
    assert!(sql.contains("WITH big as (select * from orders where total > 900),\ntop as ("), "{sql}");
}

#[test]
fn folds_and_marks() {
    let (mut h, _g) = harness_at("folds", ORA_STRINGS, false, 1.0);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    h.state_mut().conns.list.push(ora);
    h.state_mut().tab_mut().conn = Some("ora".into());
    h.state_mut().ask = None;
    settle(&mut h);
    h.state_mut().ask = None;
    let id = h.state().tab().id.clone();
    // The FOR loop folded (its first line stays, "⋯ n" after it).
    let at = ORA_STRINGS.find("  for r in").unwrap();
    h.state_mut().rt.get_mut(&id).unwrap().ed.folds.push(at);
    // "orders" picked: the other "orders" marked too.
    let o = ORA_STRINGS.rfind("orders").unwrap();
    focus_editor(&mut h, o);
    {
        let tid = egui::Id::new(("editor", &id, false));
        let ctx = h.ctx.clone();
        let mut st = egui::text_edit::TextEditState::load(&ctx, tid).unwrap_or_default();
        let ci = ORA_STRINGS[..o].chars().count();
        st.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(ci), egui::text::CCursor::new(ci + 6))));
        st.store(&ctx, tid);
    }
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "folds");
    assert!(h.state().rt[&id].ed.folds.contains(&at), "the fold stays while the caret's outside it");
    // A click on "⋯" opens it.
    click_at(&mut h, egui::pos2(548.0, 178.0), egui::PointerButton::Primary);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().rt[&id].ed.folds.is_empty(), "the ⋯ opened it");
    // A bracket under the pointer: it and its pair marked.
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(437.0, 178.0)));
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "bracket-hover");
}

#[test]
fn wide_table_scrolls_sideways() {
    let cols: Vec<String> = (0..14).map(|k| format!("note || '-{k}-' || total as wide_column_{k}")).collect();
    let script = format!("select id, {} from orders;\n", cols.join(", "));
    let (mut h, _g) = harness("wide", &script, false);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    assert_eq!(h.state().rt[&id].results[0].table.cols.len(), 15);
    {
        let v = &mut h.state_mut().rt.get_mut(&id).unwrap().results[0];
        v.sel = Some((4, 2));
        v.picked = [2usize, 3].into();
        v.rows_picked = [1usize, 2].into();
    }
    for _ in 0..2 {
        h.step();
    }
    shot(&mut h, "wide");
    h.state_mut().settings.theme = crate::config::ThemePref::Light;
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "wide-light");
    h.state_mut().settings.theme = crate::config::ThemePref::Dark;
    for _ in 0..4 {
        h.step();
    }
    // Scrolled to the right: the last columns come into view.
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(700.0, 650.0)));
    h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(-3000.0, 0.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
    for _ in 0..6 {
        h.step();
    }
    shot(&mut h, "wide-right");
    // The numbers stay at the left edge: a click there picks the row.
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(298.0, 637.0)));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(298.0, 637.0), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.step();
    let v = &h.state().rt[&id].results[0];
    assert_eq!(v.rows_picked, [0usize].into(), "a click on the pinned number picks its row");
    // A cell: chosen by a click.
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(420.0, 685.0)));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(420.0, 685.0), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.step();
    assert_eq!(h.state().rt[&id].results[0].sel.map(|s| s.0), Some(2), "a click on a cell chooses it");
    shot(&mut h, "cell-clicked");
    // The sort square opens under the mouse: ▲ ▼; ▼ sorts descending.
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(587.0, 612.0)));
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "sort-open");
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(589.0, 612.0)));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(589.0, 612.0), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.step();
    assert_eq!(h.state().rt[&id].results[0].sort, vec![(10usize, false)], "▼ in the opened square");
    // The header picks by a click anywhere on it, not just its name.
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(712.0, 618.0)));
    for _ in 0..3 {
        h.step();
    }
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(712.0, 618.0), button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.step();
    assert_eq!(h.state().rt[&id].results[0].picked, [11usize].into(), "a click past the name picks the column");
    // The rows' own scroll bar, at the right of the room even when the
    // table is wider: dragged to the bottom, the last rows show.
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(1261.0, 640.0)));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(1261.0, 640.0), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for y in [680.0, 720.0, 790.0] {
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(1261.0, y)));
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(1261.0, 790.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "vbar-bottom");
}

#[test]
fn notebook_output_pulled_up_and_hand_cursor() {
    let script = "-- %% [markdown]\n-- # Заголовок\n--\n-- текст\n-- %%\nselect id, note, total from orders;\n-- %%\nselect 1;\n";
    let (mut h, _g) = harness("nb-pull", script, false);
    h.state_mut().toggle_notebook();
    h.step();
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, None);
    settle(&mut h);
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "nb-pull-before");
    let label = h.get_by_label_contains("(500+)").rect();
    // The edge sits just over the output's tabs.
    let edge = egui::pos2(label.center().x + 300.0, label.top() - 6.0);
    let drag = |h: &mut Harness<'static, App>, from: egui::Pos2, to: egui::Pos2| {
        h.input_mut().events.push(egui::Event::PointerMoved(from));
        h.step();
        h.input_mut().events.push(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        for k in 1..=5 {
            h.input_mut().events.push(egui::Event::PointerMoved(from + (to - from) * (k as f32 / 5.0)));
            h.step();
        }
        h.input_mut().events.push(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        h.step();
    };
    drag(&mut h, edge, edge - egui::vec2(0.0, 100.0));
    let out_h = h.state().tab().notebook.as_ref().unwrap().cells[1].out_h;
    // The edge went up with the mouse (the notebook scrolled along).
    let moved = h.get_by_label_contains("(500+)").rect();
    assert!((moved.top() - (label.top() - 100.0)).abs() < 12.0, "{moved:?} vs {label:?}");
    assert!((out_h - 400.0).abs() < 12.0, "pulled up by 100 from 300: {out_h}");
    shot(&mut h, "nb-pull-after");
    // A hand over buttons, the arrow over the table's cells.
    let cursor = |h: &mut Harness<'static, App>, at: egui::Pos2| {
        h.input_mut().events.push(egui::Event::PointerMoved(at));
        h.step();
        h.step();
        h.output().platform_output.cursor_icon
    };
    let run_all = h.get_by_label_contains("Выполнить все").rect().center();
    assert_eq!(cursor(&mut h, run_all), egui::CursorIcon::PointingHand);
    let num = h.get_by_label_contains("(500+)").rect().center();
    assert_eq!(cursor(&mut h, num), egui::CursorIcon::PointingHand, "the output's tab");
    let cell = h.get_by_label_contains("(500+)").rect().center() + egui::vec2(0.0, 150.0);
    assert_eq!(cursor(&mut h, cell), egui::CursorIcon::Default, "a table cell");
}

#[test]
fn notebook_scrolled_keeps_shades_inside() {
    let script = "-- %%\nselect id, note, total from orders;\n-- %%\nselect id, total from orders;\n";
    let (mut h, _g) = harness("nb-shades", script, false);
    h.state_mut().toggle_notebook();
    h.step();
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, None);
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    {
        let v = &mut h.state_mut().rt.get_mut(&crate::app::App::cell_key(&tab, &cells[0])).unwrap().results[0];
        v.sel = Some((0, 1));
        v.picked = [2usize].into();
    }
    for _ in 0..3 {
        h.step();
    }
    let before = h.render().expect("render");
    // The lower output's top edge pulled up: the notebook scrolls the upper
    // table out over the top.
    let labels: Vec<egui::Rect> = h.query_all_by_label_contains("(500+)").map(|n| n.rect()).collect();
    let lower = labels.iter().copied().max_by(|a, b| a.top().total_cmp(&b.top())).unwrap();
    let from = egui::pos2(lower.center().x + 300.0, lower.top() - 6.0);
    h.input_mut().events.push(egui::Event::PointerMoved(from));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for k in 1..=8 {
        h.input_mut().events.push(egui::Event::PointerMoved(from - egui::vec2(0.0, 40.0 * k as f32)));
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: from - egui::vec2(0.0, 320.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "nb-shades");
    let after = h.render().expect("render");
    // Over the notebook (the toolbars, the tabs) nothing changed.
    let bar = h.get_by_label_contains("Выполнить все").rect();
    let ppp = after.width() as f32 / 1280.0;
    let bottom = ((bar.bottom() + 2.0) * ppp) as u32;
    let x0 = (bar.left() * ppp) as u32;
    let mut differ = 0;
    for y in 0..bottom {
        for x in x0..after.width() {
            if before.get_pixel(x, y) != after.get_pixel(x, y) {
                differ += 1;
            }
        }
    }
    assert!(differ < 50, "{differ} pixels changed over the notebook");
}

#[test]
fn notebook_markdown_view_edit_switch() {
    let script = "-- %% [markdown]\n-- # Отчёт\n--\n-- первый **жирный** абзац\n-- %%\nselect 1;\n";
    let (mut h, _g) = harness("nb-md", script, false);
    h.state_mut().toggle_notebook();
    for _ in 0..2 {
        h.step();
    }
    let tab = h.state().tab().id.clone();
    let cell = h.state().tab().notebook.as_ref().unwrap().cells[0].id.clone();
    let editing = |h: &Harness<'static, App>| h.state().rt.get(&tab).is_some_and(|r| r.md_edit.contains(&cell));
    assert!(!editing(&h));
    h.get_by_label("Правка").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(editing(&h), "the switch opens the text");
    shot(&mut h, "nb-md-edit");
    // Typed into (the caret went in by itself).
    key(&mut h, egui::Key::End, egui::Modifiers::COMMAND);
    type_text(&mut h, "\nещё строка");
    for _ in 0..2 {
        h.step();
    }
    assert!(h.state().tab().notebook.as_ref().unwrap().cells[0].text.ends_with("ещё строка"), "{}", h.state().tab().notebook.as_ref().unwrap().cells[0].text);
    // A click elsewhere doesn't close it; the switch does.
    h.get_by_label_contains("Выполнить все").hover();
    h.step();
    let away = egui::pos2(900.0, 700.0);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: away, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    assert!(editing(&h), "still edited after a click away");
    h.get_by_label("Просмотр").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(!editing(&h), "back to the formatted view");
    shot(&mut h, "nb-md-view");
}

#[test]
fn block_selection_with_alt() {
    let (mut h, _g) = harness("block", "select a,\n       bb,\n       c\n  from orders;\n", false);
    focus_editor(&mut h, 0);
    let id = h.state().tab().id.clone();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let (cw, rh) = h.ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    let at = |line: f32, col: f32| egui::pos2(r.left() + col * cw, r.top() + 4.0 + (line + 0.5) * rh);
    // Alt held: from line 1 col 7 down to line 3.
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.input_mut().events.push(egui::Event::PointerMoved(at(0.0, 7.0)));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: at(0.0, 7.0), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::ALT });
    h.step();
    for l in [0.7, 1.4, 2.0] {
        h.input_mut().events.push(egui::Event::PointerMoved(at(l, 7.0)));
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: at(2.0, 7.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::ALT });
    h.step();
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    assert_eq!(h.state().rt[&id].ed.block.map(|b| (b.lines(), b.cols())), Some(((0, 2), (7, 7))));
    // Typed on every line at once, then a Backspace on every line.
    type_text(&mut h, "o.");
    assert_eq!(h.state().tab().text, "select o.a,\n       o.bb,\n       o.c\n  from orders;\n");
    key(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    assert_eq!(h.state().tab().text, "select oa,\n       obb,\n       oc\n  from orders;\n");
    h.step();
    let caret = h.state().rt[&id].ed.cursor;
    assert_eq!(caret, Some((31, 31)), "the text's caret at the block's head");
    shot(&mut h, "block");
    // Esc: back to one caret, typing goes to one place.
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    assert!(h.state().rt[&id].ed.block.is_none());
}

/// Several carets: added by the same word, by line and by Alt+click;
/// typed, undone, copied and pasted at each.
#[test]
fn several_carets() {
    let alt = egui::Modifiers::ALT;
    let ctrl = egui::Modifiers::COMMAND;
    let src = "select o.id, o.total\nfrom orders o\nwhere o.id > 5\n  and o.total > 1;\n";
    let (mut h, _g) = harness("carets", src, false);
    let id = h.state().tab().id.clone();
    let n = |h: &Harness<'static, App>| h.state().rt[&id].ed.carets();
    let text = |h: &Harness<'static, App>| h.state().tab().text.clone();
    // Alt+J: the word, then the next of it (the letter Alt types left out).
    focus_editor(&mut h, 9);
    for _ in 0..2 {
        h.input_mut().events.push(egui::Event::Key { key: egui::Key::J, physical_key: None, pressed: true, repeat: false, modifiers: alt });
        h.input_mut().events.push(egui::Event::Text("j".into()));
        h.step();
    }
    assert_eq!(n(&h), Some(2));
    h.step();
    shot(&mut h, "carets-same");
    type_text(&mut h, "code");
    let typed = src.replace("o.id", "o.code");
    assert_eq!(text(&h), typed);
    assert!(h.state().rt[&id].ed.popup.is_none());
    h.step();
    shot(&mut h, "carets-typed");
    // One undo for the word, the carets there still; again, and Esc.
    key(&mut h, egui::Key::Z, ctrl);
    assert_eq!((text(&h).as_str(), n(&h)), (src, Some(2)));
    type_text(&mut h, "x");
    assert_eq!(text(&h), src.replace("o.id", "o.x"));
    key(&mut h, egui::Key::Z, ctrl);
    assert_eq!(text(&h), src);
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    assert_eq!(n(&h), None);
    // The editor has the keys still: one caret's typing.
    key(&mut h, egui::Key::End, egui::Modifiers::NONE);
    type_text(&mut h, "0");
    assert_eq!(text(&h), src.replace("> 5", "> 50"));
    key(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);

    // A line down, twice; brackets in pairs, stepped over, Enter, Backspace.
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::ArrowDown, ctrl | alt);
    key(&mut h, egui::Key::ArrowDown, ctrl | alt);
    assert_eq!(n(&h), Some(3));
    type_text(&mut h, "(a)");
    assert!(text(&h).starts_with("(a)select o.id, o.total\n(a)from orders o\n(a)where"), "{}", text(&h));
    for _ in 0..3 {
        key(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    }
    assert_eq!(text(&h), src);
    // Picked by words, cut, pasted back a piece each.
    key(&mut h, egui::Key::ArrowRight, ctrl | egui::Modifiers::SHIFT);
    h.input_mut().events.push(egui::Event::Cut);
    h.step();
    let cut = text(&h);
    assert!(!cut.contains("select") && !cut.contains("from") && !cut.contains("where"), "{cut}");
    h.input_mut().events.push(egui::Event::Paste("SELECT \nFROM \nWHERE ".into()));
    h.step();
    assert!(text(&h).starts_with("SELECT o.id, o.total\nFROM orders o\nWHERE o.id"), "{}", text(&h));
    key(&mut h, egui::Key::Z, ctrl);
    assert_eq!(text(&h), cut);
    key(&mut h, egui::Key::Z, ctrl);
    assert_eq!(text(&h), src);
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);

    // Alt and a click: one more; there again: one less. A plain click: one.
    focus_editor(&mut h, 0);
    h.step();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let (cw, rh) = h.ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    let click = |h: &mut Harness<'static, App>, line: f32, col: f32, m: egui::Modifiers| {
        let pos = egui::pos2(r.left() + col * cw, r.top() + 4.0 + (line + 0.5) * rh);
        h.input_mut().events.push(egui::Event::ModifiersChanged(m));
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.step();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: m });
            h.step();
        }
        h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.step();
    };
    click(&mut h, 1.0, 5.0, alt);
    click(&mut h, 3.0, 6.0, alt);
    assert_eq!(n(&h), Some(3));
    assert!(h.state().rt[&id].ed.block.is_none());
    type_text(&mut h, "_");
    assert_eq!(text(&h), "_select o.id, o.total\nfrom _orders o\nwhere o.id > 5\n  and _o.total > 1;\n");
    shot(&mut h, "carets-click");
    click(&mut h, 1.0, 6.0, alt);
    assert_eq!(n(&h), Some(2));
    click(&mut h, 2.0, 0.0, egui::Modifiers::NONE);
    assert_eq!(n(&h), None);
    type_text(&mut h, "-");
    assert_eq!(text(&h), "_select o.id, o.total\nfrom _orders o\n-where o.id > 5\n  and _o.total > 1;\n");

    // On all of them; a command of the editor's own: one caret again.
    focus_editor(&mut h, 9);
    key(&mut h, egui::Key::J, ctrl | alt | egui::Modifiers::SHIFT);
    assert_eq!(n(&h), Some(4));
    key(&mut h, egui::Key::D, ctrl);
    h.step();
    assert_eq!(n(&h), None);
}

/// The carets in a script of thousands of lines: quick to type at.
#[test]
fn many_carets_in_a_big_script() {
    let src: String = (0..6000).map(|i| format!("select id, name from t{i} where id = {i};\n")).collect();
    let (mut h, _g) = harness("carets-big", &src, false);
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, 8);
    key(&mut h, egui::Key::J, egui::Modifiers::COMMAND | egui::Modifiers::ALT | egui::Modifiers::SHIFT);
    assert_eq!(h.state().rt[&id].ed.carets(), Some(5000));
    type_text(&mut h, "k");
    assert!(h.state().tab().text.starts_with("select k, name from t0 where k = 0;"));
    for _ in 0..3 {
        h.step();
    }
    let t0 = std::time::Instant::now();
    for _ in 0..5 {
        h.step();
    }
    assert!(t0.elapsed().as_secs_f32() < 5.0, "a frame with them: {:?}", t0.elapsed() / 5);
}

#[test]
fn wheel_scrolls_while_selecting() {
    let script: String = (1..=120).map(|i| format!("select {i} as n;\n")).collect();
    let (mut h, _g) = harness("wheel-sel", &script, false);
    focus_editor(&mut h, 0);
    let id = h.state().tab().id.clone();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    let p = egui::pos2(r.left() + 40.0, r.top() + 12.0);
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    // A small move makes it a drag; then the wheel, the pointer still.
    h.input_mut().events.push(egui::Event::PointerMoved(p + egui::vec2(0.0, 30.0)));
    h.step();
    for _ in 0..4 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -300.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    for _ in 0..20 {
        h.step();
    }
    let (a, b) = h.state().rt[&id].ed.cursor.unwrap();
    let text = h.state().tab().text.clone();
    let line = |x: usize| text[..x].matches('\n').count();
    assert!(line(a.max(b)) > 40, "the selection reached line {}", line(a.max(b)));
    assert_eq!(line(a.min(b)), 0);
    h.input_mut().events.push(egui::Event::PointerButton { pos: p + egui::vec2(0.0, 30.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
}

#[test]
fn block_rectangle_cut() {
    let (mut h, _g) = harness("block-rect", "select id,\n       note,\n       total\n  from orders;\n", false);
    focus_editor(&mut h, 0);
    let id = h.state().tab().id.clone();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let (cw, rh) = h.ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    let at = |line: f32, col: f32| egui::pos2(r.left() + col * cw, r.top() + 4.0 + (line + 0.5) * rh);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.input_mut().events.push(egui::Event::PointerMoved(at(0.0, 0.0)));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: at(0.0, 0.0), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::ALT });
    h.step();
    for (l, c) in [(0.5, 3.0), (1.5, 6.0), (2.0, 7.0)] {
        h.input_mut().events.push(egui::Event::PointerMoved(at(l, c)));
        h.step();
    }
    shot(&mut h, "block-rect");
    h.input_mut().events.push(egui::Event::PointerButton { pos: at(2.0, 7.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::ALT });
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    h.step();
    h.input_mut().events.push(egui::Event::Cut);
    h.step();
    h.step();
    assert_eq!(h.state().tab().text, "id,\nnote,\ntotal\n  from orders;\n");
}

pub const DEEP: &str = "begin\n  for a in 1..2 loop\n    for b in 1..2 loop\n      if a > b then\n        for c in (select x\n                    from (select y as x\n                            from (select z as y\n                                    from t\n                                   where z in (select q\n                                                 from u\n                                                where q > 0))))\n        loop\n          if c.x > 0 then\n            null;\n          end if;\n        end loop;\n      end if;\n    end loop;\n  end loop;\nend;\n";

/// Columns of the sheet's colour between two bands' colours, `rows` tall
/// or more (a hairline gap), in the picture's rect `area` (points).
fn band_seams(img: &image::RgbaImage, k: f32, area: egui::Rect, rows: usize) -> Vec<(u32, usize)> {
    let bg = *img.get_pixel((area.right() * k) as u32 - 2, (area.bottom() * k) as u32 - 2);
    let band = |p: &image::Rgba<u8>| *p != bg && p.0[..3].iter().max().unwrap() < &140 && p.0[..3].iter().max().unwrap() - p.0[..3].iter().min().unwrap() < 40 && p.0[..3].iter().map(|&v| v as u32).sum::<u32>() > 150;
    let mut hits = std::collections::HashMap::<u32, usize>::new();
    for y in (area.top() * k) as u32..(area.bottom() * k) as u32 {
        for x in (area.left() * k) as u32 + 1..(area.right() * k) as u32 - 1 {
            if *img.get_pixel(x, y) == bg && band(img.get_pixel(x - 1, y)) && band(img.get_pixel(x + 1, y)) {
                *hits.entry(x).or_default() += 1;
            }
        }
    }
    let mut v: Vec<(u32, usize)> = hits.into_iter().filter(|&(_, n)| n >= rows).collect();
    v.sort_unstable();
    v
}

#[test]
fn deep_bands_have_no_gaps_at_any_scale() {
    for k in [1.0f32, 1.25, 1.5] {
        let (mut h, _g) = harness_at("deep", DEEP, false, k);
        let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
        h.state_mut().conns.list.push(ora);
        h.state_mut().tab_mut().conn = Some("ora".into());
        h.state_mut().ask = None;
        settle(&mut h);
        h.state_mut().ask = None;
        for _ in 0..3 {
            h.step();
        }
        shot(&mut h, &format!("deep-bands-{k}"));
        let id = h.state().tab().id.clone();
        let r = h.state().rt[&id].ed.text_rect.unwrap();
        let img = h.render().unwrap();
        let area = egui::Rect::from_min_max(r.min, egui::pos2(r.left() + 420.0, r.top() + 320.0));
        let seams = band_seams(&img, k, area, 12);
        assert!(seams.is_empty(), "scale {k}: gaps between bands at {seams:?}");
    }
}

/// Ctrl+click on a node of the tree (the label left-most of that name).
fn ctrl_click_tree(h: &mut Harness<'static, App>, name: &str) {
    let p = h.get_all_by_label(name).map(|n| n.rect().center()).min_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    let p = egui::pos2(p.x as f32, p.y as f32);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::COMMAND });
        h.step();
    }
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
}

#[test]
fn table_designer_beside_on_ctrl_click() {
    let (mut h, _g) = harness("designer", SCRIPT, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    for p in [vec![], vec!["tables".to_string()]] {
        h.state_mut().open_nodes.insert(("lite".into(), p));
        settle(&mut h);
    }
    ctrl_click_tree(&mut h, "orders");
    settle(&mut h);
    // Beside the first tab, the designer with the table's columns.
    let titles: Vec<String> = h.state().ws().tabs.iter().map(|t| t.title.clone()).collect();
    assert_eq!(titles[1], "▦ orders", "{titles:?}");
    assert_eq!(h.state().ws().active, 1);
    let id = h.state().tab().id.clone();
    let cols = |h: &Harness<'static, App>| match h.state().rt[&id].design.as_ref().map(|d| &d.loaded) {
        Some(crate::design_ui::Loaded::Table(te)) => te.rows.iter().map(|r| r.col.name.clone()).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    assert_eq!(cols(&h), ["id", "customer_id", "total", "note"]);
    shot(&mut h, "designer-table");
    // A column added by hand: its ALTER, applied.
    h.get_by_label_contains("Колонка").click();
    h.step();
    if let Some(crate::design_ui::Loaded::Table(te)) = h.state_mut().rt.get_mut(&id).unwrap().design.as_mut().map(|d| &mut d.loaded) {
        te.rows.last_mut().unwrap().col.name = "shipped".into();
    }
    settle(&mut h);
    let script = h.state().rt[&id].design.as_ref().unwrap().script();
    assert_eq!(script, "ALTER TABLE orders ADD COLUMN shipped INTEGER;\n");
    shot(&mut h, "designer-table-changed");
    h.get_by_label_contains("Применить").click();
    for _ in 0..50 {
        settle(&mut h);
        if cols(&h).len() == 5 && !h.state().rt[&id].design.as_ref().unwrap().busy {
            break;
        }
    }
    assert_eq!(cols(&h), ["id", "customer_id", "total", "note", "shipped"]);
    assert!(h.state().rt[&id].design.as_ref().unwrap().script().is_empty());
    // Its code a switch away.
    h.get_by_label_contains("Код").click();
    settle(&mut h);
    assert!(h.state().tab().text.contains("CREATE TABLE orders") || h.state().tab().text.contains("create table orders"), "{}", h.state().tab().text);
    assert!(h.state().tab().text.contains("shipped"), "{}", h.state().tab().text);
    shot(&mut h, "designer-table-code");
    // Ctrl+click on it again: that tab, not a new one.
    h.state_mut().ws_mut().active = 0;
    ctrl_click_tree(&mut h, "orders");
    settle(&mut h);
    assert_eq!(h.state().ws().tabs.len(), 3);
    assert_eq!(h.state().ws().active, 1);
    // Another kind of object: its code, in a tab beside.
    h.state_mut().open_nodes.insert(("lite".into(), vec!["views".into()]));
    settle(&mut h);
    ctrl_click_tree(&mut h, "big_orders");
    settle(&mut h);
    assert_eq!(h.state().ws().active, 2);
    assert_eq!(h.state().tab().title, "big_orders");
    assert!(h.state().tab().object.is_none());
    assert!(h.state().tab().text.to_lowercase().contains("create view big_orders"), "{}", h.state().tab().text);
}

#[test]
fn oracle_job_in_a_tab() {
    let Ok(v) = std::env::var("ZAPROS_TEST_ORA") else { return };
    let p: Vec<String> = v.split(':').map(String::from).collect();
    let (mut h, _g) = harness("orajob", "", false);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: p[0].clone(), port: p[1].parse().unwrap(), database: p[2].clone(), user: p[3].clone(), save_password: true, ..Default::default() };
    crate::secrets::set("ora", &p[4]).unwrap();
    h.state_mut().conns.list.push(ora);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "ora", None);
    settle(&mut h);
    let owner = p[3].to_uppercase();
    // (One left over from a run before goes first.)
    if let Some(l) = h.state().live.get("ora") {
        l.meta.send(crate::db::Req::Apply { key: "none".into(), stmts: vec!["BEGIN DBMS_SCHEDULER.DROP_JOB('ZAPROS_TEST_JOB'); EXCEPTION WHEN OTHERS THEN NULL; END;".into()] });
    }
    // A new job, in a tab beside.
    h.state_mut().new_job("ora", vec![owner.clone(), "jobs".into()]);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    fn job<'a>(h: &'a mut Harness<'static, App>, id: &str) -> &'a mut crate::design_ui::JobEdit {
        match h.state_mut().rt.get_mut(id).and_then(|r| r.design.as_mut()).map(|d| &mut d.loaded) {
            Some(crate::design_ui::Loaded::Job(je)) => je,
            _ => panic!("no job designer"),
        }
    }
    job(&mut h, &id).cur.name = "ZAPROS_TEST_JOB".into();
    job(&mut h, &id).cur.enabled = false;
    settle(&mut h);
    shot(&mut h, "job-new");
    let wait = |h: &mut Harness<'static, App>| {
        for _ in 0..100 {
            settle(h);
            let d = h.state().rt[&id].design.as_ref().unwrap();
            if !d.busy && matches!(&d.loaded, crate::design_ui::Loaded::Job(je) if je.orig.is_some()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    h.get_by_label_contains("Применить").click();
    wait(&mut h);
    let d = h.state().rt[&id].design.as_ref().unwrap();
    assert!(matches!(d.status, Some(Ok(_))), "{:?}", d.status);
    assert_eq!(h.state().tab().title, "⏱ ZAPROS_TEST_JOB");
    assert_eq!(h.state().tab().object.as_ref().unwrap().path, vec![owner.clone(), "jobs".into(), "ZAPROS_TEST_JOB".into()]);
    assert_eq!(job(&mut h, &id).orig.as_ref().unwrap().schedule, "FREQ=DAILY;BYHOUR=3;BYMINUTE=0;BYSECOND=0");
    // Weekly on Monday and Friday at 09:30, by the designer.
    {
        let je = job(&mut h, &id);
        let p = je.plan.as_mut().unwrap();
        p.freq = crate::sched::Freq::Weekly;
        p.days = [true, false, false, false, true, false, false];
        p.hours = vec![9];
        p.minutes = vec![30];
        je.cur.schedule = p.oracle();
    }
    settle(&mut h);
    shot(&mut h, "job-weekly");
    let sql = h.state().rt[&id].design.as_ref().unwrap().script();
    assert!(sql.contains("'repeat_interval', 'FREQ=WEEKLY;BYDAY=MON,FRI;BYHOUR=9;BYMINUTE=30;BYSECOND=0')"), "{sql}");
    h.get_by_label_contains("Применить").click();
    for _ in 0..100 {
        settle(&mut h);
        if job(&mut h, &id).orig.as_ref().unwrap().schedule.starts_with("FREQ=WEEKLY") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = format!("{:?}", h.state().rt[&id].design.as_ref().unwrap().status);
    assert_eq!(job(&mut h, &id).orig.as_ref().unwrap().schedule, "FREQ=WEEKLY;BYDAY=MON,FRI;BYHOUR=9;BYMINUTE=30;BYSECOND=0", "{status}");
    // Its code a switch away.
    h.get_by_label("{ } Код").click();
    settle(&mut h);
    assert!(h.state().tab().text.to_uppercase().contains("DBMS_SCHEDULER.CREATE_JOB"), "{}", h.state().tab().text);
    shot(&mut h, "job-code");
    if let Some(l) = h.state().live.get("ora") {
        l.meta.send(crate::db::Req::Apply { key: "none".into(), stmts: vec!["BEGIN DBMS_SCHEDULER.DROP_JOB('ZAPROS_TEST_JOB'); END;".into()] });
    }
    settle(&mut h);
}

#[test]
fn schemes_and_backdrop_gradient() {
    let (mut h, _g) = harness("look", SCRIPT, false);
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 5usize));
    settle(&mut h);
    shot(&mut h, "look-settings");
    h.state_mut().settings_open = false;
    for (id, grad) in [("dracula", Some(0usize)), ("win11-light", None), ("ubuntu", Some(4)), ("nord", Some(2))] {
        {
            let s = &mut h.state_mut().settings;
            s.scheme = id.into();
            let sc = crate::themes::find(id).unwrap();
            if sc.dark { s.dark = sc.palette() } else { s.light = sc.palette() }
            s.backdrop = grad.map_or_else(crate::themes::Backdrop::default, crate::themes::preset);
        }
        settle(&mut h);
        assert_eq!(h.ctx.global_style().visuals.panel_fill, egui::Color32::from_rgb(crate::themes::find(id).unwrap().bg[0], crate::themes::find(id).unwrap().bg[1], crate::themes::find(id).unwrap().bg[2]));
        shot(&mut h, &format!("look-{id}"));
        // The gradient shows round the sheet: the top left differs from the bottom left.
        let img = h.render().unwrap();
        let (a, b) = (*img.get_pixel(3, 790), *img.get_pixel(1276, 3));
        assert_eq!(a != b, grad.is_some(), "{id}: {a:?} {b:?}");
    }
}

/// Ctrl+click at a line / column of the editor.
fn ctrl_click_text(h: &mut Harness<'static, App>, line: usize, col: usize) {
    let id = h.state().tab().id.clone();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let (cw, rh) = h.ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    let p = egui::pos2(r.left() + (col as f32 + 0.5) * cw, r.top() + 4.0 + (line as f32 + 0.5) * rh);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::COMMAND });
        h.step();
    }
}

#[test]
fn ctrl_click_in_the_code() {
    let src = "select o.total, c.name\n  from orders o\n  join customers c on c.id = o.customer_id;\n";
    let (mut h, _g) = harness("follow", src, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    focus_editor(&mut h, 0);
    // The alias `c` in `c.name` → `customers` picked.
    ctrl_click_text(&mut h, 0, 16);
    h.step();
    shot(&mut h, "follow-alias");
    let id = h.state().tab().id.clone();
    let cur = h.state().rt[&id].ed.cursor.unwrap();
    let (a, b) = (cur.0.min(cur.1), cur.0.max(cur.1));
    assert_eq!(&src[a..b], "customers");
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    settle(&mut h);
    // The table's name → its designer in a tab beside.
    ctrl_click_text(&mut h, 1, 9);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    settle(&mut h);
    assert_eq!(h.state().tab().title, "▦ orders");
    assert!(h.state().tab().object.is_some());
    // A name the database doesn't have: said so.
    h.state_mut().ws_mut().active = 0;
    h.state_mut().tab_mut().text = "select nosuch(1);\n".into();
    settle(&mut h);
    ctrl_click_text(&mut h, 0, 8);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    settle(&mut h);
    assert!(h.state().toast.as_ref().is_some_and(|(m, _)| m.contains("nosuch")), "{:?}", h.state().toast);
}

#[test]
fn at_sign_starts_a_directive() {
    let src = "-- @set x = 1\n    \nselect @x;\n";
    let (mut h, _g) = harness("at-directive", src, false);
    settle(&mut h);
    // "@" on the empty (indented) line: "-- @" there.
    focus_editor(&mut h, src.find("\nselect").unwrap());
    for c in ["@", "p", "r", "i", "n", "t", " ", "x"] {
        h.input_mut().events.push(egui::Event::Text(c.into()));
        h.step();
    }
    settle(&mut h);
    assert_eq!(h.state().tab().text, "-- @set x = 1\n    -- @print x\nselect @x;\n");
    // Inside a line it's itself.
    let at = h.state().tab().text.find("@x;").unwrap();
    focus_editor(&mut h, at);
    h.input_mut().events.push(egui::Event::Text("@".into()));
    h.step();
    settle(&mut h);
    assert!(h.state().tab().text.ends_with("select @@x;\n"), "{:?}", h.state().tab().text);
}

#[test]
fn ctrl_click_goes_to_a_scripts_function() {
    let src = "-- @fun part(t)\n-- @return t + '_1'\n-- @end fun\nselect * from &{part('t')};\n";
    let (mut h, _g) = harness("follow-fun", src, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    focus_editor(&mut h, src.len() - 1);
    // The call in the SQL → the @fun's name picked.
    ctrl_click_text(&mut h, 3, 17);
    h.step();
    let id = h.state().tab().id.clone();
    let cur = h.state().rt[&id].ed.cursor.unwrap();
    let (a, b) = (cur.0.min(cur.1), cur.0.max(cur.1));
    assert_eq!((a, &src[a..b]), (8, "part"));
}

#[test]
fn ctrl_click_opens_a_function() {
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let (mut h, _g) = harness("follow-pg", "select vip(1);\n", true);
    h.state_mut().ws_mut().conn = Some("pg".into());
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    focus_editor(&mut h, 0);
    ctrl_click_text(&mut h, 0, 8);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    for _ in 0..20 {
        settle(&mut h);
        if h.state().ws().tabs.len() > 2 {
            break;
        }
    }
    assert_eq!(h.state().tab().title, "vip");
    assert!(h.state().tab().text.to_lowercase().contains("function public.vip"), "{}", h.state().tab().text);
    shot(&mut h, "follow-function");
}

#[test]
fn icon_packs_in_the_tree_and_toolbar() {
    let (mut h, _g) = harness("icons", SCRIPT, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    for p in [vec![], vec!["tables".to_string()], vec!["tables".into(), "orders".into()], vec!["views".into()], vec!["indexes".into()], vec!["triggers".into()]] {
        h.state_mut().open_nodes.insert(("lite".into(), p));
        settle(&mut h);
    }
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 5usize));
    settle(&mut h);
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(300.0, 300.0)));
    h.step();
    for _ in 0..4 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    settle(&mut h);
    shot(&mut h, "icons-settings");
    h.state_mut().settings_open = false;
    for (id, ..) in crate::icons_data::PACKS {
        h.state_mut().settings.icons = id.to_string();
        settle(&mut h);
        shot(&mut h, &format!("icons-{id}"));
    }
    // No line at the side panel's edge under the pointer: the edge looks
    // the same with the pointer there as without.
    let x = h.state().session.side_width;
    let row = |img: &image::RgbaImage| (x as u32 - 6..x as u32 + 6).map(|px| *img.get_pixel(px, 600)).collect::<Vec<_>>();
    let before = row(&h.render().unwrap());
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(x, 400.0)));
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "edge-hover");
    assert_eq!(row(&h.render().unwrap()), before, "a line at the panel's edge");
    // The symbols as before.
    h.state_mut().settings.icons.clear();
    settle(&mut h);
    shot(&mut h, "icons-none");
}

#[test]
fn keywords_take_the_case_while_typing() {
    let (mut h, _g) = harness("autocase", "", false);
    focus_editor(&mut h, 0);
    type_text(&mut h, "select id, if from orders o where o.from in (1) ");
    // Keywords up; names, x.word and the like as typed.
    assert_eq!(h.state().tab().text, "SELECT id, if FROM orders o WHERE o.from IN (1) ");
    // Off: as typed.
    h.state_mut().settings.format.case_while_typing = false;
    h.state_mut().tab_mut().text.clear();
    focus_editor(&mut h, 0);
    type_text(&mut h, "select 1 ");
    assert_eq!(h.state().tab().text, "select 1 ");
    // The style page.
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 3usize));
    h.state_mut().settings.format.river = false;
    h.state_mut().settings.format.leading_commas = false;
    h.state_mut().settings.format.indent = 4;
    settle(&mut h);
    shot(&mut h, "code-style");
}

#[test]
fn fonts_for_each_place() {
    let (mut h, _g) = harness("fonts", SCRIPT, false);
    assert!(crate::fonts::families().iter().any(|f| f.1), "monospaced families found");
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    {
        let f = &mut h.state_mut().settings.fonts;
        f.ui = "DejaVu Serif".into();
        f.ui_size = 14.0;
        f.code = "Liberation Mono".into();
        f.table = "DejaVu Sans".into();
        f.table_size = 13.0;
        f.code_spacing = 4.0;
    }
    settle(&mut h);
    shot(&mut h, "fonts-applied");
    assert_eq!(h.ctx.global_style().text_styles[&egui::TextStyle::Body].size, 14.0);
    // A code font without the interface's shapes (as a Nerd Font may be):
    // they come from the fallbacks, never an empty square.
    h.state_mut().settings.fonts.code = "JetBrainsMono Nerd Font Mono".into();
    h.state_mut().settings.fonts.ui = String::new();
    settle(&mut h);
    for fam in [egui::FontFamily::Proportional, egui::FontFamily::Monospace, egui::FontFamily::Name("bold".into()), egui::FontFamily::Name("table".into())] {
        // (A char no font has comes out as the replacement square: a shape
        // drawn differently from that is really there.)
        let uv = |h: &Harness<'static, App>, c: char| {
            let g = h.ctx.fonts_mut(|f| f.layout_no_wrap(c.to_string(), egui::FontId::new(13.0, fam.clone()), egui::Color32::WHITE));
            g.rows[0].glyphs[0].uv_rect
        };
        let missing = uv(&h, '\u{10FFFD}');
        for ch in ['▦', '↵', '●', '▸', 'ж'] {
            assert_ne!(uv(&h, ch), missing, "{ch} in {fam:?} is the empty square");
        }
    }
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 5usize));
    settle(&mut h);
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(300.0, 300.0)));
    h.step();
    for _ in 0..7 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    settle(&mut h);
    shot(&mut h, "fonts-settings");
}

#[test]
fn stopwatch_by_the_spinner() {
    assert_eq!(crate::app::stopwatch(Duration::from_millis(3_450)), "0:03.4");
    assert_eq!(crate::app::stopwatch(Duration::from_millis(725_000)), "12:05.0");
    assert_eq!(crate::app::stopwatch(Duration::from_secs(3_723)), "1:02:03");
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let (mut h, _g) = harness("watch", "select pg_sleep(2);\n", true);
    h.state_mut().ws_mut().conn = Some("pg".into());
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    for _ in 0..40 {
        h.step();
        std::thread::sleep(Duration::from_millis(30));
    }
    // On the toolbar and on the tab.
    let n = h.query_all_by_label_contains("0:01.").count() + h.query_all_by_label_contains("0:00.").count();
    assert_eq!(n, 2, "stopwatches running");
    shot(&mut h, "stopwatch");
    settle(&mut h);
}

#[test]
fn markdown_menu_and_new_marks() {
    let (mut h, _g) = harness("mdmenu", "", false);
    h.state_mut().tab_mut().text = "-- %% [markdown]\n-- ## Plan\n-- - [ ] first\n-- - [x] second\n--\n-- ~~old~~ and **new**\n--\n-- | name | rows |\n-- | --- | --- |\n-- | orders | 3000 |\n-- %%\nselect 1;\n".into();
    let d = crate::sql::Dialect::Sqlite;
    h.state_mut().tab_mut().set_notebook(true, d);
    settle(&mut h);
    shot(&mut h, "md-marks");
    // Editing: a right click on the text, the menu.
    let cell = h.state().tab().notebook.as_ref().unwrap().cells.iter().find(|c| c.kind == crate::config::CellKind::Markdown).map(|c| c.id.clone());
    let cell = cell.expect("a Markdown cell");
    let id = h.state().tab().id.clone();
    h.state_mut().rt.entry(id).or_default().md_edit.insert(cell.clone());
    settle(&mut h);
    let r = h.ctx.read_response(egui::Id::new(("md", &cell))).expect("the text being edited").rect;
    click_at(&mut h, r.left_top() + egui::vec2(40.0, 10.0), egui::PointerButton::Secondary);
    settle(&mut h);
    shot(&mut h, "md-menu");
    assert!(h.query_by_label("Таблица").is_some() && h.query_by_label("Чек-лист").is_some());
}

/// Started on a session whose first frame draws bold Markdown, a table's
/// cells, keywords in bold: every font family is there from the start.
#[test]
fn starts_on_a_notebook_with_bold_markdown() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = dir("start-bold");
    unsafe {
        std::env::set_var("ZAPROS_CONFIG", d.join("config"));
        std::env::set_var("ZAPROS_DATA", d.join("data"));
        std::env::set_var("ZAPROS_NO_KEYRING", "1");
    }
    let nb = config::Notebook {
        on: true,
        cells: vec![
            config::Cell { id: "m".into(), kind: config::CellKind::Markdown, text: "# Report\n**bold** and *italic*\n\n| a | b |\n| --- | --- |\n| **x** | 1 |".into(), ..Default::default() },
            config::Cell { id: "s".into(), kind: config::CellKind::Sql, text: "select 1".into(), ..Default::default() },
        ],
    };
    let session = Session { workspaces: vec![Workspace { name: "w".into(), tabs: vec![Tab { title: "nb".into(), notebook: Some(nb), ..Default::default() }], ..Default::default() }], ..Default::default() };
    config::save(&d.join("data/session.json"), &session).unwrap();
    let mut h = Harness::builder().with_size([1280.0, 800.0]).wgpu().build_eframe(|cc| App::new(cc));
    for _ in 0..5 {
        h.step();
    }
    assert!(h.state().tab().is_notebook());
}

#[test]
fn hints_with_the_word_as_typed_first() {
    let (mut h, _g) = harness("typed-first", "", false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    h.state_mut().settings.hints_typed_first = true;
    h.state_mut().settings.format.case_while_typing = false;
    focus_editor(&mut h, 0);
    // "o" opens hints (orders…); Enter: a new line, the word as typed.
    type_text(&mut h, "select * from o");
    settle(&mut h);
    let id = h.state().tab().id.clone();
    assert!(h.state().rt[&id].ed.popup.is_some(), "hints open");
    shot(&mut h, "typed-first");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(h.state().tab().text, "select * from o\n");
    assert!(h.state().rt[&id].ed.popup.is_none());
    // ↓ then Enter: the hint.
    type_text(&mut h, "from ord");
    settle(&mut h);
    key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(h.state().tab().text, "select * from o\nfrom orders");
    // Off: Enter takes the first hint, as before.
    h.state_mut().settings.hints_typed_first = false;
    type_text(&mut h, " join cust");
    settle(&mut h);
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_eq!(h.state().tab().text, "select * from o\nfrom orders join customers");
    // The panel's icons centred on it, past its button at the corner.
    let w = h.state().session.side_width;
    let from = h.get_by_label("Скрыть боковую панель").rect().right() + 4.0;
    let first = h.get_by_label("Подключения и объекты баз").rect();
    let last = h.get_by_label("Клавиши и о программе").rect();
    let (l, r) = (first.left() as f32, last.right() as f32);
    assert!(((l - from) - (w - 6.0 - r)).abs() < 3.0, "centred: {l} … {r} in {from} … {w}");
}

#[test]
fn notebook_cells_dragged_formatted_copied_timed() {
    let (mut h, _g) = harness("nbdrag", "-- %%\nselect 1 as a\n-- %%\nselect 2 as b\n-- %%\nselect 3 as c\n", false);
    h.state_mut().tab_mut().set_notebook(true, crate::sql::Dialect::Sqlite);
    settle(&mut h);
    let texts = |h: &Harness<'static, App>| h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.text.clone()).collect::<Vec<_>>();
    assert_eq!(texts(&h), ["select 1 as a", "select 2 as b", "select 3 as c"]);
    // The first cell's grip dragged below the last cell.
    let grips: Vec<egui::Rect> = h.query_all_by_label("⠿").map(|n| { let r = n.rect(); egui::Rect::from_min_max(egui::pos2(r.min.x as f32, r.min.y as f32), egui::pos2(r.max.x as f32, r.max.y as f32)) }).collect();
    assert_eq!(grips.len(), 3);
    let from = grips[0].center();
    let to = grips[2].center() + egui::vec2(0.0, 80.0);
    h.input_mut().events.push(egui::Event::PointerMoved(from));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for k in 1..=10 {
        h.input_mut().events.push(egui::Event::PointerMoved(from + (to - from) * (k as f32 / 10.0)));
        h.step();
    }
    shot(&mut h, "nb-dragging");
    // Carried: folded to its header and first line meanwhile.
    assert!(h.query_by_label("select 1 as a").is_some(), "the dragged cell folded");
    assert!(h.query_by_label("select 2 as b").is_none(), "the others not");
    h.input_mut().events.push(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
    h.step();
    assert_eq!(texts(&h), ["select 2 as b", "select 3 as c", "select 1 as a"]);
    // The top bar's format: every SQL cell.
    {
        let nb = h.state_mut().tab_mut().notebook.as_mut().unwrap();
        nb.cells[0].text = "select x, y from t where x=1".into();
        nb.cells[1].text = "select z from u".into();
    }
    h.state_mut().format_all_cells();
    let t = texts(&h);
    assert!(t[0].starts_with("SELECT x\n") && t[1].starts_with("SELECT z\n"), "{t:?}");
    // A run: its time stays after it.
    focus_editor(&mut h, 0);
    h.get_all_by_label_contains("Выполнить").next().unwrap().click();
    settle(&mut h);
    let ran = h.state().rt.iter().any(|(_, r)| r.last_run.is_some());
    assert!(ran, "the last run's time kept");
    shot(&mut h, "nb-timed");
}

#[test]
fn workspace_tabs_dragged_and_own_title_bar() {
    let (mut h, _g) = harness("wsdrag", SCRIPT, false);
    let names = |h: &Harness<'static, App>| h.state().session.workspaces.iter().map(|w| w.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&h), ["Отчёты", "Миграции", "Прод"]);
    let at = |h: &Harness<'static, App>, n: &str| {
        let r = h.get_by_label(n).rect();
        egui::pos2(((r.min.x + r.max.x) / 2.0) as f32, ((r.min.y + r.max.y) / 2.0) as f32)
    };
    let from = at(&h, "Отчёты");
    let to = at(&h, "Прод") + egui::vec2(20.0, 0.0);
    h.input_mut().events.push(egui::Event::PointerMoved(from));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for k in 1..=12 {
        h.input_mut().events.push(egui::Event::PointerMoved(from + (to - from) * (k as f32 / 12.0)));
        h.step();
    }
    shot(&mut h, "ws-dragging");
    h.input_mut().events.push(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
    assert_eq!(names(&h), ["Миграции", "Прод", "Отчёты"]);
    assert_eq!(h.state().ws().name, "Отчёты", "the dragged one stays the chosen one");
    // The window's own title bar: its buttons at the row's end.
    h.state_mut().settings.system_titlebar = false;
    h.state_mut().settings.win_style = crate::titlebar::Style::Macos;
    settle(&mut h);
    assert!(h.query_by_label("Закрыть").is_some() || h.query_all_by_label_contains("Закрыть").count() > 0);
    shot(&mut h, "own-titlebar");
    // Windows 11's: the button is its ground — as far from the top as from
    // the right edge.
    h.state_mut().settings.win_style = crate::titlebar::Style::Win11;
    settle(&mut h);
    let c = h.get_by_label("Закрыть").rect();
    assert!((c.min.y - 6.0).abs() < 0.6 && (1280.0 - c.max.x - 6.0).abs() < 0.6, "{c:?}");
    let p = egui::pos2(((c.min.x + c.max.x) / 2.0) as f32, ((c.min.y + c.max.y) / 2.0) as f32);
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "own-titlebar-win11");
    // The side panel's icons: their squares 6 from the top, 6 from the card.
    let i = h.get_by_label("Настройки").rect();
    assert!((i.min.y - 6.0).abs() < 0.6 && (38.0 - i.max.y - 6.0).abs() < 0.6, "{i:?}");
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), 5usize));
    settle(&mut h);
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(300.0, 300.0)));
    h.step();
    for _ in 0..4 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    settle(&mut h);
    shot(&mut h, "titlebar-settings");
}

#[test]
fn find_and_replace_across_tabs() {
    let (mut h, _g) = harness("find", "select total from orders where total > 1;\n", false);
    h.state_mut().session.workspaces[1].tabs[0].text = "select total from t;\n".into();
    settle(&mut h);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND);
    assert!(h.state().find.open);
    type_text(&mut h, "total");
    settle(&mut h);
    shot(&mut h, "find-bar");
    let id = h.state().tab().id.clone();
    assert_eq!(h.state().rt[&id].ed.marks.len(), 2, "both lit");
    // Every tab: three; the one in another workspace shown on Enter.
    h.state_mut().find.scope = crate::search::Scope::All;
    settle(&mut h);
    assert_eq!(crate::search::hits(h.state()).len(), 3);
    let hs = crate::search::hits(h.state());
    crate::search::go(h.state_mut(), &hs[2]);
    settle(&mut h);
    assert_eq!(h.state().session.active, 1);
    shot(&mut h, "find-all");
    // Replace all of them.
    h.state_mut().find.replace = "amount".into();
    h.state_mut().find.show_replace = true;
    settle(&mut h);
    h.get_by_label_contains("Заменить все").click();
    settle(&mut h);
    assert_eq!(h.state().session.workspaces[0].tabs[0].text, "select amount from orders where amount > 1;\n");
    assert_eq!(h.state().session.workspaces[1].tabs[0].text, "select amount from t;\n");
}

#[test]
fn database_code_and_tree_search() {
    let (mut h, _g) = harness("dbsearch", "select 1;\n", false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    // The tree: objects by name, the whole database.
    h.state_mut().tree_filter = "order".into();
    for _ in 0..60 {
        settle(&mut h);
        if matches!(h.state().tree_search.hits.get("lite"), Some(Some(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let names: Vec<String> = match h.state().tree_search.hits.get("lite") {
        Some(Some(Ok(v))) => v.iter().map(|f| f.name.clone()).collect(),
        other => panic!("{other:?}"),
    };
    assert!(names.contains(&"orders".to_string()) && names.contains(&"big_orders".to_string()) && names.contains(&"orders_customer".to_string()), "{names:?}");
    shot(&mut h, "tree-search");
    h.state_mut().tree_filter.clear();
    // The code of the database's objects: the view holding "total > 100".
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND);
    h.state_mut().find.scope = crate::search::Scope::Database;
    type_text(&mut h, "total >");
    for _ in 0..60 {
        settle(&mut h);
        if matches!(h.state().find.db_hits, Some(_)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let hits = h.state().find.db_hits.clone().unwrap().unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].name, "big_orders");
    assert!(hits[0].lines[0].1.contains("total > 100"));
    settle(&mut h);
    shot(&mut h, "db-search");
}

#[test]
fn notebook_labels_and_filter() {
    let (mut h, _g) = harness("nblabels", "-- %%\nselect 1 as a\n-- %%\nselect 2 as b\n-- %%\nselect 3 as c\n", false);
    h.state_mut().tab_mut().set_notebook(true, crate::sql::Dialect::Sqlite);
    settle(&mut h);
    {
        let nb = h.state_mut().tab_mut().notebook.as_mut().unwrap();
        assert!(nb.cells.iter().all(|c| !c.created.is_empty()), "made with a time");
        nb.cells[0].labels = vec![0];
        nb.cells[2].labels = vec![0, 3];
        nb.cells[1].collapsed = true;
    }
    let id = h.state().tab().id.clone();
    settle(&mut h);
    shot(&mut h, "nb-labels");
    let shown = |h: &Harness<'static, App>| h.query_all_by_label("⠿").count();
    assert_eq!(shown(&h), 3);
    // By label: two shown.
    h.state_mut().rt.get_mut(&id).unwrap().nb_labels = vec![0];
    settle(&mut h);
    assert_eq!(shown(&h), 2);
    // By text: the folded one opens.
    h.state_mut().rt.get_mut(&id).unwrap().nb_labels.clear();
    h.state_mut().rt.get_mut(&id).unwrap().nb_query = "2 as".into();
    settle(&mut h);
    assert_eq!(shown(&h), 1);
    assert!(h.query_by_label_contains("⋯").is_none(), "shown open");
    shot(&mut h, "nb-filter");
    // Left out: label 0 → only the middle cell.
    {
        let rt = h.state_mut().rt.get_mut(&id).unwrap();
        rt.nb_query.clear();
        rt.nb_exclude = vec![0];
    }
    settle(&mut h);
    assert_eq!(shown(&h), 1);
    // All of the wanted labels: 0 and 3 → the last one alone.
    {
        let rt = h.state_mut().rt.get_mut(&id).unwrap();
        rt.nb_exclude.clear();
        rt.nb_labels = vec![0, 3];
        rt.nb_all = true;
    }
    settle(&mut h);
    assert_eq!(shown(&h), 1);
    // Made today: all; before last year: none.
    {
        let rt = h.state_mut().rt.get_mut(&id).unwrap();
        rt.nb_labels.clear();
        rt.nb_date = 1;
    }
    settle(&mut h);
    assert_eq!(shown(&h), 3);
    {
        let rt = h.state_mut().rt.get_mut(&id).unwrap();
        rt.nb_date = 4;
        rt.nb_to = "2020-01-01".into();
    }
    settle(&mut h);
    assert_eq!(shown(&h), 0);
    h.state_mut().rt.get_mut(&id).unwrap().nb_date = 0;
    settle(&mut h);
    // A cell's labels: a click on them, the menu (named as set).
    h.state_mut().settings.labels[0].name = "Срочно".into();
    h.state_mut().settings.labels[0].color = [10, 200, 120];
    settle(&mut h);
    h.get_all_by_label("labels").next().unwrap().click();
    settle(&mut h);
    assert!(h.query_by_label("Срочно").is_some(), "the menu, the label renamed");
    shot(&mut h, "nb-label-menu");
}

#[test]
fn schema_filter_in_the_tree() {
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let (mut h, _g) = harness("schemas", "select 1;\n", true);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    h.state_mut().open_nodes.insert(("pg".into(), vec![]));
    settle(&mut h);
    assert!(h.query_by_label("information_schema").is_some());
    // Only public: the rest hidden.
    h.state_mut().session.schema_filters.insert("pg".into(), crate::config::SchemaFilter { only: true, names: vec!["public".into()] });
    settle(&mut h);
    assert!(h.query_by_label("information_schema").is_none() && h.query_by_label("pg_catalog").is_none());
    assert!(h.query_by_label("public").is_some());
    // Hiding: just that one gone.
    h.state_mut().session.schema_filters.insert("pg".into(), crate::config::SchemaFilter { only: false, names: vec!["pg_catalog".into()] });
    settle(&mut h);
    assert!(h.query_by_label("information_schema").is_some() && h.query_by_label("pg_catalog").is_none());
    // The popup.
    h.get_by_label("Какие схемы / базы показывать").click();
    settle(&mut h);
    shot(&mut h, "schema-filter");
}

/// At any scale the window's own buttons stand as far from the top as
/// from the side, and the side panel's icons as far from the card below as
/// from the top — in screen pixels.
#[test]
fn margins_even_at_every_scale() {
    for z in [1.0f32, 1.2, 1.25, 1.5] {
        let (mut h, _g) = harness("margins", SCRIPT, false);
        h.state_mut().settings.ui_scale = z;
        h.state_mut().settings.system_titlebar = false;
        h.state_mut().settings.win_style = crate::titlebar::Style::Win11;
        settle(&mut h);
        let c = h.get_by_label("Закрыть").rect();
        let p = egui::pos2(((c.min.x + c.max.x) / 2.0) as f32, ((c.min.y + c.max.y) / 2.0) as f32);
        h.input_mut().events.push(egui::Event::PointerMoved(p));
        for _ in 0..3 {
            h.step();
        }
        let img = h.render().unwrap();
        let (w, _) = img.dimensions();
        let px = |x: u32, y: u32| img.get_pixel(x, y).0;
        // The red of the close button lit.
        let red: Vec<(u32, u32)> = (0..90).flat_map(|y| (w - 140..w).map(move |x| (x, y))).filter(|&(x, y)| { let p = px(x, y); p[0] > 150 && p[1] < 80 && p[2] < 60 }).collect();
        let top = red.iter().map(|p| p.1).min().unwrap();
        let right = w - 1 - red.iter().map(|p| p.0).max().unwrap();
        assert_eq!(top, right, "scale {z}: the close button {top} from the top, {right} from the side");
        // The side panel's chosen icon (blue-ish) and the card under it.
        let bg = px(2, 2);
        let k = z;
        let card = (((36.0 * k) as u32)..200).find(|&y| px((140.0 * k) as u32, y) != bg).unwrap();
        let ys: Vec<u32> = (0..card).filter(|&y| (0..(280.0 * k) as u32).any(|x| { let p = px(x, y); p[2] as i32 > p[0] as i32 + 15 })).collect();
        let (above, below) = (*ys.first().unwrap(), card - 1 - ys.last().unwrap());
        assert_eq!(above, below, "scale {z}: the icons {above} under the top, {below} over the card");
    }
}

#[test]
fn label_dots_unfold_under_the_pointer() {
    let (mut h, _g) = harness("chips", "-- %%\nselect 1\n", false);
    h.state_mut().tab_mut().set_notebook(true, crate::sql::Dialect::Sqlite);
    settle(&mut h);
    shot(&mut h, "chips-folded");
    // The stack: right of the filter field, left of the filter button.
    let fb = h.query_all_by_label_contains("фильтр блоков").next().map(|n| n.rect());
    let p = match fb {
        Some(r) => egui::pos2(r.max.x as f32 + 20.0, ((r.min.y + r.max.y) / 2.0) as f32),
        None => egui::pos2(1200.0, 124.0),
    };
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "chips-open");
}

#[test]
fn empty_cells_stay_apart() {
    let (mut h, _g) = harness("twins", "-- %%\nselect 1\n", false);
    h.state_mut().tab_mut().set_notebook(true, crate::sql::Dialect::Sqlite);
    settle(&mut h);
    // Two empty Markdown cells, then the notebook off and on again.
    for _ in 0..2 {
        h.get_by_label("+ Markdown").click();
        settle(&mut h);
    }
    h.state_mut().toggle_notebook();
    settle(&mut h);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let cells = |h: &Harness<'static, App>| h.state().tab().notebook.as_ref().unwrap().cells.clone();
    let c = cells(&h);
    let ids: std::collections::HashSet<_> = c.iter().map(|c| c.id.clone()).collect();
    assert_eq!(ids.len(), c.len(), "an id each: {:?}", c.iter().map(|c| (&c.id, c.kind)).collect::<Vec<_>>());
    // A label and a kind on one: the other untouched.
    let empty: Vec<usize> = c.iter().enumerate().filter(|(_, c)| c.text.is_empty()).map(|(i, _)| i).collect();
    assert_eq!(empty.len(), 2);
    h.state_mut().tab_mut().notebook.as_mut().unwrap().cells[empty[0]].labels = vec![1];
    h.state_mut().tab_mut().notebook.as_mut().unwrap().cells[empty[0]].kind = crate::config::CellKind::Sql;
    settle(&mut h);
    let c = cells(&h);
    assert!(c[empty[1]].labels.is_empty() && c[empty[1]].kind == crate::config::CellKind::Markdown);
    // Twins from before the fix: told apart.
    let mut nb = crate::config::Notebook { on: true, cells: vec![c[0].clone(), c[0].clone()] };
    assert!(nb.fix_ids());
    assert_ne!(nb.cells[0].id, nb.cells[1].id);
}

#[test]
fn errors_in_plain_words() {
    let script = "select totl, name\n  from orders o\n  join customers c on c.id = o.customer_id";
    let (mut h, _g) = harness("errors", script, false);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let rt = h.state().rt.get(&h.state().tab().id).unwrap();
    let l = rt.log.iter().find(|l| l.err.is_some()).expect("an error line");
    // A guess from the tables of the statement (with its alias: two
    // tables), the name underlined.
    assert_eq!(l.text, "Нет такого поля «totl» — может быть, «o.total»?");
    let (r, tip) = rt.server_err.clone().unwrap();
    assert_eq!(&script[r.clone()], "totl");
    assert!(tip.contains("total"), "{tip}");
    assert!(l.err.as_ref().unwrap().raw.contains("no such column"));
    // The whole log unfolds.
    let _ = h.get_by_label_contains("SQLITE_ERROR");
    h.get_by_label("Весь лог…").click();
    settle(&mut h);
    let _ = h.get_by_label_contains("no such column: totl");
    shot(&mut h, "errors");
}

#[test]
fn aliases_coloured() {
    let script = "select o.id, c.name as who, count(*) n, sum(o.total) over (partition by o.customer_id) as running\n  from orders o\n  join customers c on c.id = o.customer_id\n group by o.id, who\n order by n desc";
    let (mut h, _g) = harness("aliases", script, false);
    settle(&mut h);
    let st = h.state();
    let pal = st.settings.dark.clone();
    let spans = crate::sql::embed::classify(script, crate::sql::Dialect::Sqlite, false);
    let class_of = |s: &str, nth: usize| {
        let at = script.match_indices(s).nth(nth).unwrap().0;
        spans.iter().find(|x| x.range.start == at).map(|x| x.class)
    };
    use crate::sql::embed::Class;
    assert_eq!(class_of("o.id", 0), Some(Class::TableAlias));
    assert_eq!(class_of("who", 0), Some(Class::ColumnAlias));
    assert_eq!(class_of("who", 1), Some(Class::ColumnAlias));
    assert_eq!(class_of("n,", 0), Some(Class::ColumnAlias));
    assert_eq!(class_of("n desc", 0), Some(Class::ColumnAlias));
    assert_ne!(pal.table_alias, pal.column_alias);
    shot(&mut h, "aliases");
}

#[test]
fn selection_keeps_text_colours_rounded() {
    let script = "select o.id, sum(o.total) as total\n  from orders o\n where o.total > (select avg(total)\n                    from orders)\n group by o.id";
    let (mut h, _g) = harness("selection", script, false);
    focus_editor(&mut h, 0);
    let id = h.state().tab().id.clone();
    let a = script.find("sum").unwrap();
    let b = script.find("avg").unwrap();
    h.state_mut().rt.get_mut(&id).unwrap().ed.select = Some((a, b));
    for _ in 0..4 {
        h.step();
    }
    let img = h.render().unwrap();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    if let Some(dir) = std::env::var_os("ZAPROS_SHOT_DIR") {
        let crop = image::imageops::crop_imm(&img, r.left() as u32, r.top() as u32, 460, 110).to_image();
        let big = image::imageops::resize(&crop, 460 * 3, 110 * 3, image::imageops::FilterType::Nearest);
        big.save(PathBuf::from(dir).join("selection.png")).unwrap();
    }
    // "from" (line 2) is selected: still drawn in the keyword colour.
    let kw = h.state().settings.dark.keyword;
    let line_h = 19.0;
    let row = egui::Rect::from_min_size(egui::pos2(r.left(), r.top() + line_h), egui::vec2(120.0, line_h + 4.0));
    let mut hits = 0;
    for y in row.top() as u32..row.bottom() as u32 {
        for x in row.left() as u32..row.right() as u32 {
            let p = img.get_pixel(x, y);
            let d = (p[0] as i32 - kw[0] as i32).abs() + (p[1] as i32 - kw[1] as i32).abs() + (p[2] as i32 - kw[2] as i32).abs();
            if d < 50 {
                hits += 1;
            }
        }
    }
    assert!(hits > 15, "the selected keyword lost its colour ({hits} px)");
}

#[test]
fn notebook_cells_stop_and_explain_themselves() {
    let text = "-- %%\nselect count(*) from orders where total > 100;\n-- %%\nwith recursive n(x) as (select 1 union all select x + 1 from n) select count(*) from n;\n";
    let (mut h, _g) = harness("nb-buttons", text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    // The toolbar's run / script / stop / plan stay with the plain text.
    assert!(h.query_by_label("⏩ Скрипт").is_none() && h.query_by_label("⏩").is_none());
    let plans = h.get_all_by_label_contains("План").count();
    assert_eq!(plans, 2, "a plan button per SQL cell");
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let key = |i: usize| crate::app::App::cell_key(&tab, &cells[i]);
    // The first cell's plan.
    h.get_all_by_label_contains("План").next().unwrap().click();
    settle(&mut h);
    let rt = &h.state().rt[&key(0)];
    assert!(rt.results.first().is_some_and(|v| v.sql.starts_with("EXPLAIN QUERY PLAN")), "{:?}", rt.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    // The second runs forever: its own stop button ends it.
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, Some(cells[1].clone()));
    for _ in 0..20 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().rt[&key(1)].run.is_some());
    // (The results' own stop, for rows loading, is there too: disabled.)
    h.get_all_by_label("Стоп").find(|n| !format!("{n:?}").contains("disabled: true")).unwrap().click();
    settle(&mut h);
    let rt = &h.state().rt[&key(1)];
    assert!(rt.run.is_none() && rt.last_run.is_some_and(|l| l.1), "{:?}", rt.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    assert!(rt.log.iter().any(|l| l.text == "Запрос отменён"), "{:?}", rt.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    shot(&mut h, "notebook-buttons");
}

#[test]
fn bands_cross_blank_lines_rounded() {
    let script = "select o.id\n     , (select max(total)\n\n          from orders x\n\n         where x.customer_id = o.customer_id) as top\n  from orders o\n\n where o.total > 10";
    let (mut h, _g) = harness("bands-blank", script, false);
    focus_editor(&mut h, 0);
    for _ in 0..4 {
        h.step();
    }
    let id = h.state().tab().id.clone();
    assert!(!h.state().rt[&id].ed.blank_bands.is_empty());
    let img = h.render().unwrap();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    if let Some(dir) = std::env::var_os("ZAPROS_SHOT_DIR") {
        let crop = image::imageops::crop_imm(&img, r.left() as u32 - 4, r.top() as u32, 460, 180).to_image();
        image::imageops::resize(&crop, 460 * 3, 180 * 3, image::imageops::FilterType::Nearest).save(PathBuf::from(dir).join("bands-blank.png")).unwrap();
    }
}

#[test]
fn ctrl_click_opens_help() {
    let script = "select coalesce(note, 'нет') || ' / ' || name, count(*) over (partition by c.id)\n  from orders o\n  left join customers c on c.id = o.customer_id\n group by c.id";
    let (mut h, _g) = harness("help", script, false);
    focus_editor(&mut h, 0);
    // A function.
    ctrl_click_text(&mut h, 0, 9);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    settle(&mut h);
    let (i, _) = h.state().help.expect("help for coalesce");
    assert_eq!(crate::sql::help::entries()[i].names[0], "coalesce");
    let _ = h.get_by_label_contains("coalesce — функция");
    let _ = h.get_by_label_contains("Первое значение");
    shot(&mut h, "help-coalesce");
    // An operator.
    h.state_mut().help = None;
    let col = script[..script.find("||").unwrap()].chars().count();
    ctrl_click_text(&mut h, 0, col);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    settle(&mut h);
    let (i, _) = h.state().help.expect("help for ||");
    assert_eq!(crate::sql::help::entries()[i].names[0], "||");
    // A keyword: LEFT (JOIN), not left(s, n).
    h.state_mut().help = None;
    ctrl_click_text(&mut h, 2, 3);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    settle(&mut h);
    let (i, _) = h.state().help.expect("help for LEFT");
    assert_eq!(crate::sql::help::entries()[i].kind, 'k');
    // A table still opens as before (no help).
    h.state_mut().help = None;
    ctrl_click_text(&mut h, 1, 8);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    settle(&mut h);
    assert!(h.state().help.is_none());
}

/// The README's picture (docs/screenshot.png): `cargo test --release
/// readme_picture -- --ignored`.
#[test]
#[ignore]
fn readme_picture() {
    let script = "-- Best customers this year\nselect c.name, count(o.id) as orders, sum(o.total) total,\n       case when sum(o.total) > 5000 then 'vip' else 'regular' end as kind\n  from customers c\n  join orders o on o.customer_id = c.id\n where c.active = 1\n group by c.name\n order by total desc;\n\nselect * from big_orders where note = 'gift';\n";
    let (mut h, _g) = harness("readme", script, false);
    crate::i18n::set_ru(false);
    {
        let st = h.state_mut();
        st.settings.russian = Some(false);
        for (w, (name, tab)) in st.session.workspaces.iter_mut().zip([("Reports", "Customers"), ("Migrations", "v42"), ("Production", "hotfix")]) {
            w.name = name.into();
            w.tabs[0].title = tab.into();
        }
        st.session.workspaces[0].tabs[1].title = "Draft".into();
    }
    focus_editor(&mut h, 30);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    h.state_mut().open_nodes.insert(("lite".into(), vec!["tables".into()]));
    settle(&mut h);
    h.state_mut().open_nodes.insert(("lite".into(), vec!["tables".into(), "orders".into()]));
    settle(&mut h);
    let img = h.render().expect("render");
    img.save(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/screenshot.png")).unwrap();
}

#[test]
fn result_as_a_chart() {
    let script = "select date('2026-01-01', '+' || (id % 30) || ' days') as day, count(*) as orders, round(sum(total) / 100) as hundreds\n  from orders\n group by 1\n order by 1;\n";
    let (mut h, _g) = harness("chart", script, false);
    focus_editor(&mut h, 10);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    assert_eq!(h.state().rt[&id].results[0].table.rows.len(), 30);
    h.get_by_label("📈 График").click();
    for _ in 0..4 {
        h.step();
    }
    let v = &h.state().rt[&id].results[0];
    assert!(v.chart.on);
    // The date along X, both numbers over it.
    assert_eq!((v.chart.x, v.chart.ys.iter().copied().collect::<Vec<_>>()), (0, vec![1, 2]));
    let img = h.render().unwrap();
    // Lines in the two series' colours (blue and green) in the lower half.
    let near = |c: egui::Color32| img.enumerate_pixels().filter(|(_, y, p)| *y > 560 && (p[0] as i32 - c.r() as i32).abs() < 30 && (p[1] as i32 - c.g() as i32).abs() < 30 && (p[2] as i32 - c.b() as i32).abs() < 30).count();
    assert!(near(crate::chart::color(0)) > 200, "{}", near(crate::chart::color(0)));
    assert!(near(crate::chart::color(1)) > 200, "{}", near(crate::chart::color(1)));
    shot(&mut h, "chart-lines");
    // Bars; one column hidden by its chip.
    h.get_by_label("Столбцы").click();
    h.get_by_label("● orders").click();
    for _ in 0..4 {
        h.step();
    }
    let v = &h.state().rt[&id].results[0];
    assert_eq!((v.chart.kind, v.chart.ys.len()), (crate::chart::Kind::Bars, 1));
    shot(&mut h, "chart-bars");
    // Back to the table.
    h.get_by_label("▦ Таблица").click();
    h.step();
    assert!(!h.state().rt[&id].results[0].chart.on);
}

#[test]
fn notebook_cells_show_how_they_ran() {
    use crate::app::Flag;
    let text = "-- %%\nselect count(*) from orders;\n-- %%\nselect totl from orders;\n-- %%\nupdate orders set note = 'x' where 1 = 0;\n-- %%\nwith recursive n(x) as (select 1 union all select x + 1 from n) select count(*) from n;\n";
    let (mut h, _g) = harness("nb-flags", text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let key = |i: usize| crate::app::App::cell_key(&tab, &cells[i]);
    let ctx = h.ctx.clone();
    for c in &cells[..3] {
        h.state_mut().run_cells(&ctx, Some(c.clone()));
        settle(&mut h);
    }
    // The last one runs on: blue while it does.
    h.state_mut().run_cells(&ctx, Some(cells[3].clone()));
    for _ in 0..10 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let flag = |h: &Harness<'static, App>, i: usize| h.state().rt.get(&key(i)).and_then(|r| r.flag.as_ref()).map(|f| f.kind);
    assert_eq!(flag(&h, 3), Some(Flag::Running));
    assert_eq!([flag(&h, 0), flag(&h, 1), flag(&h, 2)], [Some(Flag::Ok), Some(Flag::Error), Some(Flag::Warn)]);
    // (Folded: all four in sight.)
    for c in h.state_mut().tab_mut().notebook.as_mut().unwrap().cells.iter_mut() {
        c.collapsed = true;
    }
    h.step();
    h.step();
    shot(&mut h, "notebook-flags");
    let img = h.render().unwrap();
    // The headers tinted: green, red, yellow and blue all there.
    let has = |c: egui::Color32| img.pixels().filter(|p| (p[0] as i32 - c.r() as i32 * 85 / 100).abs() < 16 && (p[1] as i32 - c.g() as i32 * 85 / 100).abs() < 16 && (p[2] as i32 - c.b() as i32 * 85 / 100).abs() < 16).count();
    for c in [crate::ui::GREEN, crate::ui::RED, crate::notebook_ui::YELLOW, crate::ui::BLUE] {
        assert!(has(c) > 40, "{c:?}: {}", has(c));
    }
    h.get_all_by_label("Стоп").find(|n| !format!("{n:?}").contains("disabled: true")).unwrap().click();
    settle(&mut h);
    // Stopped: a warning.
    assert_eq!(flag(&h, 3), Some(Flag::Warn));
    // The focused cell keeps its colour; the others fade some time after.
    for i in 0..3 {
        if let Some(f) = h.state_mut().rt.get_mut(&key(i)).and_then(|r| r.flag.as_mut()) {
            f.quiet = Some(std::time::Instant::now() - Duration::from_secs(30));
        }
    }
    h.step();
    h.step();
    assert_eq!(h.state().rt[&key(3)].flag.as_ref().map(|f| f.kind), Some(Flag::Warn), "focused: stays");
    assert!((0..3).all(|i| flag(&h, i).is_none()));
}

#[test]
fn notebook_header_sticks_while_scrolled() {
    let long: String = (0..70).map(|i| format!("select {i} as n{i};\n")).collect();
    let text = format!("-- %%\n{long}-- %%\nselect 1;\n");
    let (mut h, _g) = harness("nb-sticky", &text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let top_of = |h: &Harness<'static, App>, label: &str| h.get_all_by_label(label).map(|n| n.rect().min.y as f32).fold(f32::MAX, f32::min);
    let natural = top_of(&h, "[1]");
    // Scrolled down a good way into the first cell: its header stays on top.
    let over = egui::pos2(700.0, 400.0);
    h.input_mut().events.push(egui::Event::PointerMoved(over));
    for _ in 0..6 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -120.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    for _ in 0..30 {
        h.step();
    }
    let id = h.state().tab().id.clone();
    let cell0 = h.state().tab().notebook.as_ref().unwrap().cells[0].id.clone();
    let stuck = top_of(&h, "[1]");
    assert!((stuck - natural).abs() < 30.0, "header at {stuck}, was {natural}");
    shot(&mut h, "notebook-sticky");
    // Its buttons still work there: Run.
    h.get_all_by_label_contains("Выполнить").filter(|n| !format!("{n:?}").contains("Выполнить все")).min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    settle(&mut h);
    let key = crate::app::App::cell_key(&id, &cell0);
    assert!(h.state().rt.get(&key).is_some_and(|r| !r.results.is_empty()), "the stuck header's Run ran the first cell");
    shot(&mut h, "notebook-sticky-flag");
}

#[test]
fn hung_run_ended_by_force() {
    let Ok(pg) = std::env::var("ZAPROS_TEST_PG") else { return };
    let (mut h, _g) = harness("force", "select pg_sleep(60);\n", true);
    h.state_mut().ws_mut().conn = Some("pg".into());
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    for _ in 0..30 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let id = h.state().tab().id.clone();
    let pid = h.state().live["pg"].common().worker.server_id().expect("backend pid");
    // A stop the server "didn't answer": asked long ago, still running.
    h.state_mut().rt.get_mut(&id).unwrap().run.as_mut().unwrap().stop_asked = Some(std::time::Instant::now() - Duration::from_secs(10));
    h.step();
    shot(&mut h, "force-button");
    h.get_all_by_label_contains("Прервать").next().expect("the Kill button").click();
    for _ in 0..100 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let rt = &h.state().rt[&id];
    assert!(rt.run.is_none());
    assert!(rt.log.iter().any(|l| l.text.starts_with("Запрос прерван принудительно")), "{:?}", rt.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    assert!(h.state().toast.as_ref().is_some_and(|t| t.0.contains("завершена на сервере")), "{:?}", h.state().toast);
    // The backend's gone from the server.
    let p: Vec<&str> = pg.split(':').collect();
    let spec = crate::db::Spec { kind: crate::db::Kind::Postgres, host: p[0].into(), port: p[1].parse().unwrap(), database: p[2].into(), user: p[3].into(), tls: crate::db::Tls::Disable, ..Default::default() };
    let mut s = crate::db::open(&spec, p[4]).unwrap();
    let left = s.run_limit(&format!("select count(*) from pg_stat_activity where pid = {pid}"), 10, &mut |_| {}).unwrap();
    match left {
        crate::db::Outcome::Rows(t) => assert_eq!(t.rows[0][0].as_deref(), Some("0")),
        o => panic!("{o:?}"),
    }
    // The new session works.
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    for _ in 0..10 {
        h.step();
    }
    h.state_mut().cancel();
    settle(&mut h);
}

/// A second window of the app on the same data (the first one's harness
/// set where that is).
fn second_window() -> Harness<'static, App> {
    let mut h = Harness::builder().with_size([1280.0, 800.0]).with_step_dt(1.0 / 60.0).wgpu().build_eframe(|cc| {
        let mut app = App::new(cc);
        app.settings.russian = Some(true);
        app.settings.theme = crate::config::ThemePref::Dark;
        app
    });
    settle(&mut h);
    h
}

#[test]
fn windows_share_their_tabs() {
    let (mut a, _g) = harness("sync-ui", "select 1;\n", false);
    let mut b = second_window();
    let id = a.state().tab().id.clone();
    assert_eq!(b.state().tab().id, id);
    // Typed in the first: the second gets the text, read-only, with a note.
    focus_editor(&mut a, 9);
    type_text(&mut a, " -- from A");
    a.state_mut().save_session();
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(15));
        b.step();
    }
    assert_eq!(b.state().tab().text, "select 1; -- from A\n");
    assert!(b.state().tab_held_elsewhere());
    assert!(b.query_by_label_contains("правят в другом окне").is_some());
    // Typing there changes nothing.
    focus_editor(&mut b, 0);
    type_text(&mut b, "zz");
    assert_eq!(b.state().tab().text, "select 1; -- from A\n");
    shot(&mut b, "sync-held");
    // "Edit here": the second takes over; the first turns read-only.
    b.get_by_label("Править здесь").click();
    b.step();
    b.step();
    assert!(!b.state().tab_held_elsewhere());
    std::thread::sleep(Duration::from_millis(15));
    a.step();
    a.step();
    assert!(a.state().tab_held_elsewhere());
    focus_editor(&mut b, 0);
    type_text(&mut b, "/* B */ ");
    b.state_mut().save_session();
    std::thread::sleep(Duration::from_millis(15));
    a.step();
    assert_eq!(a.state().tab().text, "/* B */ select 1; -- from A\n");
    // A tab made in one shows up in the other.
    a.state_mut().new_tab(Some("new one".into()), "select 2;".into(), None);
    a.state_mut().save_session();
    std::thread::sleep(Duration::from_millis(15));
    b.step();
    assert!(b.state().ws().tabs.iter().any(|t| t.title == "new one" && t.text == "select 2;"));
    // Each window stays on its own tab.
    assert_eq!(b.state().tab().id, id);
}

#[test]
fn table_designer_indexes() {
    let (mut h, _g) = harness("designer-ix", SCRIPT, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    for p in [vec![], vec!["tables".to_string()]] {
        h.state_mut().open_nodes.insert(("lite".into(), p));
        settle(&mut h);
    }
    ctrl_click_tree(&mut h, "orders");
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let indexes = |h: &Harness<'static, App>| match h.state().rt[&id].design.as_ref().map(|d| &d.loaded) {
        Some(crate::design_ui::Loaded::Table(te)) => te.indexes.iter().filter(|r| !r.dropped).map(|r| (r.idx.name.clone(), r.idx.cols.clone())).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    // The file's index is there.
    assert_eq!(indexes(&h), [("orders_customer".to_string(), "customer_id".to_string())]);
    // One added (its columns from the menu of the table's), the other renamed.
    h.get_by_label_contains("➕ Индекс").click();
    h.step();
    if let Some(crate::design_ui::Loaded::Table(te)) = h.state_mut().rt.get_mut(&id).unwrap().design.as_mut().map(|d| &mut d.loaded) {
        let new = te.indexes.last_mut().unwrap();
        new.idx.cols = "total DESC".into();
        new.idx.filter = "note IS NOT NULL".into();
        te.indexes[0].idx.name = "orders_by_customer".into();
    }
    settle(&mut h);
    let script = h.state().rt[&id].design.as_ref().unwrap().script();
    assert_eq!(script, "DROP INDEX orders_customer;\nCREATE INDEX orders_by_customer ON orders (customer_id);\nCREATE INDEX orders_ix2 ON orders (total DESC) WHERE note IS NOT NULL;\n");
    shot(&mut h, "designer-indexes");
    h.get_by_label_contains("Применить").click();
    for _ in 0..50 {
        settle(&mut h);
        if indexes(&h).len() == 2 && !h.state().rt[&id].design.as_ref().unwrap().busy && h.state().rt[&id].design.as_ref().unwrap().script().is_empty() {
            break;
        }
    }
    let mut got = indexes(&h);
    got.sort();
    assert_eq!(got, [("orders_by_customer".to_string(), "customer_id".to_string()), ("orders_ix2".to_string(), "total DESC".to_string())]);
}

#[test]
fn notebook_wheel_scrolls_while_selecting() {
    let long: String = (1..=80).map(|i| format!("select {i} as n;\n")).collect();
    let text = format!("-- %%\nselect 0;\n-- %%\n{long}-- %%\nselect 99;\n");
    let (mut h, _g) = harness("nb-wheel-sel", &text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let cell = h.state().tab().notebook.as_ref().unwrap().cells[1].id.clone();
    // A cell below with results: its table's scroll mustn't take the wheel.
    let last = h.state().tab().notebook.as_ref().unwrap().cells[2].id.clone();
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, Some(last));
    settle(&mut h);
    let key = crate::app::App::cell_key(&tab, &cell);
    let r = h.state().rt[&key].ed.text_rect.unwrap();
    let p = egui::pos2(r.left() + 40.0, r.top() + 12.0);
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(p + egui::vec2(0.0, 30.0)));
    h.step();
    for _ in 0..6 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -200.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    for _ in 0..20 {
        h.step();
    }
    let (a, b) = h.state().rt[&key].ed.cursor.unwrap();
    let text = h.state().tab().notebook.as_ref().unwrap().cells[1].text.clone();
    let line = |x: usize| text[..x.min(text.len())].matches('\n').count();
    shot(&mut h, "nb-wheel-sel");
    assert!(line(a.max(b)) > 25, "the selection reached line {}", line(a.max(b)));
    h.input_mut().events.push(egui::Event::PointerButton { pos: p + egui::vec2(0.0, 30.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.step();
}

#[test]
fn notebook_last_cell_scrolls_to_the_top() {
    let text = "-- %%\nselect 1;\n-- %%\nselect 2;\n-- %%\nselect 3;\n";
    let (mut h, _g) = harness("nb-tail", text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let top_of = |h: &Harness<'static, App>, label: &str| h.get_all_by_label(label).map(|n| n.rect().min.y as f32).fold(f32::MAX, f32::min);
    let first = top_of(&h, "[1]");
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(700.0, 400.0)));
    for _ in 0..30 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -200.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    for _ in 0..30 {
        h.step();
    }
    let last = top_of(&h, "[3]");
    shot(&mut h, "nb-tail");
    assert!((last - first).abs() < 40.0, "the last cell's header at {last}, the first's was at {first}");
}

#[test]
fn notebook_panel_goes_to_cells() {
    let mut text = String::from("-- %% [markdown]\n-- # Обзор\n-- Что тут.\n-- ## Детали\n");
    for i in 1..=8 {
        text += &format!("-- %%\n-- выборка {i}\nselect {i} as n,\n  {i} * 2 as m,\n  'строка' as s,\n  {i} + 1 as k,\n  {i} - 1 as j;\n");
    }
    let (mut h, _g) = harness("nb-panel", &text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    assert!(h.query_by_label("→ Обзор").is_none(), "no panel by itself");
    // Ctrl+Shift+O: the cells' panel.
    key(&mut h, egui::Key::O, egui::Modifiers::CTRL | egui::Modifiers::SHIFT);
    settle(&mut h);
    assert!(h.state().session.nb_outline && h.state().session.outline);
    let tab = h.state().tab().id.clone();
    for want in ["→ Обзор", "→ Детали", "→ выборка 1", "→ выборка 8"] {
        assert!(h.query_by_label(want).is_some(), "{want} in the panel");
    }
    let top_of = |h: &Harness<'static, App>, label: &str| h.get_all_by_label(label).map(|n| n.rect().min.y as f32).fold(f32::MAX, f32::min);
    let first = top_of(&h, "[1]");
    h.get_by_label("→ выборка 7").click();
    for _ in 0..40 {
        h.step();
    }
    shot(&mut h, "nb-panel");
    let seventh = top_of(&h, "[8]");
    assert!((seventh - first).abs() < 40.0, "the 7th SQL cell at {seventh}, the top at {first}");
    let rt = &h.state().rt[&tab];
    let id = h.state().tab().notebook.as_ref().unwrap().cells[7].id.clone();
    assert_eq!(rt.nb_seen.as_deref(), Some(id.as_str()));
    assert_eq!(rt.cell_focus.as_deref(), Some(id.as_str()));
}

#[test]
fn code_styles_picked_and_saved() {
    let (mut h, _g) = harness("code-styles", SCRIPT, false);
    let s = &mut h.state_mut().settings;
    // A scheme that leaves the code alone.
    s.scheme_code = false;
    let before = s.dark.clone();
    let mono = crate::themes::find("monokai").unwrap();
    s.scheme = mono.id.into();
    let presets = crate::themes::code_presets();
    let owl = presets.iter().find(|p| p.name == "Night Owl").unwrap();
    assert!(owl.dark && !crate::themes::same_colours(&before, &owl.palette));
    // Picked in the settings: the colours, the bold / italic kept.
    h.state_mut().settings.dark.bold_keywords = false;
    h.state_mut().settings_open = true;
    h.run();
    h.get_by_label("Подсветка").click();
    h.run();
    h.get_by_label("Night Owl").click();
    h.run();
    let s = &h.state().settings;
    assert!(crate::themes::same_colours(&s.dark, &owl.palette) && !s.dark.bold_keywords, "Night Owl's colours, bold kept off");
    assert_eq!(s.scheme, "monokai");
    // Changed a bit and saved as one's own.
    h.state_mut().settings.dark.keyword = [1, 2, 3];
    h.run();
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new(("code-style-name", true)), "Мой".to_string()));
    h.run();
    h.get_by_label("Сохранить как свой стиль").scroll_to_me();
    h.run();
    h.get_by_label("Сохранить как свой стиль").click();
    h.run();
    let own = h.state().settings.code_styles.clone();
    assert_eq!(own.len(), 1);
    assert!(own[0].dark && own[0].name == "Мой" && own[0].palette.keyword == [1, 2, 3]);
    // Another style, then one's own back.
    h.get_by_label("Kanagawa").scroll_to_me();
    h.run();
    h.get_by_label("Kanagawa").click();
    h.run();
    assert_ne!(h.state().settings.dark.keyword, [1, 2, 3]);
    h.get_by_label("Мой").scroll_to_me();
    h.run();
    h.get_by_label("Мой").click();
    h.run();
    shot(&mut h, "code-styles");
    assert_eq!(h.state().settings.dark, own[0].palette);
    // Saved in the settings' file.
    let saved: crate::config::Settings = serde_json::from_str(&std::fs::read_to_string(crate::config::config_dir().join("settings.json")).unwrap()).unwrap();
    assert_eq!(saved.code_styles.len(), 1);
    // A scheme picked with the box on: its palette.
    h.state_mut().settings.scheme_code = true;
    h.state_mut().settings_open = false;
    h.run();
}

/// The tree's row the cursor's on.
fn tree_at(h: &Harness<'static, App>) -> Vec<String> {
    h.state().tree_nav.cursor.clone().map(|(c, p)| std::iter::once(c).chain(p).collect()).unwrap_or_default()
}

#[test]
fn tree_by_keys() {
    let (mut h, _g) = harness("tree-keys", SCRIPT, false);
    let none = egui::Modifiers::NONE;
    // (The connection shut, to start from.)
    h.state_mut().open_nodes.clear();
    h.step();
    // To the tree: its first row, the connection.
    key(&mut h, egui::Key::E, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    assert_eq!(h.state().area, crate::nav::Area::Tree);
    assert_eq!(tree_at(&h), ["lite"]);
    // → connects and opens it; ↓ to its first folder, → opens it.
    key(&mut h, egui::Key::ArrowRight, none);
    settle(&mut h);
    assert!(h.state().open_nodes.contains(&("lite".to_string(), vec![])));
    key(&mut h, egui::Key::ArrowDown, none);
    assert_eq!(tree_at(&h), ["lite", "tables"]);
    key(&mut h, egui::Key::ArrowRight, none);
    settle(&mut h);
    key(&mut h, egui::Key::ArrowRight, none);
    assert_eq!(tree_at(&h), ["lite", "tables", "customers"]);
    // ← to its folder, ← closes it, ↓ the next folder.
    key(&mut h, egui::Key::ArrowLeft, none);
    assert_eq!(tree_at(&h), ["lite", "tables"]);
    key(&mut h, egui::Key::ArrowLeft, none);
    assert!(!h.state().open_nodes.contains(&("lite".to_string(), vec!["tables".to_string()])));
    key(&mut h, egui::Key::ArrowRight, none);
    settle(&mut h);
    key(&mut h, egui::Key::ArrowDown, none);
    key(&mut h, egui::Key::ArrowDown, none);
    assert_eq!(tree_at(&h), ["lite", "tables", "orders"]);
    // Its menu by a key: the first item ready, Enter takes it (first rows).
    let tabs = h.state().ws().tabs.len();
    key(&mut h, egui::Key::F10, egui::Modifiers::SHIFT);
    h.step();
    shot(&mut h, "tree-keys-menu");
    assert!(h.query_by_label("Первые 200 строк").is_some(), "the menu's open");
    key(&mut h, egui::Key::Enter, none);
    settle(&mut h);
    assert_eq!(h.state().ws().tabs.len(), tabs + 1, "a tab with its first rows");
    assert_eq!(h.state().rt[&h.state().tab().id].results.first().map(|r| r.table.rows.len()), Some(200));
    // Letters: the tree's search.
    key(&mut h, egui::Key::E, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    type_text(&mut h, "big");
    assert_eq!(h.state().tree_filter, "big");
    // Esc (out of the search, then) back to the code.
    key(&mut h, egui::Key::Escape, none);
    key(&mut h, egui::Key::Escape, none);
    h.step();
    assert_eq!(h.state().area, crate::nav::Area::Editor);
}

#[test]
fn results_by_keys() {
    let (mut h, _g) = harness("results-keys", SCRIPT, false);
    focus_editor(&mut h, 30);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let none = egui::Modifiers::NONE;
    let tab = h.state().tab().id.clone();
    // F6: the tree, F6 again: the results, their first cell.
    key(&mut h, egui::Key::F6, none);
    assert_eq!(h.state().area, crate::nav::Area::Tree);
    key(&mut h, egui::Key::F6, none);
    assert_eq!(h.state().area, crate::nav::Area::Results);
    h.step();
    let sel = |h: &Harness<'static, App>| h.state().rt[&tab].results[0].sel;
    let v = &h.state().rt[&tab].results[0];
    let (r0, c0) = (v.order[0], v.cols[0]);
    assert_eq!(sel(&h), Some((r0, c0)));
    key(&mut h, egui::Key::ArrowDown, none);
    key(&mut h, egui::Key::ArrowRight, none);
    let v = &h.state().rt[&tab].results[0];
    assert_eq!(sel(&h), Some((v.order[1], v.cols[1])));
    key(&mut h, egui::Key::End, egui::Modifiers::COMMAND);
    key(&mut h, egui::Key::End, none);
    let v = &h.state().rt[&tab].results[0];
    assert_eq!(sel(&h), Some((*v.order.last().unwrap(), *v.cols.last().unwrap())));
    shot(&mut h, "results-keys");
    // Alt+→: the messages.
    key(&mut h, egui::Key::ArrowRight, egui::Modifiers::ALT);
    assert_eq!(h.state().rt[&tab].shown, crate::app::Pane::Messages);
    // Esc: back to the code.
    key(&mut h, egui::Key::Escape, none);
    h.step();
    assert_eq!(h.state().area, crate::nav::Area::Editor);
}

#[test]
fn palette_and_goto_line() {
    let (mut h, _g) = harness("palette", SCRIPT, false);
    focus_editor(&mut h, 0);
    // A workspace by its name.
    key(&mut h, egui::Key::P, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    assert!(h.state().palette.is_some());
    type_text(&mut h, "пространство мигр");
    shot(&mut h, "palette");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert!(h.state().palette.is_none());
    assert_eq!(h.state().session.active, 1);
    // A command by its name: the side panel put away.
    let hidden = h.state().session.side_hidden;
    key(&mut h, egui::Key::F1, egui::Modifiers::NONE);
    type_text(&mut h, "боковую панель");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    assert_ne!(h.state().session.side_hidden, hidden);
    // Esc closes it.
    key(&mut h, egui::Key::F1, egui::Modifiers::NONE);
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    assert!(h.state().palette.is_none());
    // Go to line 4, column 3.
    h.state_mut().session.active = 0;
    h.step();
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::G, egui::Modifiers::COMMAND);
    type_text(&mut h, "4:3");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    h.step();
    let text = h.state().tab().text.clone();
    let at = h.state().rt[&h.state().tab().id].ed.cursor.unwrap().0;
    let line4: usize = text.split('\n').take(3).map(|l| l.len() + 1).sum();
    assert_eq!(at, line4 + 2);
}

#[test]
fn notebook_cells_by_keys() {
    let text = "-- %%\nselect 1;\n-- %%\nselect 2;\n-- %%\nselect 3;\n";
    let (mut h, _g) = harness("nb-keys", text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let ids: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let focus = |h: &Harness<'static, App>| h.state().rt[&tab].cell_focus.clone();
    crate::nav::focus_editor(h.state_mut());
    h.step();
    h.step();
    assert_eq!(focus(&h).as_deref(), Some(ids[0].as_str()));
    key(&mut h, egui::Key::ArrowDown, egui::Modifiers::ALT);
    key(&mut h, egui::Key::ArrowDown, egui::Modifiers::ALT);
    h.step();
    assert_eq!(focus(&h).as_deref(), Some(ids[2].as_str()));
    let ed = egui::Id::new(("cell", &tab, &ids[2]));
    assert!(h.ctx.memory(|m| m.has_focus(ed)), "the third cell's code has the keys");
    key(&mut h, egui::Key::ArrowUp, egui::Modifiers::ALT);
    assert_eq!(focus(&h).as_deref(), Some(ids[1].as_str()));
    // Alt+Enter: a new cell below the second, being typed in.
    key(&mut h, egui::Key::Enter, egui::Modifiers::ALT);
    h.step();
    h.step();
    let cells = &h.state().tab().notebook.as_ref().unwrap().cells;
    assert_eq!(cells.len(), 4);
    assert_eq!(focus(&h).as_deref(), Some(cells[2].id.as_str()));
    type_text(&mut h, "select 42");
    assert_eq!(h.state().tab().notebook.as_ref().unwrap().cells[2].text.to_lowercase(), "select 42");
}

#[test]
fn outline_by_keys() {
    let (mut h, _g) = harness("outline-keys", SCRIPT, false);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::O, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    h.step();
    assert_eq!(h.state().area, crate::nav::Area::Outline);
    key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    shot(&mut h, "outline-keys");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    h.step();
    assert_eq!(h.state().area, crate::nav::Area::Editor);
    // The third statement (the update) starts where the cursor is.
    let text = h.state().tab().text.clone();
    let at = h.state().rt[&h.state().tab().id].ed.cursor.unwrap().0;
    assert!(text[at..].starts_with("update"), "{:?}", &text[at..(at + 20).min(text.len())]);
}

#[test]
fn server_error_lit_red_where_it_is() {
    let text = "select name,\n       totl\n  from customers;\n";
    let (mut h, _g) = harness("err-red", text, false);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let rt = &h.state().rt[&h.state().tab().id];
    let (r, _) = rt.server_err.clone().expect("the server's error");
    assert_eq!(&text[r], "totl");
    // The wrong name red the way a pick is; (the caret's elsewhere).
    focus_editor(&mut h, 0);
    for _ in 0..5 {
        h.step();
    }
    let img = h.render().unwrap();
    shot(&mut h, "err-red");
    // Red in the editor (under "totl").
    let row = |y: u32| (0..img.width()).filter(|&x| {
        let p = img.get_pixel(x, y);
        p[0] as i32 - p[1] as i32 > 50 && p[0] as i32 - p[2] as i32 > 50
    }).count();
    let tops: Vec<u32> = (100..400).filter(|&y| row(y) > 20).collect();
    assert!(!tops.is_empty(), "something red in the editor");
}

#[test]
fn tree_refreshes_in_place_and_is_kept() {
    let (mut h, _g) = harness("tree-keep", SCRIPT, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    for p in [vec![], vec!["tables".to_string()]] {
        h.state_mut().open_nodes.insert(("lite".into(), p));
        settle(&mut h);
    }
    let key = ("lite".to_string(), vec!["tables".to_string()]);
    let names = |h: &Harness<'static, App>| match h.state().tree.get(&key) {
        Some(Node::Ready(v)) => v.iter().map(|o| o.name.clone()).collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    assert_eq!(names(&h), ["customers", "orders"]);
    // A table made from outside; the folder refreshed: the old list stays
    // shown meanwhile, then the new one's in.
    let db = h.state().spec("lite").unwrap().database.clone();
    rusqlite::Connection::open(&db).unwrap().execute_batch("create table zz_new (x int)").unwrap();
    h.state_mut().mark_stale("lite", &[]);
    h.state_mut().request_children("lite", vec!["tables".into()]);
    assert_eq!(names(&h), ["customers", "orders"], "the old list while refreshing");
    settle(&mut h);
    assert_eq!(names(&h), ["customers", "orders", "zz_new"]);
    rusqlite::Connection::open(&db).unwrap().execute_batch("drop table zz_new").unwrap();
    h.state_mut().request_children("lite", vec!["tables".into()]);
    settle(&mut h);
    assert_eq!(names(&h), ["customers", "orders"]);
    // Kept on disk: the next start shows it at once, before connecting.
    h.state_mut().save_session();
    let b = Harness::builder().with_size([1280.0, 800.0]).wgpu().build_eframe(|cc| App::new(cc));
    match b.state().tree.get(&key) {
        Some(Node::Ready(v)) => assert_eq!(v.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(), ["customers", "orders"]),
        _ => panic!("no cached tree"),
    }
}

#[test]
fn export_format_picked() {
    let (mut h, _g) = harness("export-fmt", SCRIPT, false);
    focus_editor(&mut h, 30);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    h.get_all_by_label_contains("Экспорт").next().unwrap().click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().export.is_some());
    shot(&mut h, "export-window");
    let row = h.get_by_label("Формат").rect();
    let combo = egui::pos2(row.left() + 200.0, row.center().y);
    click_at(&mut h, combo, egui::PointerButton::Primary);
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "export-open");
    h.get_all_by_label_contains("JSON").next().expect("JSON in the list").click();
    for _ in 0..3 {
        h.step();
    }
    let f = h.state().export.as_ref().map(|e| e.2.format);
    assert_eq!(f, Some(crate::export::Format::Json));
}

#[test]
fn export_format_picked_in_a_notebook() {
    let (mut h, _g) = harness("export-fmt-nb", "-- %%\nselect 1 as a;\n-- %%\nselect 2 as b;\n", false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, None);
    settle(&mut h);
    h.get_all_by_label_contains("Экспорт").next().unwrap().click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().export.is_some());
    shot(&mut h, "export-nb-window");
    let combo = h.get_all_by_label_contains("Формат").next().map(|n| { let r = n.rect(); egui::pos2(r.max.x as f32 + 150.0, ((r.min.y + r.max.y) / 2.0) as f32) }).unwrap();
    click_at(&mut h, combo, egui::PointerButton::Primary);
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "export-nb-open");
    h.get_all_by_label_contains("JSON").next().expect("JSON in the list").click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().export.as_ref().map(|e| e.2.format), Some(crate::export::Format::Json));
}

#[test]
fn notebook_focused_cell_keeps_its_edges() {
    let cols: String = (0..30).map(|i| format!("{i} as column_number_{i}")).collect::<Vec<_>>().join(", ");
    let text = format!("-- %%\nselect {cols} from orders;\n-- %%\nselect * from orders;\n-- %%\nselect 1;\n");
    let (mut h, _g) = harness("nb-edges", &text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, Some(cells[0].clone()));
    settle(&mut h);
    h.state_mut().rt.entry(tab.clone()).or_default().cell_focus = Some(cells[0].clone());
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "nb-edges");
    h.state_mut().run_cells(&ctx, Some(cells[1].clone()));
    settle(&mut h);
    h.state_mut().rt.entry(tab.clone()).or_default().cell_focus = Some(cells[1].clone());
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(700.0, 200.0)));
    for _ in 0..3 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -150.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    for _ in 0..20 {
        h.step();
    }
    shot(&mut h, "nb-edges-2");
    h.set_size(egui::vec2(820.0, 800.0));
    for _ in 0..10 {
        h.step();
    }
    shot(&mut h, "nb-edges-3");
    // Narrow: the cells stay inside the view (their right edge in sight),
    // the header's right group and the results' bar wrapped.
    let rightmost = h.get_all_by_label("🗑").map(|n| n.rect().max.x).fold(0.0f32, f32::max);
    assert!(rightmost < 800.0, "a cell reaches {rightmost}");
    let filter = h.get_all_by_role(egui::accesskit::Role::TextInput).map(|n| n.rect().max.x).fold(0.0f32, f32::max);
    assert!(filter < 800.0, "the filter reaches {filter}");
}

#[test]
fn notebook_hints_see_ctes_from_cells_above() {
    let text = "-- %%\nwith big as (select id, total from orders where total > 900)\n-- %%\nselect b.\n  from big b\n";
    let (mut h, _g) = harness("nb-cte-hints", text, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let key2 = crate::app::App::cell_key(&tab, &cells[1]);
    h.state_mut().rt.entry(tab.clone()).or_default().cell_focus = Some(cells[1].clone());
    h.state_mut().rt.entry(key2.clone()).or_default().ed.goto = Some(9);
    h.step();
    h.step();
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    let labels: Vec<String> = h.state().rt[&key2].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default();
    assert_eq!(labels, ["id", "total"], "the WITH cell's columns");
    shot(&mut h, "nb-cte-hints");
}

#[test]
fn table_made_from_a_file() {
    let (mut h, _g) = harness("import", "", false);
    // A file in the project folder (where the picker starts).
    let mut csv = String::from("Номер;Товар;Цена;Дата продажи\n");
    for i in 1..=250 {
        csv += &format!("{i};Товар {i};{},{};{:02}.04.2024\n", i * 10, i % 10, i % 28 + 1);
    }
    let project = h.state().session.project.clone().unwrap();
    std::fs::write(project.join("продажи.csv"), csv).unwrap();
    // The tables folder's menu.
    h.get_by_label("Таблицы").click_secondary();
    h.step();
    h.get_by_label_contains("Создать таблицу из файла").click();
    h.step();
    h.step();
    assert!(h.state().import.is_some(), "the window opens");
    h.get_by_label_contains("продажи.csv").click();
    h.step();
    h.state_mut().import.as_mut().unwrap().wait();
    h.step();
    h.step();
    {
        let d = h.state().import.as_ref().unwrap();
        assert_eq!(d.table, "продажи");
        assert_eq!(d.cols.iter().map(|c| (c.name.as_str(), c.ty.as_str())).collect::<Vec<_>>(), [("номер", "INTEGER"), ("товар", "TEXT"), ("цена", "REAL"), ("дата_продажи", "TEXT")]);
    }
    // The key on the first; an index on two fields, picked by their chips.
    {
        let d = h.state_mut().import.as_mut().unwrap();
        d.cols[0].pk = true;
    }
    h.get_by_label("+ Индекс").click();
    h.step();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "дата_продажи").click();
    h.step();
    h.get_by_role_and_label(egui::accesskit::Role::Button, "товар").click();
    h.step();
    h.step();
    assert_eq!(h.state().import.as_ref().unwrap().indexes[0].cols, ["дата_продажи", "товар"]);
    // Names bare, unless asked: quoted then.
    assert!(!h.state().import.as_ref().unwrap().quotes.table);
    h.get_by_label("колонки в кавычках").click();
    h.step();
    assert!(h.state().import.as_ref().unwrap().quotes.cols);
    h.get_by_label("колонки в кавычках").click();
    h.step();
    shot(&mut h, "import");
    let ddl = h.state().import.as_ref().unwrap().ddl();
    assert!(ddl[1].contains("(дата_продажи, товар)"), "{ddl:?}");
    h.get_by_label_contains("Создать и загрузить").click();
    for _ in 0..300 {
        h.step();
        if matches!(h.state().import.as_ref().map(|d| &d.stage), Some(crate::import_ui::Stage::Done(_))) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    match h.state().import.as_ref().map(|d| &d.stage) {
        Some(crate::import_ui::Stage::Done(Ok(250))) => {}
        Some(crate::import_ui::Stage::Done(r)) => panic!("{r:?}"),
        _ => panic!("not done"),
    }
    settle(&mut h);
    shot(&mut h, "import-done");
    // In the tree; opened: its rows.
    assert!(h.state().tree.iter().any(|(k, n)| k.1 == ["tables"] && matches!(n, Node::Ready(items) if items.iter().any(|o| o.name == "продажи"))), "the tree shows it");
    h.get_by_label("Открыть таблицу").click();
    settle(&mut h);
    assert!(h.state().import.is_none());
    let id = h.state().tab().id.clone();
    let rows = &h.state().rt[&id].results[0].table.rows;
    assert_eq!(rows.len(), 200);
    assert_eq!(rows[0], [Some("1".into()), Some("Товар 1".into()), Some("10.1".into()), Some("2024-04-02".into())], "numbers and dates as SQL has them");
}

#[test]
fn parameters_asked_before_running() {
    let (mut h, _g) = harness("params", "select :n + 1 as x, '&lit :no' as s, &col as c from orders where id = :n", false);
    settle(&mut h);
    focus_editor(&mut h, 0);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, false, false);
    h.step();
    h.step();
    assert_eq!(h.state().param_ask.len(), 1, "asked first");
    assert_eq!(h.state().param_ask[0].params.iter().map(|p| p.shown()).collect::<Vec<_>>(), [":n", "&col"]);
    // The first one's field has the focus.
    type_text(&mut h, "41");
    h.state_mut().param_values.get_mut("&col").unwrap().0 = "total".into();
    h.step();
    h.step();
    assert_eq!(h.state().param_values[":n"].0, "41");
    shot(&mut h, "params");
    h.get_by_label_contains("Выполнить").click();
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let r = &h.state().rt[&id].results[0];
    assert_eq!(r.table.rows[0][0].as_deref(), Some("42"));
    assert_eq!(r.table.rows[0][1].as_deref(), Some("&lit :no"));
    // Remembered for the next run.
    h.state_mut().run(&ctx, false, false);
    h.step();
    h.step();
    assert_eq!(h.state().param_values[":n"].0, "41");
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    assert!(h.state().param_ask.is_empty(), "cancelled");
}

#[test]
fn star_opened_into_columns() {
    let (mut h, _g) = harness("star", "select * from orders o", false);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let rels = h.state().live["lite"].rels.clone();
    let (range, cols, qualify) = crate::sql::complete::star_at("select * from orders o", 7, crate::sql::Dialect::Sqlite, &rels, &[]).unwrap();
    assert_eq!(cols.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["id", "customer_id", "total", "note"]);
    let editor = egui::Id::new(("editor", &id, false));
    h.state_mut().star = Some(crate::dialogs::StarWin { on: vec![true; cols.len()], cols, range, editor, qualify, at: egui::pos2(500.0, 200.0), d: crate::sql::Dialect::Sqlite });
    h.step();
    h.step();
    // One left out.
    h.get_by_label("note").click();
    h.step();
    shot(&mut h, "star");
    h.get_by_label("Заменить * списком").click();
    h.step();
    h.step();
    assert_eq!(h.state().tab().text, "select id, customer_id, total from orders o");
    assert!(h.state().star.is_none());
}

#[test]
fn oracle_connection_nls_lang_field() {
    let (mut h, _g) = harness("nls", "", false);
    let spec = crate::db::Spec { kind: Kind::Oracle, name: "Склад".into(), host: "db.local".into(), port: 1521, database: "ORCLPDB1".into(), user: "shop".into(), nls_lang: "RUSSIAN_RUSSIA.CL8MSWIN1251".into(), ..Default::default() };
    h.state_mut().conn_edit = Some(crate::dialogs::ConnEdit::new(Some(spec)));
    h.step();
    h.step();
    assert!(h.query_by_label_contains("сервер сам переводит в CL8MSWIN1251").is_some(), "the note on its charset");
    shot(&mut h, "conn-nls");
    h.state_mut().conn_edit.as_mut().unwrap().spec.nls_lang = "nonsense.;".into();
    h.step();
    h.step();
    assert!(h.query_by_label_contains("ЯЗЫК_ТЕРРИТОРИЯ.КОДИРОВКА").is_some());
}

#[test]
fn shortcuts_changed_in_the_settings() {
    let (mut h, _g) = harness("keys", "select 1 as a;\nselect 2 as b;", false);
    h.state_mut().settings_open = true;
    h.step();
    h.step();
    shot(&mut h, "settings");
    // The window is in the middle.
    let r = h.get_all_by_label("Общие").map(|n| n.rect()).min_by(|a, b| a.min.x.total_cmp(&b.min.x)).unwrap();
    let w = h.ctx.memory(|m| m.area_rect(egui::Id::new("settings-window"))).unwrap();
    assert!((w.center() - h.ctx.content_rect().center()).length() < 2.0 && w.contains_rect(r), "{w:?} {r:?}");
    h.get_all_by_label("Горячие клавиши").min_by(|a, b| a.rect().min.x.total_cmp(&b.rect().min.x)).unwrap().click();
    h.step();
    h.step();
    shot(&mut h, "settings-keys");
    // F5 of "Run the script" → F9.
    h.get_by_label("F5").click();
    h.step();
    assert!(h.state().key_capture);
    key(&mut h, egui::Key::F9, egui::Modifiers::NONE);
    h.step();
    assert!(!h.state().key_capture);
    assert_eq!(crate::keys::label(&h.state().settings.keys, crate::keys::Cmd::RunScript), "Ctrl+Shift+Enter / F9");
    // A key another command has: shown in red, said whose.
    h.get_all_by_label("+").min_by(|a, b| a.rect().min.y.total_cmp(&b.rect().min.y)).unwrap().click();
    h.step();
    key(&mut h, egui::Key::E, egui::Modifiers::COMMAND);
    h.step();
    assert_eq!(crate::keys::taken_by(&h.state().settings.keys, &crate::keys::Chord::new(egui::Modifiers::COMMAND, egui::Key::E), crate::keys::Cmd::Explain), Some(crate::keys::Cmd::RunStatement), "the first row's + took Ctrl+E");
    shot(&mut h, "settings-keys-clash");
    h.state_mut().settings.keys.remove(&crate::keys::Cmd::RunStatement);
    h.state_mut().settings_open = false;
    h.step();
    // F9 runs the script now; F5 doesn't.
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F5, egui::Modifiers::NONE);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    assert!(h.state().rt[&id].results.is_empty(), "F5 does nothing now");
    key(&mut h, egui::Key::F9, egui::Modifiers::NONE);
    settle(&mut h);
    assert_eq!(h.state().rt[&id].results.len(), 2, "F9 ran both");
}

#[test]
fn ghost_of_the_likely_next_words() {
    let text = "select o.customer_id, count(*) as n\n  from orders o\n group by ";
    let (mut h, _g) = harness("ghost", text, false);
    settle(&mut h);
    focus_editor(&mut h, text.len());
    h.step();
    h.step();
    let id = h.state().tab().id.clone();
    assert_eq!(h.state().rt[&id].ed.ghost.as_ref().map(|g| g.1.as_str()), Some("o.customer_id"));
    shot(&mut h, "ghost");
    key(&mut h, egui::Key::Tab, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().tab().text, format!("{text}o.customer_id"));
    // Then ORDER BY: its alias next.
    type_text(&mut h, "\n order by ");
    h.step();
    h.step();
    assert_eq!(h.state().rt[&id].ed.ghost.as_ref().map(|g| g.1.as_str()), Some("o.customer_id"));
    // Something else typed: gone.
    type_text(&mut h, "zz");
    h.step();
    assert!(h.state().rt[&id].ed.ghost.is_none());
}

#[test]
fn caret_keeps_in_view() {
    let text: String = (0..200).map(|i| format!("select {i} from dual;\n")).collect();
    let (mut h, _g) = harness("caret-view", &text, false);
    focus_editor(&mut h, 0);
    for _ in 0..60 {
        key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    }
    for _ in 0..5 {
        h.step();
    }
    shot(&mut h, "caret-down");
    let id = h.state().tab().id.clone();
    let c = h.state().rt[&id].ed.cursor.map(|c| c.0).unwrap();
    assert_eq!(h.state().tab().text[..c].matches('\n').count(), 60);
    // Held down (the key repeating every frame): along too.
    h.input_mut().events.push(egui::Event::Key { key: egui::Key::ArrowDown, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.step();
    for _ in 0..80 {
        h.input_mut().events.push(egui::Event::Key { key: egui::Key::ArrowDown, physical_key: None, pressed: true, repeat: true, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    shot(&mut h, "caret-held");
    h.input_mut().events.push(egui::Event::Key { key: egui::Key::ArrowDown, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::NONE });
    h.step();
    // Alt+Shift+↓: the caret's line goes a line down, the caret with it.
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::ArrowDown, egui::Modifiers::ALT | egui::Modifiers::SHIFT);
    h.step();
    assert!(h.state().tab().text.starts_with("select 1 from dual;\nselect 0 from dual;\nselect 2"), "{}", &h.state().tab().text[..60]);
    assert_eq!(h.state().rt[&id].ed.cursor.map(|c| c.0), Some(20));
    // In a notebook too: the cell's lines past the notebook's bottom.
    let nb = format!("-- %%\n{text}-- %%\nselect 1;\n");
    h.state_mut().tab_mut().text = nb;
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let k = crate::app::App::cell_key(&tab, &cells[0]);
    h.state_mut().rt.entry(tab.clone()).or_default().cell_focus = Some(cells[0].clone());
    h.state_mut().rt.entry(k.clone()).or_default().ed.goto = Some(0);
    for _ in 0..3 {
        h.step();
    }
    for _ in 0..60 {
        key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    }
    for _ in 0..5 {
        h.step();
    }
    shot(&mut h, "caret-down-nb");
    // (Its scroll area: the notebook's, by its offset.)
    let down = h.state().rt[&k].ed.cursor.unwrap().0;
    assert_eq!(h.state().tab().notebook.as_ref().unwrap().cells[0].text[..down].matches('\n').count(), 60);
    let offs = |h: &Harness<'static, App>| h.ctx.data(|d| d.get_temp::<f32>(egui::Id::new(("nb-offset", &tab)))).unwrap_or(0.0);
    let low = offs(&h);
    assert!(low > 500.0, "the notebook went down after the caret: {low}");
    for _ in 0..50 {
        key(&mut h, egui::Key::ArrowUp, egui::Modifiers::NONE);
    }
    for _ in 0..5 {
        h.step();
    }
    shot(&mut h, "caret-up-nb");
    assert!(offs(&h) < low - 400.0, "and back up: {} from {low}", offs(&h));
}

#[test]
fn formatted_on_paste_and_brackets() {
    let text = "select 1;\n\n";
    let (mut h, _g) = harness("fmt-paste", text, false);
    h.state_mut().settings.format.on_paste = true;
    focus_editor(&mut h, text.len());
    h.input_mut().events.push(egui::Event::Paste("select id,total from orders where total>100".into()));
    h.step();
    h.step();
    let t = h.state().tab().text.clone();
    assert!(t.starts_with("select 1;\n\nSELECT id"), "{t}");
    assert!(t.contains("\n  FROM orders") || t.contains("\nFROM orders") || t.contains(" FROM orders\n"), "{t}");
    let id = h.state().tab().id.clone();
    assert_eq!(h.state().rt[&id].ed.cursor.map(|c| c.0), Some(t.trim_end().len()), "the caret after what was pasted: {t:?}");
    shot(&mut h, "fmt-paste");
    // A selection put in brackets: laid out too.
    let s = "select * from orders where customer_id in select id from customers;";
    h.state_mut().tab_mut().text = s.into();
    let a = s.find("select id").unwrap();
    let b = s.len() - 1;
    h.state_mut().rt.get_mut(&id).unwrap().ed.select = Some((a, b));
    h.step();
    h.step();
    type_text(&mut h, "(");
    h.step();
    let t = h.state().tab().text.clone();
    assert!(t.starts_with("SELECT *"), "{t}");
    assert!(t.contains("(SELECT id") || t.contains("(\n"), "{t}");
    shot(&mut h, "fmt-brackets");
    // Off: as pasted.
    h.state_mut().settings.format.on_paste = false;
    h.state_mut().tab_mut().text = String::new();
    focus_editor(&mut h, 0);
    h.input_mut().events.push(egui::Event::Paste("select a from b".into()));
    h.step();
    assert_eq!(h.state().tab().text, "select a from b");
}

#[test]
fn paste_closes_brackets_undone_in_steps() {
    let (mut h, _g) = harness("paste-close", "", false);
    h.state_mut().settings.format.on_paste = true;
    focus_editor(&mut h, 0);
    h.input_mut().events.push(egui::Event::Paste("select count(".into()));
    h.step();
    h.step();
    let t = h.state().tab().text.clone();
    assert!(t.to_ascii_lowercase().starts_with("select count()"), "{t:?}");
    let id = h.state().tab().id.clone();
    let caret = t.find('(').unwrap() + 1;
    assert_eq!(h.state().rt[&id].ed.cursor, Some((caret, caret)), "the caret inside the brackets");
    // Ctrl+Z: first the fix-up (the paste as it was), then the paste.
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    assert_eq!(h.state().tab().text, "select count(");
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    assert_eq!(h.state().tab().text, "");
    // And again forward.
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    assert_eq!(h.state().tab().text, "select count(");
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    assert_eq!(h.state().tab().text, t);
    // Closed later on in the statement: nothing added.
    h.state_mut().settings.format.on_paste = false;
    h.state_mut().tab_mut().text = "select ) from t".into();
    focus_editor(&mut h, 7);
    h.input_mut().events.push(egui::Event::Paste("f(".into()));
    h.step();
    assert_eq!(h.state().tab().text, "select f() from t");
}

#[test]
fn block_past_line_ends_sticks() {
    let text = "select a,\n       bb,\n       c\n  from orders;\n";
    let (mut h, _g) = harness("block-stick", text, false);
    focus_editor(&mut h, 0);
    let id = h.state().tab().id.clone();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let (cw, rh) = h.ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    let at = |line: f32, col: f32| egui::pos2(r.left() + col * cw, r.top() + 4.0 + (line + 0.5) * rh);
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.input_mut().events.push(egui::Event::PointerMoved(at(0.0, 14.0)));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: at(0.0, 14.0), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::ALT });
    h.step();
    for l in [0.7, 1.4, 2.0] {
        h.input_mut().events.push(egui::Event::PointerMoved(at(l, 14.0)));
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: at(2.0, 14.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::ALT });
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    h.step();
    type_text(&mut h, "')");
    assert_eq!(h.state().tab().text, "select a,')\n       bb,')\n       c')\n  from orders;\n");
    shot(&mut h, "block-stick");
    key(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    assert_eq!(h.state().tab().text, "select a,'\n       bb,'\n       c'\n  from orders;\n");
    // Ctrl+Z: the sticking undone (the column as padded), then the typing.
    // (Back to as it was after the first char: the sticking is next.)
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    assert_eq!(h.state().tab().text, "select a,     '\n       bb,    '\n       c      '\n  from orders;\n");
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    assert_eq!(h.state().tab().text, text);
}

#[test]
fn side_panel_put_away_and_back() {
    let (mut h, _g) = harness("side-away", SCRIPT, false);
    let w = h.state().session.side_width;
    shot(&mut h, "side-out");
    // Its button at the window's corner, staying there.
    let at = h.get_by_label("Скрыть боковую панель").rect();
    h.get_by_label("Скрыть боковую панель").click();
    for _ in 0..30 {
        h.step();
    }
    assert!(h.state().session.side_hidden);
    shot(&mut h, "side-hidden");
    assert_eq!(h.get_by_label("Показать боковую панель").rect(), at, "the button stays put");
    // The menus there now.
    assert!(h.query_by_label("Настройки").is_some());
    let ws = h.get_by_label_contains("Отчёты").rect();
    assert!(ws.left() < 300.0, "the workspaces moved left: {ws:?}");
    h.get_by_label("Показать боковую панель").click();
    for _ in 0..30 {
        h.step();
    }
    assert!(!h.state().session.side_hidden);
    assert_eq!(h.state().session.side_width, w, "as wide as it was");
    // Its edge pulled a little past the narrowest: stays; well past: away.
    let drag = |h: &mut Harness<'static, App>, to: f32, release: bool| {
        let from = egui::pos2(h.state().session.side_width, 400.0);
        h.input_mut().events.push(egui::Event::PointerMoved(from));
        h.step();
        h.input_mut().events.push(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.step();
        for k in 1..=10 {
            h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(from.x + (to - from.x) * k as f32 / 10.0, 400.0)));
            h.step();
        }
        if release {
            h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(to, 400.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        }
        for _ in 0..30 {
            h.step();
        }
    };
    drag(&mut h, 180.0, true);
    assert!(!h.state().session.side_hidden, "a little past: still there");
    assert!((h.state().session.side_width - 240.0).abs() < 2.0, "{}", h.state().session.side_width);
    shot(&mut h, "side-narrowest");
    drag(&mut h, 60.0, true);
    assert!(h.state().session.side_hidden, "well past: away");
    shot(&mut h, "side-pulled-away");
    // Dragged back out from the window's edge.
    let from = egui::pos2(1.0, 400.0);
    h.input_mut().events.push(egui::Event::PointerMoved(from));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for k in 1..=10 {
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(30.0 * k as f32, 400.0)));
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(300.0, 400.0), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    for _ in 0..30 {
        h.step();
    }
    assert!(!h.state().session.side_hidden, "pulled back out");
    shot(&mut h, "side-back");
    // Ctrl+B: away and back.
    key(&mut h, egui::Key::B, egui::Modifiers::COMMAND);
    assert!(h.state().session.side_hidden);
    key(&mut h, egui::Key::B, egui::Modifiers::COMMAND);
    assert!(!h.state().session.side_hidden);
}

#[test]
fn side_panel_slides_with_the_sheet() {
    let (mut h, _g) = harness("side-slide", SCRIPT, false);
    h.state_mut().tab_mut().set_notebook(true, crate::sql::Dialect::Sqlite);
    // (Animations are off in tests: on here, as in the app.)
    h.ctx.all_styles_mut(|s| s.animation_time = 0.2);
    settle(&mut h);
    let sheet = |h: &Harness<'static, App>| h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).unwrap().left();
    for (label, from, to) in [("Скрыть боковую панель", 280.0, 6.0), ("Показать боковую панель", 6.0, 280.0)] {
        assert!((sheet(&h) - from).abs() < 1.0, "{label}: {}", sheet(&h));
        h.get_by_label(label).click();
        let mut xs = Vec::new();
        for _ in 0..30 {
            h.step();
            xs.push(sheet(&h));
        }
        // The sheet's edge goes with the panel's, a little every frame, no
        // standing still on the way, no jumps.
        // (The click's own frame laid the sheet out before it.)
        let moving: Vec<f32> = xs.iter().copied().skip_while(|x| (x - from).abs() < 0.01).take_while(|x| (x - to).abs() > 0.5).collect();
        assert!(moving.len() >= 5, "{label}: {xs:?}");
        let mut prev = from;
        for x in &moving {
            assert!((x - prev).abs() > 0.1 && (x - prev).abs() < 80.0 && (to - x) * (to - prev) >= 0.0, "{label}: {xs:?}");
            prev = *x;
        }
        assert!((xs.last().unwrap() - to).abs() < 0.5, "{label}: {xs:?}");
    }
}

/// A mouse drag from `a` to `b` in `n` steps (the button let go at the end).
fn drag_to(h: &mut Harness<'static, App>, a: egui::Pos2, b: egui::Pos2, n: usize) {
    h.input_mut().events.push(egui::Event::PointerMoved(a));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: a, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.step();
    for k in 1..=n {
        h.input_mut().events.push(egui::Event::PointerMoved(a + (b - a) * k as f32 / n as f32));
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: b, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    for _ in 0..3 {
        h.step();
    }
}

#[test]
fn board_scripts_as_schemes() {
    use crate::board::Kind as B;
    let script = "select o.id, o.total, c.name\n  from orders o join customers c on c.id = o.customer_id;\n\ninsert into orders_archive (id, total)\nselect id, total from orders where total > 100;\n\ninsert into orders (customer_id, total) values (1, 10), (2, 20);\n\nupdate orders set note = 'checked', total = total * 1.2 where id = 7;\n\ncreate trigger orders_note after insert on orders\nbegin\n  update orders set note = 'new'\n   where id = new.id;\n  insert into audit (what) values ('order');\nend;\n";
    let (mut h, _g) = harness("board-scripts", script, false);
    settle(&mut h);
    let tab = h.state().tab().id.clone();
    let id = h.state_mut().new_board();
    settle(&mut h);
    {
        let app = h.state_mut();
        let mut open = std::mem::take(app.boards.open.get_mut(&id).unwrap());
        crate::board_ui::add_notebook(app, &mut open.board, &tab, egui::pos2(0.0, 0.0));
        open.board.fit_heights();
        app.boards.open.insert(id.clone(), open);
        app.board_ui.sel.clear();
        app.board_ui.lib = false;
    }
    settle(&mut h);
    let b = h.state().boards.open[&id].board.clone();
    let it = b.items.iter().find(|i| matches!(i.kind, B::Notebook { .. })).unwrap().clone();
    let B::Notebook { snap, .. } = &it.kind else { unreachable!() };
    let kinds: Vec<&str> = snap.parts.iter().map(|p| match &p.what {
        crate::board::What::Query { .. } => "query",
        crate::board::What::Insert { source: Some(_), .. } => "insert-select",
        crate::board::What::Insert { .. } => "insert-values",
        crate::board::What::Change { .. } => "change",
        crate::board::What::Code { .. } => "code",
        _ => "other",
    }).collect();
    assert_eq!(kinds, ["query", "insert-select", "insert-values", "change", "code"], "{:?}", snap.parts);
    // Seen at full size from its top-left corner.
    {
        let o = h.state_mut().boards.open.get_mut(&id).unwrap();
        o.board.zoom = 1.0;
        o.board.pan = [it.rect[0] - 20.0, it.rect[1] - 20.0];
    }
    settle(&mut h);
    shot(&mut h, "board-scripts");
    // A workspace: its frame round each tab's.
    {
        let app = h.state_mut();
        app.ws_mut().tabs.iter_mut().find(|t| t.title == "Черновик").unwrap().text = "select id, name from customers;".into();
        let ws = app.ws().id.clone();
        let mut open = std::mem::take(app.boards.open.get_mut(&id).unwrap());
        let at = egui::pos2(it.rect[0] + it.rect[2] / 2.0, it.rect[1] + it.rect[3] + 600.0);
        crate::board_ui::put_ws(app, &mut open.board, &ws, at);
        open.board.fit_heights();
        let w = open.board.items.last().unwrap().clone();
        open.board.pan = [w.rect[0] - 20.0, w.rect[1] - 20.0];
        open.board.zoom = 0.8;
        app.boards.open.insert(id.clone(), open);
        app.board_ui.sel.clear();
        let B::Workspace { tabs, .. } = &w.kind else { panic!("{:?}", w.kind) };
        assert_eq!(tabs.len(), 2);
    }
    settle(&mut h);
    shot(&mut h, "board-ws");
    // A notebook: its markdown notes over the statements after them.
    {
        use crate::config::{Cell, CellKind, Notebook};
        let app = h.state_mut();
        let cell = |kind, text: &str| Cell { kind, text: text.into(), ..Default::default() };
        let tb = app.ws_mut().tabs.iter_mut().find(|t| t.title == "Черновик").unwrap();
        tb.notebook = Some(Notebook { on: true, cells: vec![
            cell(CellKind::Markdown, "# Заказы\nКрупные заказы и их клиенты за месяц"),
            cell(CellKind::Sql, "select id, total from orders where total > 100;"),
            cell(CellKind::Sql, "select c.name, count(*) n from customers c join orders o on o.customer_id = c.id group by c.name;"),
            cell(CellKind::Markdown, "## Архив\nСтарые заказы переносим в архив"),
            cell(CellKind::Sql, "insert into orders_archive select * from orders where id < 10;"),
        ] });
        let tid = tb.id.clone();
        let mut open = std::mem::take(app.boards.open.get_mut(&id).unwrap());
        let nid = crate::board_ui::add_notebook(app, &mut open.board, &tid, egui::pos2(5000.0, 0.0)).unwrap();
        open.board.fit_heights();
        let n = open.board.item(nid).unwrap().clone();
        open.board.pan = [n.rect[0] - 20.0, n.rect[1] - 20.0];
        open.board.zoom = 1.0;
        app.boards.open.insert(id.clone(), open);
        app.board_ui.sel.clear();
    }
    settle(&mut h);
    shot(&mut h, "board-md");
}

#[test]
fn boards_drawn_linked_and_filled() {
    use crate::board::Kind as B;
    let (mut h, _g) = harness("boards", SCRIPT, false);
    // Side panel → Boards → New board: named as it's made.
    h.get_by_label_contains("Доски: схемы").click();
    settle(&mut h);
    h.get_by_label_contains("Новая доска").click();
    settle(&mut h);
    key(&mut h, egui::Key::A, egui::Modifiers::COMMAND);
    type_text(&mut h, "Схема заказов");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    settle(&mut h);
    let id = h.state().tab().board.clone().expect("a board's tab");
    assert_eq!(h.state().boards.name(&id), "Схема заказов");
    assert_eq!(h.state().tab().title, "Схема заказов");
    let canvas: egui::Rect = h.ctx.data(|d| d.get_temp(egui::Id::new("board-canvas"))).unwrap();
    let board = |h: &Harness<'static, App>| h.state().boards.open[&id].board.clone();
    let at = |h: &Harness<'static, App>, w: egui::Pos2| {
        let b = &h.state().boards.open[&id].board;
        canvas.min + (w.to_vec2() - egui::vec2(b.pan[0], b.pan[1])) * b.zoom
    };
    // A frame drawn, its text typed in place.
    h.get_by_label_contains("Рамка (R)").click();
    settle(&mut h);
    drag_to(&mut h, canvas.min + egui::vec2(60.0, 60.0), canvas.min + egui::vec2(260.0, 150.0), 6);
    type_text(&mut h, "Начало");
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    settle(&mut h);
    assert!(matches!(&board(&h).items[0].kind, B::Frame { text, .. } if text == "Начало"), "{:?}", board(&h).items);
    // Two tables: one named in the properties, the other given a field.
    h.get_by_label_contains("Таблица-сущность (E)").click();
    settle(&mut h);
    click_at(&mut h, canvas.min + egui::vec2(340.0, 60.0), egui::PointerButton::Primary);
    settle(&mut h);
    key(&mut h, egui::Key::A, egui::Modifiers::COMMAND);
    type_text(&mut h, "customers");
    settle(&mut h);
    // (Its window, opened as it was made, closed.)
    h.get_by_label("Готово").click();
    settle(&mut h);
    h.get_by_label_contains("Таблица-сущность (E)").click();
    settle(&mut h);
    click_at(&mut h, canvas.min + egui::vec2(340.0, 260.0), egui::PointerButton::Primary);
    settle(&mut h);
    h.get_by_label_contains("Поле").click();
    settle(&mut h);
    shot(&mut h, "board-entity");
    h.get_by_label("Готово").click();
    settle(&mut h);
    let b = board(&h);
    let (a, c) = (b.items[1].clone(), b.items[2].clone());
    assert!(matches!(&a.kind, B::Entity { name, .. } if name == "customers"), "{:?}", a.kind);
    assert!(matches!(&c.kind, B::Entity { fields, .. } if fields.len() == 2), "{:?}", c.kind);
    // A link from the second's second field to the first's id.
    h.get_by_label_contains("Связь (A)").click();
    settle(&mut h);
    let from = at(&h, egui::pos2(c.rect[0] + 40.0, c.row_y(1)));
    let to = at(&h, egui::pos2(a.rect[0] + 40.0, a.row_y(0)));
    drag_to(&mut h, from, to, 8);
    settle(&mut h);
    let b = board(&h);
    assert_eq!(b.links.len(), 1, "{:?}", b.links);
    assert_eq!((b.links[0].from, b.links[0].from_field, b.links[0].to, b.links[0].to_field), (c.id, Some(1), a.id, Some(0)));
    // A table dragged from the library's tree: its columns come along.
    h.state_mut().open_nodes.insert(("lite".into(), vec![]));
    h.state_mut().open_nodes.insert(("lite".into(), vec!["tables".into()]));
    settle(&mut h);
    let orders = h.get_by_label("orders").rect().center();
    drag_to(&mut h, orders, canvas.min + egui::vec2(150.0, 330.0), 12);
    settle(&mut h);
    settle(&mut h);
    let b = board(&h);
    let obj = b.items.iter().find(|i| matches!(i.kind, B::Object { .. })).expect("the table on the board");
    assert!(matches!(&obj.kind, B::Object { name, cols, .. } if name == "orders" && cols.iter().any(|c| c.0 == "customer_id")), "{:?}", obj.kind);
    // A script from a tab: a table per query, UPDATE's scheme.
    h.get_by_label_contains("Добавить").click();
    settle(&mut h);
    h.get_by_label("📜 Клиенты").click();
    settle(&mut h);
    let b = board(&h);
    let nb = b.items.iter().find(|i| matches!(i.kind, B::Notebook { .. })).expect("the script on the board").clone();
    let B::Notebook { snap, .. } = &nb.kind else { unreachable!() };
    assert_eq!(snap.parts.len(), 3, "{:?}", snap.parts);
    assert!(matches!(&snap.parts[0].what, crate::board::What::Query { cols, .. } if cols.iter().map(|c| c.0.as_str()).collect::<Vec<_>>() == ["name", "orders", "total", "kind"]), "{:?}", snap.parts[0].what);
    assert!(matches!(&snap.parts[2].what, crate::board::What::Change { verb, target, cols } if verb == "UPDATE" && target == "orders" && cols[0].0 == "note"), "{:?}", snap.parts[2].what);
    // As tall as what it holds; a click on a statement shows its script.
    assert_eq!(nb.rect[3], nb.natural_h().unwrap());
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("board-fit"), true));
    settle(&mut h);
    let inside = nb.inside();
    let upd = inside.parts[2].2;
    h.get_by_label_contains("Выбор и перемещение").click();
    settle(&mut h);
    let p = at(&h, upd.center());
    click_at(&mut h, p, egui::PointerButton::Primary);
    settle(&mut h);
    assert_eq!(h.state().board_ui.sub, Some((0, 2)));
    assert!(h.state().board_ui.win.is_none(), "a click only picks");
    // A double click: the window, the statement's script in it.
    // (Past the earlier clicks' time: else a triple click.)
    for _ in 0..50 {
        h.step();
    }
    click_at(&mut h, p, egui::PointerButton::Primary);
    click_at(&mut h, p, egui::PointerButton::Primary);
    settle(&mut h);
    assert!(h.state().board_ui.win.is_some());
    // (Its name on top, its script open under it, then the list.)
    assert!(h.query_all_by_label("UPDATE orders").count() >= 2, "the statement picked in the properties");
    h.get_by_label("Готово").click();
    settle(&mut h);
    // A link from a field of a table inside the UPDATE's scheme to the
    // orders table on the board.
    let nb = board(&h).items.iter().find(|i| i.id == nb.id).unwrap().clone();
    let obj_id = board(&h).items.iter().find(|i| matches!(i.kind, B::Object { .. })).unwrap().id;
    let deep = nb.anchors().into_iter().find(|a| a.at == crate::board::At { tab: None, part: Some(2), table: Some(1) }).expect("the UPDATE's table");
    let from = at(&h, egui::pos2(deep.rect.center().x, deep.rows[0]));
    let obj = board(&h).item(obj_id).unwrap().clone();
    let to = at(&h, egui::pos2(obj.rect[0] + 20.0, obj.row_y(0)));
    h.get_by_label_contains("Связь (A)").click();
    settle(&mut h);
    drag_to(&mut h, from, to, 10);
    settle(&mut h);
    let l = board(&h).links.last().unwrap().clone();
    assert_eq!((l.from, l.from_at, l.from_field, l.to, l.to_at, l.to_field), (nb.id, deep.at, Some(0), obj_id, crate::board::At::default(), Some(0)), "{l:?}");
    assert!(board(&h).link_path(&l).is_some());
    h.get_by_label_contains("Выбор и перемещение").click();
    settle(&mut h);
    // From the library: a whole workspace, a sticky note, a dashed line.
    let ws = h.query_all_by_label("Отчёты").map(|n| n.rect()).find(|r| r.right() < canvas.min.x && r.top() > canvas.top()).expect("the workspace in the library").center();
    drag_to(&mut h, ws, canvas.min + egui::vec2(200.0, 520.0), 12);
    settle(&mut h);
    let b = board(&h);
    let w = b.items.iter().find(|i| matches!(i.kind, B::Workspace { .. })).expect("the workspace on the board");
    assert!(matches!(&w.kind, B::Workspace { name, tabs, .. } if name == "Отчёты" && tabs.len() == 1 && tabs[0].title == "Клиенты"), "{:?}", w.kind);
    let note = h.get_by_label("Стикер").rect().center();
    drag_to(&mut h, note, canvas.min + egui::vec2(80.0, 440.0), 10);
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    settle(&mut h);
    // (The databases' section folded: the lines in sight.)
    h.get_by_label("Базы данных").click();
    settle(&mut h);
    let line = h.get_by_label("Пунктирная стрелка").rect().center();
    drag_to(&mut h, line, canvas.min + egui::vec2(300.0, 440.0), 10);
    settle(&mut h);
    let b = board(&h);
    assert!(b.items.iter().any(|i| matches!(i.kind, B::Frame { shape: crate::board::Shape::Note, .. })));
    assert!(b.items.iter().any(|i| matches!(&i.kind, B::Line { style, .. } if style.dash == crate::board::Dash::Dashed)));
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("board-fit"), true));
    settle(&mut h);
    shot(&mut h, "board");
    // A step back takes the line away; forth again.
    h.input_mut().events.push(egui::Event::PointerMoved(canvas.center()));
    h.step();
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    settle(&mut h);
    assert!(!board(&h).items.iter().any(|i| matches!(i.kind, B::Line { .. })));
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    settle(&mut h);
    assert!(board(&h).items.iter().any(|i| matches!(i.kind, B::Line { .. })));
    // On disk as on screen.
    let saved = crate::board::load(&id).expect("saved");
    assert_eq!(saved.items, board(&h).items);
    assert_eq!(saved.links, board(&h).links);
}

/// Two notebooks on one connection share its session: a stop in one ends
/// its own run only — the other's goes on.
#[test]
fn stop_in_one_notebook_spares_another() {
    let forever = "-- %%\nwith recursive n(x) as (select 1 union all select x + 1 from n) select count(*) from n;\n";
    let (mut h, _g) = harness("nb-stop-one", forever, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let ctx = h.ctx.clone();
    let tab_of = |h: &Harness<'static, App>| {
        let t = h.state().tab();
        crate::app::App::cell_key(&t.id, &t.notebook.as_ref().unwrap().cells[0].id)
    };
    let a = tab_of(&h);
    h.state_mut().run_cells(&ctx, None);
    for _ in 0..20 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().rt[&a].run.is_some());
    // The second notebook: its run waits its turn behind the first.
    h.state_mut().ws_mut().active = 1;
    h.state_mut().tab_mut().text = "-- %%\nselect 42;\n".into();
    h.state_mut().toggle_notebook();
    for _ in 0..10 {
        h.step();
    }
    let b = tab_of(&h);
    h.state_mut().run_cells(&ctx, None);
    for _ in 0..10 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(h.state().rt[&b].run.is_some(), "waits its turn");
    // Stopped there: only its own run ends.
    h.state_mut().cancel();
    for _ in 0..30 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let rb = &h.state().rt[&b];
    assert!(rb.run.is_none() && rb.last_run.is_some_and(|l| l.1), "{:?}", rb.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    let ra = &h.state().rt[&a];
    assert!(ra.run.is_some() && ra.run.as_ref().unwrap().stop_asked.is_none(), "the first goes on: {:?}", ra.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    // Run again there, then stopped in the first: the second's goes on.
    h.state_mut().run_cells(&ctx, None);
    h.step();
    h.state_mut().ws_mut().active = 0;
    h.state_mut().cancel();
    for _ in 0..50 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    settle(&mut h);
    let ra = &h.state().rt[&a];
    assert!(ra.run.is_none() && ra.last_run.is_some_and(|l| l.1), "{:?}", ra.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    let rb = &h.state().rt[&b];
    assert!(rb.run.is_none() && rb.last_run.is_some_and(|l| !l.1), "{:?}", rb.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    assert!(rb.results.first().is_some_and(|v| v.table.rows.first().and_then(|r| r[0].as_deref()) == Some("42")), "the second ran");
}

#[test]
fn quitting_with_queries_running() {
    use crate::app::QuitAsk;
    let forever = "-- %%\nwith recursive n(x) as (select 1 union all select x + 1 from n) select count(*) from n;\n";
    let (mut h, _g) = harness("quit-running", forever, false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let ctx = h.ctx.clone();
    let key = {
        let t = h.state().tab();
        crate::app::App::cell_key(&t.id, &t.notebook.as_ref().unwrap().cells[0].id)
    };
    let close = |h: &mut Harness<'static, App>| {
        h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        h.step();
        h.step();
    };
    let steps = |h: &mut Harness<'static, App>, n: usize| {
        for _ in 0..n {
            h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    h.state_mut().run_cells(&ctx, None);
    steps(&mut h, 20);
    assert!(h.state().rt[&key].run.is_some());
    // Closed: asked first, not closed.
    close(&mut h);
    assert_eq!(h.state().quit_ask, Some(QuitAsk::Ask));
    assert!(!h.state().force_close);
    steps(&mut h, 3);
    shot(&mut h, "quit-ask");
    // Waiting: stays open while it runs; not quitting after all.
    h.state_mut().quit_waiting();
    steps(&mut h, 20);
    assert!(matches!(h.state().quit_ask, Some(QuitAsk::Waiting(_))) && !h.state().force_close);
    shot(&mut h, "quit-wait");
    h.state_mut().quit_ask = None;
    // Left running: closes at once, the run untouched.
    close(&mut h);
    h.state_mut().quit_now(&ctx);
    assert!(h.state().force_close);
    assert!(h.state().rt[&key].run.as_ref().is_some_and(|r| r.stop_asked.is_none()));
    h.state_mut().force_close = false;
    // Stopped: closes once the run says it's stopped, well before the limit.
    close(&mut h);
    assert_eq!(h.state().quit_ask, Some(QuitAsk::Ask));
    let t0 = std::time::Instant::now();
    h.state_mut().quit_stopping();
    while !h.state().force_close && t0.elapsed() < Duration::from_secs(10) {
        steps(&mut h, 1);
    }
    assert!(h.state().force_close);
    assert!(t0.elapsed() < Duration::from_secs(4), "{:?}", t0.elapsed());
    let r = &h.state().rt[&key];
    assert!(r.run.is_none() && r.last_run.is_some_and(|l| l.1));
}

fn log_of(h: &Harness<'static, App>, key: &str) -> Vec<String> {
    h.state().rt.get(key).map(|r| r.log.iter().map(|l| format!("{:?} {}", l.kind, l.text)).collect()).unwrap_or_default()
}

#[test]
fn script_loops_into_sql() {
    let script = "-- @set names = ('a', 'b', 'c')\n\
        create table sx(n int, s text);\n\
        -- @for i, x in names\n\
        insert into sx values (:i, :x);\n\
        select count(*) from sx;\n\
        -- @end for\n\
        -- @print('rows: ', (select count(*) from sx), ', last: ', (select s from sx order by n desc limit 1))\n";
    let (mut h, _g) = harness("script-loop", script, false);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, true, false);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let rt = &h.state().rt[&id];
    let log = log_of(&h, &id);
    assert!(rt.output.iter().any(|l| l.text == "rows: 3, last: c"), "{:?} {log:?}", rt.output.iter().map(|l| &l.text).collect::<Vec<_>>());
    // One result for the statement in the loop: the last pass's.
    assert_eq!(rt.results.len(), 1, "{log:?}");
    assert_eq!(rt.results[0].table.rows[0][0].as_deref(), Some("3"));
    assert!(log.iter().any(|l| l.contains("insert into sx values (2, 'c')")), "{log:?}");
    assert!(rt.last_run.is_some_and(|l| !l.1));
}

#[test]
fn script_mistake_runs_nothing() {
    let (mut h, _g) = harness("script-mistake", "create table never(n int);\n-- @for i in 1 .. 3\nselect &i;\n", false);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, true, false);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let log = log_of(&h, &id);
    assert!(log.iter().any(|l| l.contains(" 2: @for") && l.contains("isn't closed")), "{log:?}");
    assert!(!log.iter().any(|l| l.starts_with("Run")), "{log:?}");
}

#[test]
fn script_vars_shared_by_notebook_cells() {
    let (mut h, _g) = harness("script-nb", "-- %%\n-- @set n = 2\n-- @set tbl = 'customers'\n-- %%\nselect :n * 10, count(*) > 0 from &tbl;\n", false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, None);
    settle(&mut h);
    let t = h.state().tab().clone();
    let cells = &t.notebook.as_ref().unwrap().cells;
    let key = crate::app::App::cell_key(&t.id, &cells[1].id);
    let rt = &h.state().rt[&key];
    assert_eq!(rt.results.first().map(|v| v.table.rows[0].clone()), Some(vec![Some("20".into()), Some("1".into())]), "{:?}", log_of(&h, &key));
    // Run on its own later: the variables are still there.
    h.state_mut().run_cells(&ctx, Some(cells[1].id.clone()));
    settle(&mut h);
    assert!(h.state().param_ask.is_empty());
    assert_eq!(h.state().rt[&key].results.first().and_then(|v| v.table.rows[0][0].clone()).as_deref(), Some("20"));
}

#[test]
fn script_loop_stops() {
    let (mut h, _g) = harness("script-stop", "-- @while true\nselect 1;\n-- @pause 200ms\n-- @end while\n", false);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, true, false);
    let id = h.state().tab().id.clone();
    for _ in 0..60 {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    let r = h.state().rt[&id].run.as_ref().expect("still running");
    assert!(r.progress.as_deref().is_some_and(|p| p.starts_with("while · ")), "{:?}", r.progress);
    shot(&mut h, "script-running");
    let t0 = std::time::Instant::now();
    h.state_mut().cancel();
    while h.state().rt[&id].run.is_some() && t0.elapsed() < Duration::from_secs(5) {
        h.step();
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
    assert!(h.state().rt[&id].last_run.is_some_and(|l| l.1), "stopped: {:?}", log_of(&h, &id));
}

#[test]
fn directive_dashes_hidden_and_query_hinted() {
    let script = "-- @set n = (select count(*) from orders o where o.)\n-- @for i in 1..n\nselect :i;\n-- @end for\n";
    let (mut h, _g) = harness("dir-dashes", script, false);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    // Away from the directives: "-- " hidden; the "@for" sits at the line's start.
    focus_editor(&mut h, script.find("select :i").unwrap());
    h.step();
    shot(&mut h, "dashes-hidden");
    // On a directive's query: SQL hints (the alias's columns).
    let dot = script.find("o.)").unwrap() + 2;
    focus_editor(&mut h, dot);
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    let labels: Vec<String> = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default();
    assert!(labels.contains(&"total".to_string()), "{labels:?}");
    shot(&mut h, "dashes-shown-query-hints");
    // The text itself is untouched.
    assert_eq!(h.state().tab().text, script);
    // Hidden: next to no width.
    let d = crate::editor::directive_dashes(script, Some(script.find("select :i").unwrap()));
    assert_eq!(d.iter().map(|r| &script[r.clone()]).collect::<Vec<_>>(), ["-- ", "-- ", "-- "]);
    assert_eq!(crate::editor::directive_dashes(script, Some(3)).len(), 2, "the caret's line shown");
    assert!(crate::editor::directive_dashes("-- @author me\n-- plain\n", None).is_empty());
}

#[test]
fn directives_coloured_shot() {
    let script = "-- @set shards = 01..03 -- each day's table\n-- @set day = '20261101' | date yyyymmdd\n-- @for i in shards\n    -- @if i > 1\n        insert into events_&i\n        select * from events_00 where d = :day and n < :{i * 10};\n    -- @else\n        select /*+ index(e events_d_idx) leading(e) */ count(*) from events_&i e;\n    -- @end if\n    -- @print(`shard ${i}`)\n-- @end for\n";
    let (mut h, _g) = harness("directives-shot", script, false);
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "directives-coloured");
}

/// Steps until `done` says so (runs going on meanwhile are left be).
fn step_until(h: &mut Harness<'static, App>, what: &str, done: impl Fn(&App) -> bool) {
    for _ in 0..1500 {
        h.step();
        if done(h.state()) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let logs: Vec<_> = h.state().rt.iter().map(|(k, r)| (k.clone(), r.run.is_some(), r.log.iter().map(|l| l.text.clone()).collect::<Vec<_>>())).collect();
    panic!("never: {what} {logs:?}");
}

/// A query SQLite takes long over (until stopped).
const SLOW: &str = "with recursive n(x) as (select 1 union all select x + 1 from n where x < 2000000000) select count(*) from n";

#[test]
fn sessions_apart_dont_wait() {
    let text = format!("-- %%\n{SLOW};\n-- %%\nselect 42 as answer;\n-- %%\nselect 7 as seven;\n");
    let (mut h, _g) = harness("seats", &text, false);
    let ctx = h.ctx.clone();
    h.state_mut().toggle_notebook();
    h.step();
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let key = |i: usize| crate::app::App::cell_key(&tab, &cells[i]);
    // The second cell in a session of its own; the third follows the tab.
    let own = h.state_mut().new_db_session("lite");
    h.state_mut().set_cell_seat(&tab, &cells[1], Some(own.clone()));
    h.state_mut().run_cells(&ctx, None);
    step_until(&mut h, "the cell apart is done", |a| a.rt.get(&key(1)).is_some_and(|r| r.run.is_none() && !r.results.is_empty()));
    let st = h.state();
    assert!(st.rt[&key(0)].run.is_some(), "the slow one still runs");
    assert!(st.rt[&key(2)].run.is_some(), "the third waits in the common session");
    assert_eq!(st.rt[&key(1)].results[0].table.rows[0][0].as_deref(), Some("42"));
    assert_eq!(st.live["lite"].seats.len(), 2);
    assert_eq!(st.seat_runs("lite", "").len(), 2);
    let users = st.seat_users("lite");
    assert!(users[&own].iter().any(|u| u.cell.as_deref() == Some(cells[1].as_str())), "{users:?}");
    assert!(users[""].iter().any(|u| u.tab == tab && u.cell.is_none() && u.running), "{users:?}");
    // The sessions in the side panel.
    h.state_mut().session.side_sessions = true;
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "sessions-running");
    h.state_mut().cancel();
    settle(&mut h);
    assert!(h.state().rt[&key(0)].last_run.is_some_and(|r| r.1), "stopped");

    // Another tab in the first one's session waits; in its own it doesn't.
    h.state_mut().run_cells(&ctx, Some(cells[0].clone()));
    h.state_mut().new_tab(Some("Вторая".into()), "select 1 as one;".into(), None);
    let second = h.state().tab().id.clone();
    let apart = h.state_mut().new_db_session("lite");
    h.state_mut().set_tab_seat(&second, Some(apart.clone()));
    for _ in 0..3 {
        h.step();
    }
    h.state_mut().run(&ctx, true, false);
    step_until(&mut h, "the second tab is done", |a| a.rt.get(&second).is_some_and(|r| r.run.is_none() && !r.results.is_empty()));
    assert!(h.state().rt[&key(0)].run.is_some());
    assert_eq!(h.state().db_session(&apart).unwrap().name, "Сессия 3");
    shot(&mut h, "sessions-tab");
    // The toolbar's menu of sessions.
    h.get_by_label("⇄ Сессия 3").click();
    for _ in 0..4 {
        h.step();
    }
    assert!(h.query_by_label_contains("Своя новая сессия").is_some());
    shot(&mut h, "sessions-menu");
    self::key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    // The common one opened anew: the slow query there ends.
    h.state_mut().restart_seat("lite", "");
    step_until(&mut h, "the restarted one's free", |a| a.rt[&key(0)].run.is_none());
    assert!(h.state().live["lite"].seats.contains_key(""));
    h.state_mut().session.workspaces[0].active = 0;
    h.step();
    h.state_mut().run_cells(&ctx, Some(cells[2].clone()));
    settle(&mut h);
    assert_eq!(h.state().rt[&key(2)].results[0].table.rows[0][0].as_deref(), Some("7"), "the new one works");
    h.state_mut().run_cells(&ctx, Some(cells[0].clone()));
    h.state_mut().session.workspaces[0].active = 2;
    h.step();
    // Back to the common one: the session nobody's in is closed and gone.
    h.state_mut().set_tab_seat(&second, None);
    h.step();
    h.step();
    assert!(!h.state().live["lite"].seats.contains_key(&apart));
    assert!(h.state().db_session(&apart).is_none());
    // A closed tab's cells stop with it.
    h.state_mut().close_tab(0, 0);
    step_until(&mut h, "nothing runs", |a| a.running().0 == 0 && a.live["lite"].common().worker.busy_since().is_none());
}

#[test]
fn a_session_keeps_its_transaction() {
    let (mut h, _g) = harness("seat-tx", "update orders set note = 'apart' where id = 1;\n", false);
    let ctx = h.ctx.clone();
    let tab = h.state().tab().id.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    let sid = h.state_mut().new_db_session("lite");
    h.state_mut().set_tab_seat(&tab, Some(sid.clone()));
    h.state_mut().tx_seat("lite", &sid, crate::db::TxOp::Auto(false));
    settle(&mut h);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let l = &h.state().live["lite"];
    assert!(l.seats[&sid].pending && !l.common().pending, "only that session");
    // The tab gone to the common one: the session stays for its changes.
    h.state_mut().set_tab_seat(&tab, None);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.state().live["lite"].seats.contains_key(&sid), "kept: uncommitted");
    assert!(h.state().db_session(&sid).is_some());
    h.state_mut().session.side_sessions = true;
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "sessions-pending");
    // Disconnecting asks about it.
    h.state_mut().leave(&ctx, "lite", crate::app::TxThen::Disconnect);
    assert_eq!(h.state().tx_ask.as_ref().unwrap().0, vec![("lite".to_string(), sid.clone())]);
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "sessions-ask");
    h.state_mut().tx_ask = None;
    // Committed from the list: then it's closed.
    h.state_mut().finish_seat("lite", &sid, true);
    step_until(&mut h, "closed", |a| a.db_session(&sid).is_none() && !a.live["lite"].seats.contains_key(&sid));
    let db = rusqlite::Connection::open(&h.state().live["lite"].spec.database).unwrap();
    let note: Option<String> = db.query_row("select note from orders where id = 1", [], |r| r.get(0)).unwrap();
    assert_eq!(note.as_deref(), Some("apart"));
}

#[test]
fn sessions_on_postgres() {
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let text = "-- %%\n-- @set n = 5\ncreate temp table zz_seat as select :n as n;\n-- %%\nselect &n + 1 as next;\n-- %%\nselect pg_backend_pid() as pid, n from zz_seat;\n";
    let (mut h, _g) = harness("seats-pg", text, true);
    let ctx = h.ctx.clone();
    h.state_mut().tab_mut().conn = Some("pg".into());
    h.state_mut().toggle_notebook();
    h.step();
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let key = |i: usize| crate::app::App::cell_key(&tab, &cells[i]);
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    h.state_mut().run_cells(&ctx, Some(cells[0].clone()));
    settle(&mut h);
    // A cell in another session: the variable reaches it, the temporary
    // table doesn't.
    let own = h.state_mut().new_db_session("pg");
    h.state_mut().set_cell_seat(&tab, &cells[1], Some(own.clone()));
    h.state_mut().set_cell_seat(&tab, &cells[2], Some(own.clone()));
    h.state_mut().run_cells(&ctx, Some(cells[1].clone()));
    settle(&mut h);
    let rt = &h.state().rt[&key(1)];
    assert_eq!(rt.results.first().map(|r| r.table.rows[0][0].clone()), Some(Some("6".into())), "{:?}", rt.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    h.state_mut().run_cells(&ctx, Some(cells[2].clone()));
    settle(&mut h);
    assert!(h.state().rt[&key(2)].results.is_empty(), "the temp table is the common session's");
    // Back as the tab: there it is.
    h.state_mut().set_cell_seat(&tab, &cells[2], None);
    h.state_mut().run_cells(&ctx, Some(cells[2].clone()));
    settle(&mut h);
    let rt = &h.state().rt[&key(2)];
    assert_eq!(rt.results.first().map(|r| r.table.rows[0][1].clone()), Some(Some("5".into())), "{:?}", rt.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    shot(&mut h, "sessions-pg");
}

/// A script's last statement keeps its cursor: more rows on demand, as
/// with a plain query; ended in a loop, it doesn't.
#[test]
fn more_rows_after_a_script() {
    let q = "with recursive g(x) as (select 1 union all select x + 1 from g where x < &n) select x from g";
    for (text, open) in [(format!("-- @set n = 3000\n{q}"), true), (format!("-- @set n = 3000\n-- @if n > 1\n{q}\n-- @end if"), true), (format!("-- @set n = 3000\n-- @for i in 1..1\n{q}\n-- @end for"), false)] {
        let (mut h, _g) = harness("more-script", &text, false);
        let ctx = h.ctx.clone();
        h.state_mut().run(&ctx, true, false);
        settle(&mut h);
        let id = h.state().tab().id.clone();
        let n = |h: &Harness<'static, App>| h.state().rt[&id].results.last().map(|r| (r.table.rows.len(), r.cursor.is_some())).unwrap_or_default();
        let (first, cursor) = n(&h);
        assert!(first > 0 && first < 3000, "{text}: {first}");
        assert_eq!(cursor, open, "{text}: {:?}", h.state().rt[&id].log.iter().map(|l| &l.text).collect::<Vec<_>>());
        if !open {
            continue;
        }
        h.get_by_label_contains("Ещё").click();
        for _ in 0..200 {
            h.step();
            if n(&h).0 > first {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(n(&h).0 > first, "{text}: more came");
        // The script's variables are kept as after any run.
        assert!(h.state().rt[&id].run.is_none(), "it's done");
    }
}

/// `@var x = query … @end query`: its rows read for a loop, its text (or
/// its rows) put in a later query by `&{x | sql}`.
#[test]
fn query_block_in_a_script() {
    let text = "-- @var big = query\nselect customer_id, sum(total) as s\n  from orders\n group by customer_id\n-- @end query\nselect c.name, b.s from customers c join (&{big | sql}) b on b.customer_id = c.id order by 1;\n-- @for r in big\n-- @print(r.customer_id, ': ', r.s)\n-- @end for\nselect count(*) as n from (&{big | sql rows}) x;\n";
    let (mut h, _g) = harness("query-block", text, false);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, true, false);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let rt = &h.state().rt[&id];
    let log: Vec<&String> = rt.log.iter().map(|l| &l.text).collect();
    assert_eq!(rt.results.len(), 2, "{log:?}");
    // The join over the query's own text, then a count over its rows.
    assert!(rt.results[0].table.rows.len() > 1, "{log:?}");
    assert!(log.iter().any(|l| l.contains("join (select customer_id, sum(total) as s")), "{log:?}");
    assert!(log.iter().any(|l| l.contains("from (select") && l.contains("union all")), "{log:?}");
    let printed: Vec<&String> = rt.output.iter().map(|l| &l.text).collect();
    assert!(!printed.is_empty() && printed.iter().all(|p| p.contains(": ")), "{printed:?}");
    let n = rt.results[1].table.rows[0][0].clone().unwrap();
    assert_eq!(n, printed.len().to_string());
    shot(&mut h, "query-block");
}

/// A whole schema dragged from the tree onto a board: its tables with
/// their foreign keys' links; the grid; fields folded into the tail.
#[test]
fn board_whole_schema() {
    use crate::board::Kind as B;
    if std::env::var("ZAPROS_TEST_PG").is_err() {
        return;
    }
    let (mut h, _g) = harness("board-schema", "select 1;\n", true);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "pg", None);
    settle(&mut h);
    // (The keys come just after the tables.)
    for _ in 0..400 {
        h.step();
        if !h.state().hints_of(Some("pg")).keys.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!h.state().hints_of(Some("pg")).keys.is_empty(), "keys loaded");
    let id = h.state_mut().new_board();
    h.state_mut().open_nodes.insert(("pg".into(), vec![]));
    settle(&mut h);
    let canvas: egui::Rect = h.ctx.data(|d| d.get_temp(egui::Id::new("board-canvas"))).unwrap();
    let public = h.query_all_by_label("public").last().expect("the schema in the library's tree").rect().center();
    drag_to(&mut h, public, canvas.center(), 12);
    settle(&mut h);
    settle(&mut h);
    let board = |h: &Harness<'static, App>| h.state().boards.open[&id].board.clone();
    let b = board(&h);
    let table = |b: &crate::board::Board, n: &str| b.items.iter().find(|i| matches!(&i.kind, B::Object { name, .. } if name == n)).cloned().unwrap_or_else(|| panic!("{n} on the board"));
    let (orders, customers) = (table(&b, "orders"), table(&b, "customers"));
    assert!(b.items.iter().any(|i| matches!(&i.kind, B::Zone { title, .. } if title == "public")), "a zone round the schema");
    let auto = h.state().board_ui.auto.1.clone();
    let fk = auto.iter().find(|a| a.fk && a.from == orders.id && a.to == customers.id).unwrap_or_else(|| panic!("{auto:?}"));
    assert_eq!(orders.field_names().unwrap()[fk.from_field.unwrap()], "customer_id");
    // Keys named id: nothing guessed by names.
    assert!(auto.iter().all(|a| a.fk), "{auto:?}");
    shot(&mut h, "board-schema");
    // The grid: everything on it.
    h.get_by_label("Сетка").click();
    settle(&mut h);
    for it in &board(&h).items {
        assert!(it.rect.iter().all(|v| v % crate::board::GRID == 0.0), "{:?}", it.rect);
    }
    // Orders: only its keys and links; the rest in the tail, which opens.
    let at = |h: &Harness<'static, App>, w: egui::Pos2| {
        let b = &h.state().boards.open[&id].board;
        canvas.min + (w.to_vec2() - egui::vec2(b.pan[0], b.pan[1])) * b.zoom
    };
    let o = table(&board(&h), "orders");
    let p = at(&h, egui::pos2(o.rect[0] + 30.0, o.rect[1] + 8.0));
    click_at(&mut h, p, egui::PointerButton::Secondary);
    settle(&mut h);
    h.get_by_label("Только ключи и связи").click();
    settle(&mut h);
    let o = table(&board(&h), "orders");
    assert!(!o.fold.hidden.is_empty() && !o.fold.hidden.contains(&"customer_id".to_string()) && !o.fold.hidden.contains(&"id".to_string()), "{:?}", o.fold);
    let tail = o.tail_rect().expect("a tail");
    // A table without guesses by names: its link from orders stays (a key's).
    h.get_by_label_contains("Связи 2/2").click();
    settle(&mut h);
    shot(&mut h, "board-schema-links");
    h.get_by_label_contains("По именам полей").click();
    settle(&mut h);
    assert!(!board(&h).name_links);
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    settle(&mut h);
    assert_eq!(h.state().board_ui.auto.1.len(), 1);
    shot(&mut h, "board-schema-folded");
    for _ in 0..50 {
        h.step();
    }
    let p = at(&h, tail.center());
    click_at(&mut h, p, egui::PointerButton::Primary);
    settle(&mut h);
    assert!(table(&board(&h), "orders").fold.open, "the tail opened");
}

/// A big schema on a board (600 tables, 1800 links): frames stay quick
/// while the links' ways are found bit by bit; all picked and deleted.
#[test]
fn board_big_schema_stays_quick() {
    use crate::board::{Field, Kind as B};
    let (mut h, _g) = harness("board-big", "select 1;\n", false);
    let id = h.state_mut().new_board();
    settle(&mut h);
    {
        let b = &mut h.state_mut().boards.open.get_mut(&id).unwrap().board;
        let n = 600;
        for k in 0..n {
            let mut fields = vec![Field { name: format!("t{k}_id"), key: true, ..Default::default() }];
            for j in 1..4 {
                fields.push(Field { name: format!("t{}_id", (k * 7 + j * 13) % n), ..Default::default() });
            }
            for j in 0..8 {
                fields.push(Field { name: format!("f{j}"), ..Default::default() });
            }
            let (x, y) = ((k % 25) as f32 * 300.0, (k / 25) as f32 * 320.0);
            b.add(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(240.0, 10.0)), [1, 2, 3], B::Entity { name: format!("t{k}"), fields, note: String::new() });
        }
        b.fit_heights();
        // All of it on the screen.
        b.zoom = 0.1;
    }
    let mut slowest = Duration::ZERO;
    for _ in 0..20 {
        let t = std::time::Instant::now();
        h.step();
        slowest = slowest.max(t.elapsed());
    }
    assert_eq!(h.state().board_ui.auto.1.len(), 1800);
    eprintln!("slowest frame {slowest:?}");
    assert!(slowest < Duration::from_millis(1500), "{slowest:?}");
    // Picked all, deleted: gone at once.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.step();
    let t = std::time::Instant::now();
    h.key_press(egui::Key::Delete);
    h.step();
    h.step();
    assert!(t.elapsed() < Duration::from_millis(3000), "{:?}", t.elapsed());
    assert!(h.state().boards.open[&id].board.items.is_empty());
}

/// Thousands of tables (a SQLite base, foreign keys and names linking
/// them) dragged whole onto a board: it comes quickly, frames stay
/// quick, zoomed out too; all of it deleted at once.
#[test]
fn board_thousands_of_tables() {
    let n: usize = std::env::var("ZAPROS_BIG_BOARD").ok().and_then(|v| v.parse().ok()).unwrap_or(3000);
    let (mut h, _g) = harness("board-thousands", "select 1;\n", false);
    let db = dir("board-thousands").join("big.db");
    let _ = std::fs::remove_file(&db);
    {
        let mut c = rusqlite::Connection::open(&db).unwrap();
        let tx = c.transaction().unwrap();
        for k in 0..n {
            let fk = (k * 7 + 13) % n;
            let by_name = (k * 11 + 5) % n;
            tx.execute_batch(&format!("create table t{k} (t{k}_id integer primary key, parent int references t{fk}(t{fk}_id), main_t{by_name}_id int, a text, b text, c int, d int, e real, f text, g text, h int);")).unwrap();
        }
        tx.commit().unwrap();
    }
    let spec = Spec { id: "big".into(), name: "big.db".into(), kind: Kind::Sqlite, database: db.to_string_lossy().into_owned(), ..Default::default() };
    h.state_mut().conns.list.push(spec);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "big", None);
    for _ in 0..2000 {
        h.step();
        let hs = h.state().hints_of(Some("big"));
        if hs.rels.len() >= n && !hs.keys.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(h.state().hints_of(Some("big")).rels.len(), n);
    let t = std::time::Instant::now();
    crate::board_ui::schema_to_board(h.state_mut(), "big", None);
    let put = t.elapsed();
    let id = h.state().boards.last.clone().unwrap();
    let tables = h.state().boards.open[&id].board.items.iter().filter(|i| i.table_name().is_some()).count();
    assert_eq!(tables, n);
    let frame = |h: &mut Harness<'static, App>, k: usize| {
        let mut slowest = Duration::ZERO;
        for _ in 0..k {
            let t = std::time::Instant::now();
            h.step();
            slowest = slowest.max(t.elapsed());
        }
        slowest
    };
    // (The first frames: the board opens, fits itself.)
    let first = frame(&mut h, 3);
    let fit = frame(&mut h, 20);
    shot(&mut h, "board-thousands");
    let auto = h.state().board_ui.auto.1.len();
    // Closer: a corner of it.
    h.state_mut().boards.open.get_mut(&id).unwrap().board.zoom = 1.0;
    let close = frame(&mut h, 20);
    h.state_mut().board_ui.sel.clear();
    let picked_none = frame(&mut h, 10);
    // The ways all found meanwhile; then panning (a frame each).
    frame(&mut h, 200);
    let pan = {
        let mut slowest = Duration::ZERO;
        for k in 0..20 {
            h.state_mut().boards.open.get_mut(&id).unwrap().board.pan[0] += 30.0 * k as f32;
            let t = std::time::Instant::now();
            h.step();
            slowest = slowest.max(t.elapsed());
        }
        slowest
    };
    eprintln!("n={n} links={auto} put={put:?} first={first:?} all-in-view={fit:?} close={close:?} unpicked={picked_none:?} pan={pan:?}");
    assert!(auto >= n, "{auto}");
    let limit = Duration::from_millis(if cfg!(debug_assertions) { 2500 } else { 150 });
    assert!(put < limit * 4, "put {put:?}");
    for d in [fit, close, picked_none, pan] {
        assert!(d < limit, "n={n} put={put:?} all-in-view={fit:?} close={close:?} unpicked={picked_none:?} pan={pan:?}");
    }
    // All picked and deleted: at once.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
    h.step();
    let t = std::time::Instant::now();
    h.key_press(egui::Key::Delete);
    h.step();
    h.step();
    let del = t.elapsed();
    eprintln!("deleted in {del:?}");
    assert!(h.state().boards.open[&id].board.items.is_empty());
    assert!(del < limit * 2, "{del:?}");
}

/// A table's key dots: each key its own colour (one chosen too); a dot
/// clicked turns its links off and on; a field clicked lights its links;
/// a dot dragged to another table draws a link.
#[test]
fn board_key_dots() {
    use crate::board::{Field, Kind as B};
    let (mut h, _g) = harness("board-dots", "select 1;\n", false);
    let id = h.state_mut().new_board();
    settle(&mut h);
    let (subs, pay, clnt) = {
        let b = &mut h.state_mut().boards.open.get_mut(&id).unwrap().board;
        let f = |n: &str, key: bool| Field { name: n.into(), key, ..Default::default() };
        let mut add = |x: f32, y: f32, name: &str, fields: Vec<Field>| b.add(egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(220.0, 10.0)), [92, 140, 230], B::Entity { name: name.into(), fields, note: String::new() });
        let subs = add(0.0, 0.0, "subs", vec![f("subs_id", true), f("name", false)]);
        let clnt = add(0.0, 220.0, "clnt", vec![f("clnt_id", true), f("name", false)]);
        let pay = add(420.0, 0.0, "pay", vec![f("pay_id", true), f("main_subs_id", false), f("clnt_id", false), f("amount", false)]);
        b.fit_heights();
        b.pan = [-40.0, -40.0];
        b.zoom = 1.0;
        (subs, pay, clnt)
    };
    for _ in 0..5 {
        h.step();
    }
    let board = |h: &Harness<'static, App>| h.state().boards.open[&id].board.clone();
    let auto = h.state().board_ui.auto.1.clone();
    let by = |k: &str| auto.iter().find(|a| a.key_name == k).cloned().unwrap_or_else(|| panic!("{k}: {auto:?}"));
    let (ls, lc) = (by("subs_id"), by("clnt_id"));
    assert_eq!((ls.from, ls.to, lc.from, lc.to), (pay, subs, pay, clnt));
    let b = board(&h);
    assert_ne!(b.key_color("subs_id"), b.key_color("clnt_id"), "each key its colour");
    assert_eq!(crate::board::key_color_of("subs_id"), crate::board::key_color_of("subs_id"));
    let canvas: egui::Rect = h.ctx.data(|d| d.get_temp(egui::Id::new("board-canvas"))).unwrap();
    let at = |h: &Harness<'static, App>, w: egui::Pos2| {
        let b = &h.state().boards.open[&id].board;
        canvas.min + (w.to_vec2() - egui::vec2(b.pan[0], b.pan[1])) * b.zoom
    };
    let p = board(&h).item(pay).cloned().unwrap();
    // pay.main_subs_id's dot: its link off, then on again.
    let dot = at(&h, egui::pos2(p.rect[0] + 10.0, p.row_y(1)));
    click_at(&mut h, dot, egui::PointerButton::Primary);
    h.step();
    assert_eq!(board(&h).item(pay).unwrap().fold.no_links, vec!["main_subs_id".to_string()]);
    assert!(h.state().board_ui.auto.1.iter().find(|a| a.key_name == "subs_id").unwrap().off);
    assert!(!h.state().board_ui.auto.1.iter().find(|a| a.key_name == "clnt_id").unwrap().off);
    shot(&mut h, "board-dots-off");
    click_at(&mut h, dot, egui::PointerButton::Primary);
    h.step();
    assert!(board(&h).item(pay).unwrap().fold.no_links.is_empty());
    // The field clka: its links lit; again: not.
    let field = at(&h, egui::pos2(p.rect[0] + 80.0, p.row_y(2)));
    assert!(h.state().board_ui.win.is_none(), "a dot clicked twice: no window");
    click_at(&mut h, field, egui::PointerButton::Primary);
    h.step();
    assert_eq!(h.state().board_ui.hl, Some((pay, 2)));
    shot(&mut h, "board-dots-lit");
    for _ in 0..40 {
        h.step();
    }
    click_at(&mut h, field, egui::PointerButton::Primary);
    h.step();
    assert_eq!(h.state().board_ui.hl, None);
    // A chosen colour for a key.
    h.state_mut().boards.open.get_mut(&id).unwrap().board.key_colors.insert("clnt_id".into(), [1, 2, 3]);
    h.step();
    assert_eq!(board(&h).key_color("clnt_id"), [1, 2, 3]);
    // Dragged from pay.amount's place… (no dot there: moves the table); from
    // clnt's key dot to pay's amount: a link.
    let c = board(&h).item(clnt).cloned().unwrap();
    let from = at(&h, egui::pos2(c.rect[0] + 10.0, c.row_y(0)));
    let to = at(&h, egui::pos2(p.rect[0] + 80.0, p.row_y(3)));
    drag_to(&mut h, from, to, 10);
    let b = board(&h);
    assert_eq!(b.links.len(), 1, "{:?}", b.links);
    let l = &b.links[0];
    assert_eq!((l.from, l.from_field, l.to, l.to_field), (clnt, Some(0), pay, Some(3)));
    assert_eq!(b.item(clnt).unwrap().rect, c.rect, "the table stayed");
    assert_eq!(h.state().board_ui.tool, crate::board_ui::Tool::Select);
}

/// A dashboard: tiles from tabs' queries run and drawn as their charts
/// say; one with two queries refused; tiles moved (the others make room,
/// Tetris-like) and sized on the grid.
#[test]
fn dashboard_tiles() {
    use crate::dash::{Chart, Source, Tile};
    let (mut h, _g) = harness("dash", "select 1;\n", false);
    // Sources: tabs on the SQLite base.
    let queries = [
        ("by kind", "select case when total > 500 then 'big' when total > 100 then 'mid' else 'small' end as kind, count(*) as n, sum(total) as sum from orders group by 1 order by 2 desc"),
        ("by customer", "select c.name, sum(o.total) as total, count(*) as orders from customers c join orders o on o.customer_id = c.id where c.id <= 12 group by c.name order by c.id"),
        ("total", "select sum(total) as revenue from orders union all select sum(total) * 0.9 from orders"),
        ("two", "select 1; select 2"),
    ];
    let mut ids = Vec::new();
    for (title, q) in queries {
        h.state_mut().new_tab(Some(title.into()), q.into(), Some("lite".into()));
        ids.push(h.state().tab().id.clone());
    }
    let dash = h.state_mut().new_dash();
    let src = |k: usize| Source { tab: ids[k].clone(), cell: None };
    let tiles = {
        let d = h.state_mut().dashes.get(&dash).unwrap();
        let mut v = Vec::new();
        for (k, chart, w, hh) in [(1, Chart::Bars, 6, 4), (0, Chart::Pie, 3, 4), (2, Chart::Number, 3, 2), (1, Chart::Line, 6, 3), (0, Chart::HBars, 3, 3), (2, Chart::Gauge, 3, 3), (1, Chart::Table, 6, 3), (3, Chart::Line, 3, 2)] {
            v.push(d.add(Tile { w, h: hh, chart, source: src(k), ..Default::default() }));
        }
        v
    };
    // Run on opening; wait for them all.
    for _ in 0..400 {
        h.step();
        let done = tiles.iter().take(7).all(|t| h.state().rt.get(&crate::dash::key(&dash, *t)).is_some_and(|r| r.run.is_none() && !r.results.is_empty()));
        if done {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    for t in tiles.iter().take(7) {
        let r = h.state().rt.get(&crate::dash::key(&dash, *t)).unwrap_or_else(|| panic!("tile {t} ran"));
        assert!(!r.results.is_empty(), "tile {t}: {:?}", r.log.iter().map(|l| &l.text).collect::<Vec<_>>());
    }
    // Each tile in a session of its own, apart from the tabs' and one
    // another's.
    {
        let l = &h.state().live["lite"];
        for t in tiles.iter().take(7) {
            assert!(l.seats.contains_key(&crate::dash::key(&dash, *t)), "{:?}", l.seats.keys().collect::<Vec<_>>());
        }
    }
    let err = h.state().dash_ui.errors.get(&crate::dash::key(&dash, tiles[7])).cloned().unwrap_or_default();
    assert!(err.contains("один SELECT"), "{err}");
    for _ in 0..5 {
        h.step();
    }
    shot(&mut h, "dash");
    // Tile 0 (6×4 at 0,0) dragged by its head onto the pie's place: the
    // pie and number make room, nothing overlaps.
    let d0 = h.state().dashes.open[&dash].clone();
    let at = |d: &crate::dash::Dash, id: u64| d.tile(id).map(|t| (t.x, t.y, t.w, t.h)).unwrap();
    assert_eq!(at(&d0, tiles[0]), (0, 0, 6, 4));
    let (o, cw, rh): (egui::Pos2, f32, f32) = h.ctx.data(|d| d.get_temp(egui::Id::new("dash-grid"))).unwrap();
    let head = o + egui::vec2(cw * 1.5, 14.0);
    drag_to(&mut h, head, head + egui::vec2(cw * 6.0, 0.0), 12);
    let d1 = h.state().dashes.open[&dash].clone();
    let moved = at(&d1, tiles[0]);
    assert!(moved.0 > 0 && moved.1 == 0, "{moved:?}");
    for a in &d1.tiles {
        for b in &d1.tiles {
            let over = a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;
            assert!(a.id == b.id || !over, "{a:?} {b:?}");
        }
    }
    shot(&mut h, "dash-moved");
    // Sized by its corner: a cell wider and a row taller, on whole cells.
    let t = h.state().dashes.open[&dash].tile(tiles[0]).cloned().unwrap();
    let corner = o + egui::vec2((t.x + t.w) as f32 * cw - 10.0, (t.y + t.h) as f32 * rh - 10.0);
    drag_to(&mut h, corner, corner + egui::vec2(cw, rh), 8);
    let t2 = h.state().dashes.open[&dash].tile(tiles[0]).cloned().unwrap();
    let cols = h.state().dashes.open[&dash].cols;
    assert_eq!((t2.x, t2.w, t2.h), (t.x, (t.w + 1).min(cols - t.x), t.h + 1), "{t:?} → {t2:?}");
    // Settings: by the gear; the chart changed there.
    h.state_mut().dash_ui.win = Some(tiles[1]);
    h.step();
    h.step();
    h.get_by_label("Кольцо").click();
    h.step();
    assert_eq!(h.state().dashes.open[&dash].tile(tiles[1]).unwrap().chart, Chart::Donut);
    shot(&mut h, "dash-settings");
    // The source picked from cards with the queries' first lines.
    h.get_by_label_contains("▾").click();
    h.step();
    h.step();
    shot(&mut h, "dash-source");
    h.get_by_label("📄 by customer").click();
    h.step();
    h.step();
    assert_eq!(h.state().dashes.open[&dash].tile(tiles[1]).unwrap().source.tab, ids[1]);
    // A colour of its own for a series.
    h.state_mut().dashes.get(&dash).unwrap().tile_mut(tiles[0]).unwrap().colors.insert("orders".into(), [230, 80, 160]);
    h.state_mut().dash_ui.win = None;
    // Slower than its interval: marked.
    let k0 = crate::dash::key(&dash, tiles[4]);
    h.state_mut().dashes.get(&dash).unwrap().tile_mut(tiles[4]).unwrap().every = 5;
    h.state_mut().dashes.took.insert(k0.clone(), Duration::from_secs(40));
    h.state_mut().dashes.ran.insert(k0, std::time::Instant::now());
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "dash-slow");
    // The source tabs are marked; closing one asks first.
    assert!(!h.state().dashes.used_by(&ids[2], None).is_empty());
    h.state_mut().ask_close_tabs(0, vec![ids[2].clone()]);
    h.step();
    h.step();
    shot(&mut h, "dash-close-ask");
    h.get_by_label("Отмена").click();
    h.step();
    assert!(h.state().find_tab(&ids[2]).is_some());
    h.state_mut().ask_close_tabs(0, vec![ids[2].clone()]);
    h.step();
    h.get_by_label("Всё равно закрыть").click();
    h.step();
    assert!(h.state().find_tab(&ids[2]).is_none());
    // A tab no dashboard uses: closed at once.
    h.state_mut().new_tab(Some("free".into()), "select 1".into(), None);
    let free = h.state().tab().id.clone();
    h.state_mut().ask_close_tabs(0, vec![free.clone()]);
    assert!(h.state().close_ask.is_none() && h.state().find_tab(&free).is_none());
    // A pie of one row: its columns compared.
    h.state_mut().new_tab(Some("shares".into()), "select 10 as web, 30 as shop, 60 as phone, 'x' as note".into(), Some("lite".into()));
    let shares = h.state().tab().id.clone();
    h.state_mut().open_dash(&dash);
    let pie = h.state_mut().dashes.get(&dash).unwrap().add(Tile { w: 4, h: 4, chart: Chart::Pie, source: Source { tab: shares, cell: None }, ..Default::default() });
    let _ = crate::dash::save(&h.state().dashes.open[&dash]);
    let pk = crate::dash::key(&dash, pie);
    for _ in 0..200 {
        h.step();
        if h.state().rt.get(&pk).is_some_and(|r| r.run.is_none() && !r.results.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    {
        let st = h.state();
        let v = st.rt[&pk].results.last().unwrap();
        let t = st.dashes.open[&dash].tile(pie).unwrap();
        let parts = crate::dash_ui::pie_parts(t, v);
        assert_eq!(parts, vec![("phone".to_string(), 60.0), ("shop".to_string(), 30.0), ("web".to_string(), 10.0)]);
    }
    // Its settings: slices and their columns.
    h.state_mut().dash_ui.win = Some(pie);
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label("по колонкам").is_some() && h.query_by_label("Колонки-доли").is_some());
    shot(&mut h, "dash-pie-columns");
    h.state_mut().dash_ui.win = None;
    // Saved and loaded again.
    h.step();
    let back = crate::dash::load(&dash).unwrap();
    assert_eq!(back.tiles.len(), 9);
    assert_eq!(back.tile(tiles[1]).unwrap().chart, Chart::Donut);
}

/// Dimmed words in the code: a lower UNION side's names, a call's
/// parameters; an optimizer hint's "/*" "*/" hidden off the caret's line.
#[test]
fn inlays_and_hidden_hint_marks() {
    let src = "select /*+ full(o) */ o.id, o.total as amount, substr(o.note, 2, 10) as part\n  from orders o\nunion all\nselect a.id, a.sum, substr(a.note, 1, 5)\n  from archive a;\n\nselect 1;\n";
    let (mut h, _g) = harness("inlays", src, false);
    focus_editor(&mut h, src.len() - 2);
    h.run();
    let id = h.state().tab().id.clone();
    let shown: Vec<(String, String)> = h.state().rt[&id].ed.inlays_shown.iter().map(|i| (src[i.at..].chars().take(6).collect(), i.label.clone())).collect();
    for want in [(", subs", "amount"), ("\n  fro", "part"), ("2, 10)", "from:"), ("10) as", "count:"), ("1, 5)\n", "from:")] {
        assert!(shown.iter().any(|(at, l)| at == want.0 && l == want.1), "{want:?} in {shown:?}");
    }
    shot(&mut h, "inlays");
    // A UNION side's names take no room: the text under them doesn't move.
    let id_ = id.clone();
    let union_room = |h: &Harness<'static, App>| h.state().rt[&id_].ed.inlays_shown.iter().filter(|i| i.call.is_none()).count();
    assert!(union_room(&h) >= 2);
    // The caret in a call: its parameters' names hidden; typing there shows
    // them in a hint over the caret instead.
    let inner = src.find("1, 5)").unwrap() + 1;
    focus_editor(&mut h, inner);
    h.run();
    let shown: Vec<String> = h.state().rt[&id].ed.inlays_shown.iter().filter(|i| i.call.is_some()).map(|i| src[i.at..].chars().take(6).collect()).collect();
    assert!(!shown.iter().any(|s| s == "1, 5)\n"), "{shown:?}");
    assert!(shown.iter().any(|s| s == "2, 10)"), "{shown:?}");
    type_text(&mut h, " ");
    h.run();
    let sig = h.state().rt[&id].ed.sig.clone().expect("a hint while typing");
    assert_eq!((sig.name.as_str(), sig.cur), ("substr", 1));
    shot(&mut h, "inlays-typing");
    // Esc closes it.
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.state().rt[&id].ed.sig.is_none());
    // Turned off: none.
    h.state_mut().settings.inlay_union = false;
    h.state_mut().settings.inlay_params = false;
    h.run();
    assert!(h.state().rt[&id].ed.inlays_shown.is_empty());
}

/// Parameters' names that stay: the caret has a side of them, the keys step
/// over them and delete nothing.
#[test]
fn inlays_that_stay() {
    let none = egui::Modifiers::NONE;
    let src = "select substr(note, 2, 10) from orders;\n";
    let (mut h, _g) = harness("inlays-stay", src, false);
    h.state_mut().settings.inlay_keep = true;
    let id = h.state().tab().id.clone();
    let x = src.find("2,").unwrap();
    let names = |h: &Harness<'static, App>| h.state().rt[&id].ed.inlays_shown.iter().filter(|i| i.call.is_some()).map(|i| i.at).collect::<Vec<_>>();
    let at = |h: &Harness<'static, App>| (h.state().rt[&id].ed.cursor.unwrap().0, h.state().rt[&id].ed.inlay_left.is_some());
    let text = |h: &Harness<'static, App>| h.state().tab().text.clone();
    focus_editor(&mut h, x + 1);
    h.step();
    h.step();
    assert!(names(&h).contains(&x), "shown with the caret in the call: {:?}", names(&h));
    // ← from after the 2: right of the name, left of it, then on.
    let mut seen = Vec::new();
    for _ in 0..3 {
        key(&mut h, egui::Key::ArrowLeft, none);
        seen.push(at(&h));
    }
    assert_eq!(seen, [(x, false), (x, true), (x - 1, false)]);
    // And back.
    seen.clear();
    for k in 0..3 {
        key(&mut h, egui::Key::ArrowRight, none);
        seen.push(at(&h));
        if k < 2 {
            shot(&mut h, if k == 0 { "inlays-stay-left" } else { "inlays-stay-right" });
        }
    }
    assert_eq!(seen, [(x, true), (x, false), (x + 1, false)]);
    key(&mut h, egui::Key::ArrowLeft, none);
    // Backspace right of it: over, then it deletes; the name moves along.
    key(&mut h, egui::Key::Backspace, none);
    assert_eq!((at(&h), text(&h).as_str()), ((x, true), src));
    // Delete left of it: over, then it deletes.
    key(&mut h, egui::Key::Delete, none);
    assert_eq!((at(&h), text(&h).as_str()), ((x, false), src));
    key(&mut h, egui::Key::Backspace, none);
    key(&mut h, egui::Key::Backspace, none);
    assert_eq!((at(&h), text(&h)), ((x - 1, true), src.replace("note, 2", "note,2")));
    type_text(&mut h, " ");
    assert_eq!((at(&h), text(&h).as_str()), ((x, true), src));
    key(&mut h, egui::Key::Delete, none);
    type_text(&mut h, "1");
    assert_eq!((at(&h), text(&h)), ((x + 1, false), src.replace("2,", "12,")));
    key(&mut h, egui::Key::Delete, none);
    assert_eq!(text(&h), src.replace("2,", "1,"));
    // With a pick, the keys are the usual ones.
    key(&mut h, egui::Key::ArrowLeft, egui::Modifiers::SHIFT);
    key(&mut h, egui::Key::Backspace, none);
    assert_eq!(text(&h), src.replace("2,", ","));
    // The mouse: the half of the name clicked says the side; it stays there.
    h.state_mut().tab_mut().text = src.into();
    focus_editor(&mut h, 0);
    h.step();
    h.step();
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let (cw, rh) = h.ctx.fonts_mut(|f| (f.glyph_width(&font, '0'), f.row_height(&font)));
    for (dx, left) in [(10.0, true), (5.0 * cw * 0.85 + 6.0, false)] {
        let pos = egui::pos2(r.left() + x as f32 * cw + dx, r.top() + 4.0 + rh / 2.0);
        h.input_mut().events.push(egui::Event::PointerMoved(pos));
        h.step();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: none });
            h.step();
        }
        h.step();
        assert_eq!(at(&h), (x, left), "clicked {dx} into it");
        assert!(names(&h).contains(&x));
    }
    // Hiding, as before: gone in the caret's call, the keys the usual ones.
    h.state_mut().settings.inlay_keep = false;
    h.step();
    h.step();
    assert!(!names(&h).contains(&x));
    key(&mut h, egui::Key::Backspace, none);
    assert_eq!(text(&h), src.replace("note, 2", "note,2"));
}

/// Left alone (or only looked at), the window marks nothing to write.
#[test]
fn idle_frames_write_nothing() {
    let src = "select 1;\n";
    let (mut h, _g) = harness("idle", src, false);
    focus_editor(&mut h, 3);
    h.run();
    h.state_mut().dirty = false;
    for _ in 0..30 {
        h.step();
    }
    // The mouse moved over the text, the caret moved: nothing either.
    h.hover_at(egui::pos2(400.0, 130.0));
    h.run();
    focus_editor(&mut h, 5);
    h.run();
    assert!(!h.state().dirty);
}

/// A model's server that answers each request with the next of `replies`
/// (Ollama's stream); the requests' bodies kept.
fn fake_model(replies: Vec<String>) -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    let got = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let g = got.clone();
    std::thread::spawn(move || {
        let mut k = 0;
        for s in l.incoming() {
            let Ok(mut s) = s else { break };
            let mut r = std::io::BufReader::new(s.try_clone().unwrap());
            let mut len = 0;
            let mut first = String::new();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                if first.is_empty() {
                    first = line.clone();
                }
                if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    len = v.trim().parse().unwrap_or(0);
                }
            }
            let mut body = vec![0; len];
            r.read_exact(&mut body).ok();
            // (What the model is: a window and tools.)
            if first.contains("/api/show") {
                let b = r#"{"model_info":{"x.context_length":32768},"capabilities":["completion","tools"]}"#;
                write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len()).ok();
                continue;
            }
            // (Embeddings: by the words in each text, so alike texts are near.)
            if first.contains("/api/embed") {
                let j: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
                let vecs: Vec<Vec<f32>> = j["input"].as_array().into_iter().flatten().map(|t| fake_embedding(t.as_str().unwrap_or(""))).collect();
                let b = serde_json::json!({"embeddings": vecs}).to_string();
                write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{b}", b.len()).ok();
                continue;
            }
            g.lock().unwrap().push(String::from_utf8_lossy(&body).to_string());
            k += 1;
            let k = k - 1;
            let reply = replies.get(k).cloned().unwrap_or_else(|| "{\"message\":{\"content\":\"?\"},\"done\":true}\n".into());
            write!(s, "HTTP/1.1 200 OK\r\ncontent-type: application/x-ndjson\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).ok();
        }
    });
    (url, got)
}

fn fake_embedding(text: &str) -> Vec<f32> {
    use std::hash::{Hash, Hasher};
    let mut v = vec![0.0f32; 64];
    for w in text.to_lowercase().split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().count() >= 3) {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        w.hash(&mut h);
        v[(h.finish() % 64) as usize] += 1.0;
    }
    v
}

fn ai_wait(h: &mut Harness<'static, App>) {
    for _ in 0..600 {
        h.step();
        if !h.state().ai.busy() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the AI's turn didn't end");
}

/// The chat: the model reads the tab, fixes it (the place marked, taken
/// back by the bar), answers; running a query only when allowed.
#[test]
fn ai_chat_reads_edits_and_runs() {
    let src = "select 1;\nselect * from orderz;\n";
    let (mut h, _g) = harness("ai", src, false);
    let call = |name: &str, args: &str| format!("{{\"message\":{{\"content\":\"\",\"tool_calls\":[{{\"function\":{{\"name\":\"{name}\",\"arguments\":{args}}}}}]}},\"done\":true}}\n");
    let (url, got) = fake_model(vec![
        call("read_tab", "{}"),
        call("edit_tab", r#"{"edits":[{"find":"orderz","replace":"orders"}]}"#),
        "{\"message\":{\"content\":\"Исправил **опечатку**: \"},\"done\":false}\n{\"message\":{\"content\":\"`orderz` → `orders`.\"},\"done\":true}\n".into(),
        call("run_sql", r#"{"sql":"select 2 as x"}"#),
        "{\"message\":{\"content\":\"Готово.\"},\"done\":true}\n".into(),
        call("run_sql", r#"{"sql":"select 3 as y"}"#),
        "{\"message\":{\"content\":\"Готово.\"},\"done\":true}\n".into(),
        call("run_sql", r#"{"sql":"select 4 as z"}"#),
        "{\"message\":{\"content\":\"Готово.\"},\"done\":true}\n".into(),
    ]);
    h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url, model: "test".into() }];
    h.state_mut().settings.ai_provider = "p".into();
    crate::ai_ui::send(h.state_mut(), "почини".into());
    ai_wait(&mut h);
    assert!(got.lock().unwrap()[0].contains(r#""num_ctx":16384"#), "a bigger window asked of Ollama");
    // A whole new text asked together with the read (written unseen): refused.
    let both = "{\"message\":{\"content\":\"\",\"tool_calls\":[{\"function\":{\"name\":\"read_tab\",\"arguments\":{}}},{\"function\":{\"name\":\"edit_tab\",\"arguments\":{\"text\":\"junk\"}}}]},\"done\":true}\n";
    let (url2, _) = fake_model(vec![both.into(), "{\"message\":{\"content\":\"ok\"},\"done\":true}\n".into()]);
    {
        let before = h.state().tab().text.clone();
        // (A new talk: nothing seen yet.)
        h.state_mut().ai.seen.clear();
        let hist = h.state().ai.history.len();
        let url0 = std::mem::replace(&mut h.state_mut().settings.ai_providers[0].url, url2);
        crate::ai_ui::send(h.state_mut(), "ещё".into());
        ai_wait(&mut h);
        let st = h.state();
        assert_eq!(st.tab().text, before, "not replaced unseen");
        assert!(st.ai.history[hist..].iter().any(|m| m.text.starts_with("Error: read_tab first")));
        h.state_mut().settings.ai_providers[0].url = url0;
        h.state_mut().ai.history.truncate(hist);
    }
    let id = h.state().tab().id.clone();
    {
        let st = h.state();
        assert_eq!(st.tab().text, "select 1;\nselect * from orders;\n");
        let roles: Vec<_> = st.ai.history.iter().map(|m| m.role).collect();
        use crate::ai::Role::*;
        assert_eq!(roles, vec![User, Assistant, Tool, Assistant, Tool, Assistant], "{:?}", st.ai.notes);
        assert!(st.ai.history[2].text.contains("orderz"), "read_tab gave the text");
        assert!(st.ai.history[5].text.contains("опечатку"));
        assert!(st.rt[&id].ai_edit.is_some());
        assert!(!st.rt[&id].ed.ai_marks.is_empty());
    }
    // What was sent: the tools (no run_sql: not allowed), the tab's text back.
    {
        let g = got.lock().unwrap();
        assert!(g[0].contains("\"read_tab\"") && !g[0].contains("\"run_sql\""));
        assert!(g[1].contains("orderz") && g[1].contains("\"tool\""));
    }
    h.run();
    shot(&mut h, "ai-chat");
    // Taken back by the bar.
    h.get_by_label("↶ Вернуть как было").click();
    h.run();
    assert_eq!(h.state().tab().text, src);
    assert!(h.state().rt[&id].ai_edit.is_none());
    // Running asked while not allowed: refused.
    crate::ai_ui::send(h.state_mut(), "выполни".into());
    ai_wait(&mut h);
    let refused = h.state().ai.history.iter().rev().find(|m| m.role == crate::ai::Role::Tool).unwrap().text.clone();
    assert!(refused.contains("isn't allowed"), "{refused}");
    // Allowed: run in a session of its own, the rows given back.
    h.state_mut().settings.ai_run = true;
    crate::ai_ui::send(h.state_mut(), "выполни".into());
    ai_wait(&mut h);
    let rows = h.state().ai.history.iter().rev().find(|m| m.role == crate::ai::Role::Tool).unwrap().text.clone();
    assert!(rows.contains('y') && rows.contains('3'), "{rows}");
    assert!(got.lock().unwrap().last().unwrap().contains("\"run_sql\""));
    // Another: only its own log and rows, not the last one's.
    crate::ai_ui::send(h.state_mut(), "ещё раз".into());
    ai_wait(&mut h);
    let rows2 = h.state().ai.history.iter().rev().find(|m| m.role == crate::ai::Role::Tool).unwrap().text.clone();
    assert!(rows2.contains('z') && !rows2.contains('y') && rows2.matches("1 строк").count() + rows2.matches("1 row").count() <= 1, "{rows2}");
    // The panel hidden and back by its key.
    h.state_mut().ai.open = false;
    h.run();
    assert!(h.query_by_label("➤ Отправить").is_none());
    // Its settings' page.
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), crate::dialogs::AI_PAGE));
    h.run();
    assert!(h.query_by_label("Разрешить модели выполнять запросы и изменять базу").is_some());
    shot(&mut h, "ai-settings");
}

/// With a real model (ZAPROS_TEST_OLLAMA=model): the talk written out to
/// look at; checks only that it ends and the typo is fixed.
#[test]
fn ai_live_ollama() {
    let Ok(model) = std::env::var("ZAPROS_TEST_OLLAMA") else { return };
    let src = "select 1;\nselect * from orderz;\n";
    let (mut h, _g) = harness("ai-live", src, false);
    h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "o".into(), name: "Ollama".into(), api: crate::ai::Api::Ollama, url: String::new(), model }];
    h.state_mut().settings.ai_provider = "o".into();
    let docs = std::env::temp_dir().join(format!("zapros-ai-live-{}", std::process::id()));
    h.state_mut().settings.ai_docs = Some(docs.clone());
    let wait = |h: &mut Harness<'static, App>| {
        let t0 = std::time::Instant::now();
        while h.state().ai.busy() && t0.elapsed().as_secs() < 300 {
            h.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        h.run();
        t0.elapsed().as_secs_f32()
    };
    let dump = |h: &Harness<'static, App>, name: &str| {
        let mut out = String::new();
        for m in &h.state().ai.history {
            out.push_str(&format!("=== {:?} {}\n{}\n", m.role, m.name, m.text));
            for c in &m.calls {
                out.push_str(&format!("  CALL {} {}\n", c.name, c.args));
            }
        }
        for (k, n) in &h.state().ai.notes {
            out.push_str(&format!("!!! after {k}: {n}\n"));
        }
        if let Some(d) = std::env::var_os("ZAPROS_SHOT_DIR") {
            std::fs::write(std::path::Path::new(&d).join(format!("{name}.txt")), &out).ok();
        }
        out
    };
    crate::ai_ui::send(h.state_mut(), "В текущей вкладке в имени таблицы опечатка. Посмотри таблицы базы и исправь код во вкладке.".into());
    let s1 = wait(&mut h);
    let t1 = dump(&h, "ai-live-1");
    shot(&mut h, "ai-live-1");
    eprintln!("turn 1: {s1:.1}s\n{t1}");
    let after = h.state().tab().text.to_lowercase();
    let fixed = after.contains("orders") && !after.contains("orderz") && after.contains("select 1");
    // Running allowed: a question about the data.
    h.state_mut().settings.ai_run = true;
    crate::ai_ui::send(h.state_mut(), "Сколько строк в таблице orders? Выполни запрос.".into());
    let s2 = wait(&mut h);
    let t2 = dump(&h, "ai-live-2");
    eprintln!("turn 2: {s2:.1}s\n{t2}");
    // A document.
    crate::ai_ui::send(h.state_mut(), "Сделай PDF-документ с описанием таблиц этой базы (колонки и ключи).".into());
    let s3 = wait(&mut h);
    let t3 = dump(&h, "ai-live-3");
    shot(&mut h, "ai-live-3");
    eprintln!("turn 3: {s3:.1}s\n{t3}\nfiles: {:?}", h.state().ai.files);
    // A board and a dashboard.
    let boards = h.state().boards.list.len();
    crate::ai_ui::send(h.state_mut(), "Нарисуй доску со схемой этой базы: таблицы и связи.".into());
    let s4 = wait(&mut h);
    let t4 = dump(&h, "ai-live-4");
    shot(&mut h, "ai-live-4");
    eprintln!("turn 4: {s4:.1}s\n{t4}");
    let dashes = h.state().dashes.list.len();
    crate::ai_ui::send(h.state_mut(), "Сделай дашборд: число заказов по клиентам (столбцы) и общая сумма total (число).".into());
    let s5 = wait(&mut h);
    let t5 = dump(&h, "ai-live-5");
    for _ in 0..100 {
        h.step();
        std::thread::sleep(Duration::from_millis(20));
    }
    h.run();
    shot(&mut h, "ai-live-5");
    eprintln!("turn 5: {s5:.1}s\n{t5}\nboards {} → {}, dashboards {} → {}", boards, h.state().boards.list.len(), dashes, h.state().dashes.list.len());
    std::fs::remove_dir_all(&docs).ok();
    assert!(fixed, "the typo not fixed (or the rest lost)");
}

/// The AI's dashboards while it may not run queries: made and changed
/// queries wait for the user; the look and interval change at once. And
/// what the hints know, given to it.
#[test]
fn ai_dashboards_wait_and_schema() {
    use crate::ai::tools::{self, Exec};
    let (mut h, _g) = harness("ai-dash", "select 1;\n", false);
    let call = |name: &str, args: serde_json::Value| crate::ai::Call { id: "c".into(), name: name.into(), args };
    let done = |e: Exec| match e {
        Exec::Done(s) => s,
        Exec::Wait(_) => panic!("waits"),
    };
    // The hints loaded.
    let conn = h.state().tab_conn(h.state().ws(), h.state().tab()).unwrap();
    for _ in 0..300 {
        h.step();
        if !h.state().hints_of(Some(&conn)).rels.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let brief = tools::schema_brief(h.state(), &conn, 6000).expect("a brief");
    assert!(brief.contains("main.orders(id integer, customer_id int") && brief.contains("fk(customer_id)->customers.id"), "{brief}");
    assert!(tools::schema_brief(h.state(), &conn, 20).is_none(), "too long: none");
    let found = done(tools::run(h.state_mut(), &call("search_schema", serde_json::json!({"text": "customer"}))));
    assert!(found.contains("table main.customers") && found.contains("column main.orders.customer_id"), "{found}");
    // Made: waits, nothing run.
    assert!(!h.state().settings.ai_run);
    let made = done(tools::run(h.state_mut(), &call("create_dashboard", serde_json::json!({"name": "D", "tiles": [{"title": "N", "sql": "select count(*) n from orders", "chart": "number"}]}))));
    assert!(made.contains("wait for the user"), "{made}");
    let id = h.state().dashes.list.iter().find(|(_, n)| n == "D").unwrap().0.clone();
    for _ in 0..20 {
        h.step();
    }
    let tile = h.state_mut().dashes.get(&id).unwrap().tiles[0].clone();
    let key = crate::dash::key(&id, tile.id);
    assert!(tile.held && !h.state().rt.contains_key(&key), "not run");
    h.run();
    shot(&mut h, "ai-dash-held");
    assert!(h.query_by_label_contains("ждёт проверки").is_some());
    // Run by the user: from then on as usual.
    h.get_by_label("▶ Запустить").click();
    for _ in 0..200 {
        h.step();
        if h.state().rt.get(&key).is_some_and(|r| r.run.is_none() && !r.results.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!h.state_mut().dashes.get(&id).unwrap().tiles[0].held);
    assert!(h.state().rt.get(&key).is_some_and(|r| !r.results.is_empty()), "ran");
    // Its look and interval: changed, still not held.
    let said = done(tools::run(h.state_mut(), &call("edit_dashboard", serde_json::json!({"dashboard_id": id, "tiles": [{"tile_id": tile.id, "chart": "gauge", "every": 60, "title": "Заказы"}]}))));
    let t2 = h.state_mut().dashes.get(&id).unwrap().tiles[0].clone();
    assert!(!t2.held && t2.every == 60 && t2.chart == crate::dash::Chart::Gauge && t2.title == "Заказы", "{said}");
    // Its query is a cell of the dashboard's own notebook, after its title.
    let cell_of = |app: &crate::app::App, s: &crate::dash::Source| -> String {
        let tb = app.session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == s.tab).unwrap();
        tb.notebook.as_ref().unwrap().cells.iter().find(|c| Some(&c.id) == s.cell.as_ref()).unwrap().text.clone()
    };
    {
        let app = h.state();
        let nb = app.session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == tile.source.tab).unwrap();
        assert_eq!(crate::ui::tab_title(nb), "📊 D");
        assert!(nb.is_notebook() && tile.source.cell.is_some());
        let cells = &nb.notebook.as_ref().unwrap().cells;
        assert_eq!(cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["### N", "select count(*) n from orders"]);
    }
    // Its query: held again, changed in that cell.
    let said = done(tools::run(h.state_mut(), &call("edit_dashboard", serde_json::json!({"dashboard_id": id, "tiles": [{"tile_id": tile.id, "sql": "select sum(total) from orders"}]}))));
    assert!(said.contains("waits"), "{said}");
    assert!(h.state_mut().dashes.get(&id).unwrap().tiles[0].held);
    assert_eq!(h.state_mut().dashes.get(&id).unwrap().tiles[0].source, tile.source);
    let src = cell_of(h.state(), &tile.source);
    assert_eq!(src, "select sum(total) from orders");
    // Not one SELECT: refused, nothing changed.
    let said = done(tools::run(h.state_mut(), &call("edit_dashboard", serde_json::json!({"dashboard_id": id, "tiles": [{"tile_id": tile.id, "chart": "table"}, {"tile_id": tile.id, "sql": "delete from orders"}]}))));
    assert!(said.starts_with("Error") && h.state_mut().dashes.get(&id).unwrap().tiles[0].chart == crate::dash::Chart::Gauge, "{said}");
    // Through edit_tab on its cell: held too.
    h.state_mut().dashes.get(&id).unwrap().tiles[0].held = false;
    let said = done(tools::run(h.state_mut(), &call("edit_tab", serde_json::json!({"tab_id": tile.source.tab, "cell": 2, "edits": [{"find": "sum(total)", "replace": "max(total)"}]}))));
    assert!(said.contains("dashboard tile") && h.state_mut().dashes.get(&id).unwrap().tiles[0].held, "{said}");
    // A query the user already has in a tab: used again, not written twice;
    // changing that tile's query then leaves the user's tab as it is.
    let conn = h.state().ws().conn.clone();
    h.state_mut().new_tab(Some("Мой запрос".into()), "select 42 as answer;\n".into(), conn);
    let mine = h.state().tab().id.clone();
    let said = done(tools::run(h.state_mut(), &call("edit_dashboard", serde_json::json!({"dashboard_id": id, "tiles": [{"sql": "SELECT 42  AS answer", "chart": "number", "title": "A"}]}))));
    assert!(said.contains("used again") && said.contains("Мой запрос"), "{said}");
    let t42 = h.state_mut().dashes.get(&id).unwrap().tiles[1].clone();
    assert_eq!(t42.source, crate::dash::Source { tab: mine.clone(), cell: None });
    let said = done(tools::run(h.state_mut(), &call("edit_dashboard", serde_json::json!({"dashboard_id": id, "tiles": [{"tile_id": t42.id, "sql": "select 43 as answer"}]}))));
    assert!(said.contains("changed"), "{said}");
    let mine_text = h.state().session.workspaces.iter().flat_map(|w| w.tabs.iter()).find(|tb| tb.id == mine).unwrap().text.clone();
    assert_eq!(mine_text, "select 42 as answer;\n", "the user's tab untouched");
    let moved = h.state_mut().dashes.get(&id).unwrap().tiles[1].source.clone();
    assert_eq!(moved.tab, tile.source.tab, "into the dashboard's notebook");
    assert_eq!(cell_of(h.state(), &moved), "select 43 as answer");
    // Allowed to run: a new one runs at once.
    h.state_mut().settings.ai_run = true;
    done(tools::run(h.state_mut(), &call("create_dashboard", serde_json::json!({"name": "E", "tiles": [{"sql": "select 1 x", "chart": "number"}]}))));
    let e = h.state().dashes.list.iter().find(|(_, n)| n == "E").unwrap().0.clone();
    assert!(!h.state_mut().dashes.get(&e).unwrap().tiles[0].held);
    // A new tile by edit_dashboard while allowed: not held.
    let said = done(tools::run(h.state_mut(), &call("edit_dashboard", serde_json::json!({"dashboard_id": e, "tiles": [{"sql": "select 2 y", "chart": "number", "title": "Y"}]}))));
    assert!(said.contains("added") && h.state_mut().dashes.get(&e).unwrap().tiles.len() == 2, "{said}");
    // Both in one notebook: no tab a query.
    let tiles = h.state_mut().dashes.get(&e).unwrap().tiles.clone();
    assert_eq!(tiles[0].source.tab, tiles[1].source.tab);
    assert_eq!(h.state().session.workspaces.iter().flat_map(|w| w.tabs.iter()).filter(|tb| crate::ui::tab_title(tb).starts_with("📊")).count(), 2, "a notebook per dashboard");
}

#[derive(Debug)]
struct Dropped(std::path::PathBuf);

impl egui::DroppedFile for Dropped {
    fn path(&self) -> &std::path::Path {
        &self.0
    }
    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

/// The chat's panel: its button by the tabs, the window's buttons beside
/// it, files dropped on it sent along, put away when pulled narrow.
#[test]
fn ai_panel_button_drops_and_fold() {
    let (mut h, _g) = harness("ai-panel", "select 1;\n", false);
    h.state_mut().settings.system_titlebar = false;
    h.run();
    // Opened and put away by its button.
    h.get_by_label("Чат с ИИ").click();
    h.run();
    assert!(h.state().ai.open);
    // The window's buttons still there with it open.
    assert!(h.query_by_label("Закрыть").is_some() && h.query_by_label("Свернуть").is_some(), "the window's buttons");
    let (url, got) = fake_model(vec!["{\"message\":{\"content\":\"Вижу.\"},\"done\":true}\n".into()]);
    h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url, model: "test".into() }];
    h.state_mut().settings.ai_provider = "p".into();
    // Files dropped: held over the window, a frame; let go, put to the message.
    let d = std::env::temp_dir().join(format!("zapros-ai-drop-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let (txt, png, bin) = (d.join("note.sql"), d.join("pic.png"), d.join("x.bin"));
    std::fs::write(&txt, "select 42 as answer;").unwrap();
    std::fs::write(&png, b"\x89PNG\r\n\x1a\nxx").unwrap();
    std::fs::write(&bin, [0u8, 1, 2]).unwrap();
    h.input_mut().hovered_files = vec![egui::HoveredFile { path: Some(txt.clone()), ..Default::default() }];
    h.run_steps(3);
    shot(&mut h, "ai-drop-hover");
    h.input_mut().hovered_files.clear();
    h.input_mut().dropped_files = vec![std::sync::Arc::new(Dropped(txt.clone())), std::sync::Arc::new(Dropped(png.clone())), std::sync::Arc::new(Dropped(bin.clone()))];
    h.step();
    h.input_mut().dropped_files.clear();
    h.run();
    assert_eq!(h.state().ai.attached.iter().map(|g| g.name().to_string()).collect::<Vec<_>>(), ["note.sql", "pic.png"], "the binary refused");
    shot(&mut h, "ai-drop-attached");
    // Sent: the text and the picture in the request.
    crate::ai_ui::send(h.state_mut(), "что это?".into());
    ai_wait(&mut h);
    let body = got.lock().unwrap()[0].clone();
    // (The fake model can't see pictures: told so in their place.)
    assert!(body.contains("select 42 as answer;") && body.contains("--- note.sql ---") && body.contains("pic.png") && body.contains("can't see pictures"), "{body}");
    assert!(h.state().ai.attached.is_empty());
    let m = &h.state().ai.history[0];
    assert_eq!((m.text.as_str(), m.docs.len(), m.images.len()), ("что это?", 1, 1));
    h.run();
    shot(&mut h, "ai-drop-sent");
    std::fs::remove_dir_all(&d).ok();
    // Pulled narrow, well past its narrowest: put away.
    let title = h.get_by_label("💬 ИИ").rect();
    let edge = egui::pos2(title.left() - 14.0, 400.0);
    let win_r = h.ctx.content_rect().right();
    h.input_mut().events.push(egui::Event::PointerMoved(edge));
    h.run();
    h.input_mut().events.push(egui::Event::PointerButton { pos: edge, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
    h.run();
    for x in [edge.x + 40.0, edge.x + 120.0, win_r - 60.0, win_r - 40.0] {
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(x, 400.0)));
        h.run();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: egui::pos2(win_r - 40.0, 400.0), button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
    h.run();
    assert!(!h.state().ai.open, "put away");
    // A shorter pull keeps it.
    h.get_by_label("Чат с ИИ").click();
    h.run();
    h.run();
    assert!(h.state().ai.open);
    // Its button again: away.
    let b = h.get_by_label("Чат с ИИ").rect();
    assert!(b.height() < 40.0 && b.width() < 40.0, "as big as a tab's button: {b:?}");
    h.get_by_label("Чат с ИИ").click();
    h.run();
    assert!(!h.state().ai.open);
}

/// With the chat open: the workspaces' tabs go on over it (the chosen one
/// on the sheet), the scripts' tabs squeezed short of the chat's button,
/// the toolbar's rarer buttons in a "⋯" menu.
#[test]
fn ai_open_tabs_and_toolbar_fit() {
    let (mut h, _g) = harness("ai-fit", "select 1;\n", false);
    h.state_mut().settings.system_titlebar = false;
    {
        let app = h.state_mut();
        let conn = app.ws().conn.clone();
        for (k, name) in ["Аналитика продаж", "Миграции схемы", "Отчёты для бухгалтерии", "Песочница"].iter().enumerate() {
            app.session.workspaces.push(crate::config::Workspace { name: name.to_string(), color: [[200, 120, 60], [90, 170, 90], [170, 90, 200], [60, 160, 190]][k], conn: conn.clone(), ..Default::default() });
        }
        for k in 0..6 {
            app.new_tab(Some(format!("Длинное имя запроса номер {k}")), "select 1;".into(), None);
        }
        app.ai.open = true;
    }
    h.run();
    shot(&mut h, "ai-fit-tabs");
    let sheet = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).unwrap();
    let close = h.get_by_label("Свернуть").rect();
    // The workspaces: none under the window's buttons; some over the chat.
    let names = ["Отчёты", "Миграции", "Прод", "Аналитика продаж", "Миграции схемы", "Отчёты для бухгалтерии", "Песочница"];
    let rects: Vec<egui::Rect> = names.iter().map(|n| h.get_by_label(n).rect()).collect();
    assert!(rects.iter().all(|r| r.right() <= close.left()), "{rects:?} vs {close:?}");
    assert!(rects.iter().any(|r| r.right() > sheet.right()), "over the chat: {rects:?}, sheet {sheet:?}");
    // The last one chosen: on the sheet, the others around it.
    let last = h.state().session.workspaces.len() - 1;
    h.state_mut().session.active = last;
    h.run();
    shot(&mut h, "ai-fit-last");
    let r = h.get_by_label("Песочница").rect();
    assert!(r.right() <= sheet.right() - crate::ui::SHEET_R, "the chosen one on the sheet: {r:?}");
    h.state_mut().session.active = 0;
    h.run();
    // The scripts' tabs: all short of the chat's button.
    let chat = h.get_by_label("Чат с ИИ").rect();
    for k in 0..6 {
        let r = h.get_by_label_contains(&format!("номер {k}")).rect();
        assert!(r.right() <= chat.left(), "tab {k} {r:?} vs the button {chat:?}");
    }
    // The toolbar: format and copy in the menu, there and working.
    assert!(h.query_by_label("✨").is_none());
    h.get_by_label("⋯").click();
    h.run();
    assert!(h.query_by_label_contains("Формат").is_some() && h.query_by_label_contains("Копировать").is_some());
    shot(&mut h, "ai-fit-menu");
    h.get_by_label_contains("Копировать").click();
    h.run();
    // Wide again: as it was.
    h.state_mut().ai.open = false;
    h.run();
    h.run();
    assert!(h.query_by_label("⋯").is_none());
}

/// The index: what the app knows gathered (tables, tabs, notes), a file
/// dropped on the chat in it whole; searched by the model; parts taken out
/// and put back from its window.
#[test]
fn ai_index_gathered_searched_and_parts_taken_out() {
    use crate::ai::tools;
    let call = |name: &str, args: serde_json::Value| crate::ai::Call { id: "c".into(), name: name.into(), args };
    let (mut h, _g) = harness("ai-rag", "-- выручка по месяцам\nselect date_trunc('month', created) m, sum(total) revenue from orders group by 1;\n", false);
    let (url, _got) = fake_model(vec![]);
    {
        let app = h.state_mut();
        app.settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url, model: "test".into() }];
        app.settings.ai_provider = "p".into();
        app.settings.ai_rag = true;
        app.ai.open = true;
    }
    let conn = h.state().ws().conn.clone().unwrap();
    for _ in 0..300 {
        h.step();
        if !h.state().hints_of(Some(&conn)).rels.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let tab = h.state().tab().id.clone();
    let k = crate::ai_ui::knowledge(h.state());
    assert!(k.iter().any(|p| p.key == format!("db/{conn}/main/orders") && p.text.contains("customer_id")), "{:?}", k.iter().map(|p| &p.key).collect::<Vec<_>>());
    assert!(k.iter().any(|p| p.key == format!("tab/{tab}#0") && p.text.contains("revenue")));
    // A file dropped: attached, and whole in the index.
    let d = dir("ai-rag-files");
    let f = d.join("регламент.txt");
    std::fs::write(&f, "Регламент закрытия месяца: сверка платежей до пятого числа, отчёт по выручке бухгалтерии.").unwrap();
    h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped(f.clone())));
    h.step();
    h.input_mut().dropped_files.clear();
    let wait_index = |h: &mut Harness<'static, App>, what: &dyn Fn(&crate::ai::rag::Status) -> bool| {
        for _ in 0..500 {
            h.step();
            let st = crate::ai::rag::status();
            if st.left == 0 && what(&st) {
                return st;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{:?}", crate::ai::rag::status());
    };
    let st = wait_index(&mut h, &|st| st.parts.contains_key(&format!("tab/{tab}")) && st.parts.contains_key("file/регламент.txt"));
    assert!(st.error.is_none() && st.parts.contains_key(&format!("db/{conn}/")) && st.parts.contains_key(&format!("db/{conn}/main/")), "{st:?}");
    // The model searches: the nearest first, where from said.
    let ex = tools::run(h.state_mut(), &call("search_knowledge", serde_json::json!({"text": "сверка платежей регламент", "k": 2})));
    let tools::Exec::Wait(w) = ex else { panic!("waited for") };
    let found = loop {
        if let Some(s) = tools::waited(h.state(), &w) {
            break s;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(found.starts_with("--- регламент.txt [file/регламент.txt#0]"), "{found}");
    assert!(tools::defs(false, true).iter().any(|d| d.name == "search_knowledge") && !tools::defs(false, false).iter().any(|d| d.name == "search_knowledge"));
    // Its window: by part.
    h.get_by_label("📚").click();
    h.run();
    shot(&mut h, "ai-rag-window");
    assert!(h.query_all_by_label_contains("регламент.txt").count() >= 2 && h.query_all_by_label("Подключения").count() >= 1, "the file in the window beside its chip");
    // The whole connection taken out: gone, and not gathered again.
    h.state_mut().settings.ai_rag_off.push(format!("db/{conn}/"));
    crate::ai::rag::remove(&format!("db/{conn}/"));
    let st = wait_index(&mut h, &|st| !st.parts.contains_key(&format!("db/{conn}/")));
    assert!(st.parts.contains_key("file/регламент.txt"), "files stay");
    assert!(!crate::ai_ui::knowledge(h.state()).iter().any(|p| p.key.starts_with("db/")));
    h.run();
    assert!(h.query_by_label_contains("Убрано из индекса").is_some());
    // Put back: gathered again.
    h.get_by_label("↺ Вернуть").click();
    h.run();
    assert!(h.state().settings.ai_rag_off.is_empty());
    wait_index(&mut h, &|st| st.parts.contains_key(&format!("db/{conn}/")));
    // A file taken out: gone for good.
    crate::ai::rag::remove("file/регламент.txt");
    wait_index(&mut h, &|st| !st.parts.contains_key("file/регламент.txt"));
}

/// With a real embedding model (ZAPROS_TEST_EMBED=model) and, if given, a
/// real chat model (ZAPROS_TEST_OLLAMA): the index searched in Russian by
/// meaning, then the model asked where things are.
#[test]
fn ai_live_rag() {
    use crate::ai::tools;
    let Ok(embed) = std::env::var("ZAPROS_TEST_EMBED") else { return };
    let chat = std::env::var("ZAPROS_TEST_OLLAMA").unwrap_or_else(|_| "none".into());
    let (mut h, _g) = harness("ai-live-rag", "select 1;\n", false);
    let docs = std::env::temp_dir().join(format!("zapros-ai-live-rag-{}", std::process::id()));
    {
        let app = h.state_mut();
        app.settings.ai_providers = vec![crate::ai::Provider { id: "o".into(), name: "Ollama".into(), api: crate::ai::Api::Ollama, url: String::new(), model: chat.clone() }];
        app.settings.ai_provider = "o".into();
        app.settings.ai_embed_model = embed.clone();
        app.settings.ai_rag = true;
        app.settings.ai_docs = Some(docs.clone());
        let conn = app.ws().conn.clone();
        for (title, sql) in [
            ("Отток", "-- клиенты, которые перестали покупать за последние 90 дней\nselect c.id, c.name, max(o.created) last_order\nfrom customers c join orders o on o.customer_id = c.id\ngroup by c.id, c.name\nhaving max(o.created) < date('now', '-90 day');"),
            ("Выручка", "-- выручка по месяцам\nselect strftime('%Y-%m', created) month, sum(total) revenue from orders group by 1 order by 1;"),
            ("Склад", "-- остатки товаров на складе ниже минимума\nselect sku, qty, min_qty from stock where qty < min_qty;"),
            ("Миграция", "alter table customers add column phone text;\ncreate index customers_phone on customers(phone);"),
        ] {
            app.new_tab(Some(title.into()), sql.into(), conn.clone());
        }
    }
    let d = dir("ai-live-rag-files");
    let f = d.join("регламент закрытия месяца.md");
    std::fs::write(&f, "# Регламент закрытия месяца\n\nДо 5 числа бухгалтерия сверяет платежи из банка с таблицей orders. Расхождения больше 100 рублей заносятся в журнал расхождений и передаются финансовому директору. Отчёт о выручке отправляется до 7 числа.").unwrap();
    let f2 = d.join("отпуск.txt");
    std::fs::write(&f2, "Заявление на отпуск подаётся за две недели руководителю отдела через кадровую службу.").unwrap();
    crate::ai_ui::index_file(h.state(), &f);
    crate::ai_ui::index_file(h.state(), &f2);
    let t0 = std::time::Instant::now();
    loop {
        h.step();
        let st = crate::ai::rag::status();
        if st.left == 0 && st.parts.keys().filter(|k| k.starts_with("tab/")).count() >= 4 && st.parts.contains_key("file/отпуск.txt") && st.parts.keys().any(|k| k.starts_with("db/")) {
            eprintln!("indexed {} pieces in {:.1}s", st.total, t0.elapsed().as_secs_f32());
            break;
        }
        assert!(st.error.is_none(), "{st:?}");
        assert!(t0.elapsed().as_secs() < 300, "{st:?}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let search = |h: &mut Harness<'static, App>, q: &str| -> String {
        let ex = tools::run(h.state_mut(), &crate::ai::Call { id: "c".into(), name: "search_knowledge".into(), args: serde_json::json!({"text": q, "k": 3}) });
        let tools::Exec::Wait(w) = ex else { panic!() };
        loop {
            if let Some(s) = tools::waited(h.state(), &w) {
                return s;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    let titles = |s: &str| s.lines().filter(|l| l.starts_with("--- ")).map(|l| l.to_string()).collect::<Vec<_>>();
    let mut good = 0;
    for (q, want) in [
        ("какие покупатели ушли и больше не заказывают", "Отток"),
        ("сколько денег заработали за каждый месяц", "Выручка"),
        ("чего не хватает на складе", "Склад"),
        ("когда сверять платежи с банком", "регламент"),
        ("как оформить отпуск", "отпуск"),
        ("добавить телефон клиенту", "Миграция"),
        ("где хранятся покупатели", "customers"),
    ] {
        let got = search(&mut h, q);
        let first = titles(&got).first().cloned().unwrap_or_default();
        let ok = first.contains(want);
        good += ok as usize;
        eprintln!("{} {q} → {:?}", if ok { "✔" } else { "✘" }, titles(&got));
    }
    eprintln!("first right: {good}/7");
    assert!(good >= 5, "{good}/7");
    if chat == "none" {
        return;
    }
    // The model: asked where something is.
    let mut asked = 0;
    for q in ["Где у нас запрос, который находит ушедших клиентов? Назови вкладку.", "До какого числа нужно сверить платежи по нашему регламенту?"] {
        crate::ai_ui::send(h.state_mut(), q.into());
        let t0 = std::time::Instant::now();
        while h.state().ai.busy() && t0.elapsed().as_secs() < 300 {
            h.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        let hist = &h.state().ai.history;
        let used = hist.iter().rev().take_while(|m| m.role != crate::ai::Role::User || m.text != q).any(|m| m.calls.iter().any(|c| c.name == "search_knowledge"));
        let answer = hist.last().map(|m| m.text.clone()).unwrap_or_default();
        eprintln!("Q: {q}\n  searched: {used} in {:.1}s\n  A: {answer}", t0.elapsed().as_secs_f32());
        asked += used as usize;
    }
    h.run();
    shot(&mut h, "ai-live-rag");
    std::fs::remove_dir_all(&docs).ok();
    eprintln!("searched in {asked}/2");
}

/// With a real model (ZAPROS_TEST_OLLAMA): a script explained by what it's
/// for, in Russian though its code and comments are English.
#[test]
fn ai_live_explain() {
    let Ok(model) = std::env::var("ZAPROS_TEST_OLLAMA") else { return };
    let src = "-- monthly retention snapshot, used by the finance dashboard\n\
-- @set m = '2026-11'\n\
-- @set min_orders = 2\n\
drop table if exists tmp_active;\n\
create temp table tmp_active as\n\
select customer_id, count(*) n, sum(total) spent\n\
from orders\n\
where strftime('%Y-%m', created) = '&m'\n\
group by customer_id\n\
having count(*) >= &min_orders;\n\
\n\
-- customers active last month but not this month\n\
select c.id, c.name, p.spent prev_spent\n\
from customers c\n\
join (select customer_id, sum(total) spent from orders\n\
      where strftime('%Y-%m', created) = strftime('%Y-%m', date('&m' || '-01', '-1 month'))\n\
      group by customer_id) p on p.customer_id = c.id\n\
left join tmp_active a on a.customer_id = c.id\n\
where a.customer_id is null\n\
order by p.spent desc;\n\
\n\
delete from big_orders where created < date('&m' || '-01', '-12 month');\n";
    let (mut h, _g) = harness("ai-live-explain", src, false);
    let docs = std::env::temp_dir().join(format!("zapros-ai-live-explain-{}", std::process::id()));
    {
        let app = h.state_mut();
        app.settings.ai_providers = vec![crate::ai::Provider { id: "o".into(), name: "Ollama".into(), api: crate::ai::Api::Ollama, url: String::new(), model }];
        app.settings.ai_provider = "o".into();
        app.settings.ai_docs = Some(docs.clone());
    }
    let mut total_ru = 0.0;
    for q in ["Что делает эта вкладка?", "Объясни, что делает этот скрипт и зачем он нужен"] {
        h.state_mut().ai.history.clear();
        crate::ai_ui::send(h.state_mut(), q.into());
        let t0 = std::time::Instant::now();
        while h.state().ai.busy() && t0.elapsed().as_secs() < 300 {
            h.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        let answer = h.state().ai.history.last().map(|m| m.text.clone()).unwrap_or_default();
        // Russian among the letters out of code.
        let prose: String = answer.split("```").step_by(2).collect::<Vec<_>>().join(" ").split('`').step_by(2).collect();
        let letters: Vec<char> = prose.chars().filter(|c| c.is_alphabetic()).collect();
        let ru = letters.iter().filter(|c| ('\u{400}'..='\u{4ff}').contains(*c)).count() as f32 / letters.len().max(1) as f32;
        total_ru += ru;
        eprintln!("Q: {q} ({:.1}s, Russian {:.0}%)\n{answer}\n", t0.elapsed().as_secs_f32(), ru * 100.0);
    }
    std::fs::remove_dir_all(&docs).ok();
    assert!(total_ru / 2.0 > 0.8, "{total_ru}");
}

/// Asked in Russian, answered in English: translated by a second ask, the
/// code kept; asked in English, left as it is.
#[test]
fn ai_english_answer_translated() {
    let (mut h, _g) = harness("ai-lang", "select 1;\n", false);
    let en = "{\"message\":{\"content\":\"This query returns the number one. It is used to check that the connection works.\\n```sql\\nselect 1;\\n```\"},\"done\":true}\n";
    let ru = "{\"message\":{\"content\":\"Этот запрос возвращает единицу. Им проверяют, что подключение работает.\\n```sql\\nselect 1;\\n```\"},\"done\":true}\n";
    let (url, got) = fake_model(vec![en.into(), ru.into(), en.into()]);
    h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url, model: "test".into() }];
    h.state_mut().settings.ai_provider = "p".into();
    crate::ai_ui::send(h.state_mut(), "Что делает этот запрос?".into());
    ai_wait(&mut h);
    let last = h.state().ai.history.last().unwrap().text.clone();
    assert!(last.starts_with("Этот запрос возвращает единицу") && last.contains("```sql\nselect 1;\n```"), "{last}");
    {
        let g = got.lock().unwrap();
        assert_eq!(g.len(), 2);
        assert!(g[1].contains("Переведи этот ответ") && g[1].contains("This query returns") && !g[1].contains("\"tools\""), "{}", g[1]);
    }
    // In English: as it is.
    h.state_mut().ai.history.clear();
    crate::ai_ui::send(h.state_mut(), "What does this query do?".into());
    ai_wait(&mut h);
    assert!(h.state().ai.history.last().unwrap().text.starts_with("This query returns"));
    assert_eq!(got.lock().unwrap().len(), 3);
}

/// Several talks: a new one beside the one before, each with its own
/// history, listed, opened, renamed, deleted; kept on disk; the one talk of
/// before taken in as the first.
#[test]
fn ai_several_talks() {
    let (mut h, _g) = harness("ai-talks", "select 1;\n", false);
    // The one talk of before.
    let ai_dir = crate::config::data_dir().join("ai");
    std::fs::create_dir_all(&ai_dir).unwrap();
    std::fs::write(ai_dir.join("chat.json"), serde_json::to_string(&vec![crate::ai::Msg::user("Старый вопрос про индексы")]).unwrap()).unwrap();
    h.state_mut().ai = crate::ai_ui::AiState::load();
    assert!(!ai_dir.join("chat.json").exists(), "taken in");
    assert_eq!(h.state().ai.chats.len(), 1);
    assert_eq!(h.state().ai.history[0].text, "Старый вопрос про индексы");
    let first = h.state().ai.chat_id.clone();
    let reply = |s: &str| format!("{{\"message\":{{\"content\":\"{s}\"}},\"done\":true}}\n");
    let (url, _got) = fake_model(vec![reply("Ответ про отчёт"), reply("Ответ про миграцию")]);
    h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url, model: "test".into() }];
    h.state_mut().settings.ai_provider = "p".into();
    h.state_mut().ai.open = true;
    h.run();
    // A new talk: empty, the old one kept.
    h.get_by_label("Новый диалог").click();
    h.run();
    assert!(h.state().ai.history.is_empty() && h.state().ai.chat_id != first);
    crate::ai_ui::send(h.state_mut(), "Сделай отчёт по выручке".into());
    ai_wait(&mut h);
    // Again: one more.
    h.get_by_label("Новый диалог").click();
    h.run();
    crate::ai_ui::send(h.state_mut(), "Напиши миграцию".into());
    ai_wait(&mut h);
    let third = h.state().ai.chat_id.clone();
    // An empty new one isn't kept when left.
    h.get_by_label("Новый диалог").click();
    h.run();
    h.get_by_label("Диалоги").click();
    h.run();
    shot(&mut h, "ai-talks");
    assert!(h.query_by_label("Сделай отчёт по выручке").is_some() && h.query_by_label("Напиши миграцию").is_some() && h.query_by_label("Старый вопрос про индексы").is_some());
    h.get_by_label("Старый вопрос про индексы").click();
    h.run();
    assert_eq!(h.state().ai.chat_id, first);
    assert_eq!(h.state().ai.history.len(), 1);
    assert_eq!(h.state().ai.chats.len(), 3, "the empty one not kept: {:?}", h.state().ai.chats);
    // Renamed, then the third deleted.
    h.state_mut().ai.rename_chat(&first, "Про индексы");
    h.state_mut().ai.delete_chat(&third);
    // On disk, as left.
    let again = crate::ai_ui::AiState::load();
    assert_eq!(again.chat_id, first);
    assert_eq!(again.chats.len(), 2);
    assert_eq!(again.chats.iter().find(|m| m.id == first).unwrap().title, "Про индексы");
    assert!(again.chats.iter().any(|m| m.title == "Сделай отчёт по выручке" && m.count == 2));
    assert!(!again.chats.iter().any(|m| m.id == third));
    h.get_by_label("Диалоги").click();
    h.run();
    shot(&mut h, "ai-talks-list");
    assert!(h.query_by_label("Про индексы").is_some() && h.query_by_label("Напиши миграцию").is_none());
}

/// The model shows things: a tab, a notebook's cell, a setting on another
/// page of the settings, text not there; and writes a notebook of cells.
#[test]
fn ai_shows_things_and_writes_tabs() {
    use crate::ai::tools::{self, Exec};
    let (mut h, _g) = harness("ai-show", "select 1;\n", false);
    let call = |name: &str, args: serde_json::Value| crate::ai::Call { id: "c".into(), name: name.into(), args };
    let wait = |h: &mut Harness<'static, App>, ex: Exec| -> String {
        let Exec::Wait(w) = ex else { panic!("waited for") };
        for _ in 0..200 {
            h.step();
            if let Some(s) = tools::waited(h.state(), &w) {
                return s;
            }
        }
        panic!("no answer")
    };
    // A notebook written by it: its cells, shown.
    let ex = tools::run(h.state_mut(), &call("new_tab", serde_json::json!({"title": "Таблицы скрипта", "cells": [{"kind": "markdown", "text": "## Таблицы"}, {"kind": "sql", "text": "select * from orders;"}, {"kind": "sql", "text": "select * from customers;"}]})));
    assert!(matches!(ex, Exec::Done(_)));
    let nb = h.state().tab().clone();
    assert!(nb.is_notebook() && nb.notebook.as_ref().unwrap().cells.len() == 3);
    assert_eq!(nb.notebook.as_ref().unwrap().cells[0].kind, crate::config::CellKind::Markdown);
    h.run();
    assert!(h.state().spot.as_ref().is_some_and(|s| s.found.is_some()), "the new tab pointed at");
    // Another tab chosen; it's shown again: chosen, framed on the tab row.
    let first = h.state().ws().tabs[0].id.clone();
    let said = { let ex = tools::run(h.state_mut(), &call("show_in_app", serde_json::json!({"tab_id": nb.id}))); wait(&mut h, ex) };
    assert!(said.starts_with("Shown"), "{said}");
    h.state_mut().ws_mut().active = 0;
    let said = { let ex = tools::run(h.state_mut(), &call("show_in_app", serde_json::json!({"tab_id": nb.id, "cell": 3}))); wait(&mut h, ex) };
    assert!(said.starts_with("Shown"), "{said}");
    assert_eq!(h.state().tab().id, nb.id);
    let r = h.state().spot.as_ref().unwrap().found.unwrap();
    assert!(r.height() > 20.0 && r.top() > 80.0, "the cell's frame: {r:?}");
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(40));
        h.step();
    }
    shot(&mut h, "ai-show-cell");
    let said = { let ex = tools::run(h.state_mut(), &call("show_in_app", serde_json::json!({"tab_id": first}))); wait(&mut h, ex) };
    assert!(said.starts_with("Shown") && h.state().tab().id == first, "{said}");
    let r = h.state().spot.as_ref().unwrap().found.unwrap();
    assert!(r.top() < 80.0, "on the tab row: {r:?}");
    // The whole tab framed, not its text.
    assert!(r.height() >= 22.0 && r.width() > 40.0, "the tab's box: {r:?}");
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(40));
        h.step();
    }
    shot(&mut h, "ai-show-tab");
    // A setting on the AI page: the settings open there, it's framed.
    let said = { let ex = tools::run(h.state_mut(), &call("show_in_app", serde_json::json!({"setting": "Индекс для поиска по смыслу"}))); wait(&mut h, ex) };
    assert!(said.starts_with("Shown"), "{said}");
    assert!(h.state().settings_open && h.state().spot.as_ref().unwrap().settings_page == Some(crate::dialogs::AI_PAGE));
    for _ in 0..5 {
        h.step();
    }
    for _ in 0..8 {
        std::thread::sleep(Duration::from_millis(40));
        h.step();
    }
    shot(&mut h, "ai-show-setting");
    h.state_mut().settings_open = false;
    h.state_mut().spot = None;
    // Not there: said so.
    let said = { let ex = tools::run(h.state_mut(), &call("show_in_app", serde_json::json!({"text": "Кнопка которой нет"}))); wait(&mut h, ex) };
    assert!(said.starts_with("Not found"), "{said}");
    assert!(h.state().spot.is_none());
    // An edit naming a table that doesn't exist: refused; as a CTE: made.
    let conn = h.state().ws().conn.clone().unwrap();
    for _ in 0..300 {
        h.step();
        if !h.state().hints_of(Some(&conn)).rels.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let done = |ex: Exec| match ex {
        Exec::Done(s) => s,
        Exec::Wait(_) => panic!("not waited"),
    };
    h.state_mut().new_tab(Some("Скрипт".into()), "select a.id from (select id from customers) a join orders o on o.customer_id = a.id;".into(), Some(conn.clone()));
    let tab = h.state().tab().id.clone();
    let said = done(tools::run(h.state_mut(), &call("edit_tab", serde_json::json!({"tab_id": tab, "edits": [{"find": "(select id from customers) a", "replace": "customers_moved_out a"}]}))));
    assert!(said.starts_with("Error: refused") && said.contains("customers_moved_out"), "{said}");
    assert!(h.state().tab().text.contains("(select id from customers) a"));
    let said = done(tools::run(h.state_mut(), &call("edit_tab", serde_json::json!({"tab_id": tab, "edits": [{"find": "select a.id from (select id from customers) a", "replace": "with customers_moved_out as (select id from customers)\nselect a.id from customers_moved_out a"}]}))));
    assert!(said.starts_with("Changed"), "{said}");
    // Edits as a string: told so, not "nothing changed".
    let said = done(tools::run(h.state_mut(), &call("edit_tab", serde_json::json!({"tab_id": tab, "edits": "[{'find': 'a', 'replace': 'b'}]"}))));
    assert!(said.contains("an array"), "{said}");
}

/// With a real model (ZAPROS_TEST_OLLAMA): asked to show things and to
/// write tabs.
#[test]
fn ai_live_show_and_write() {
    let Ok(model) = std::env::var("ZAPROS_TEST_OLLAMA") else { return };
    let src = "-- sales by city for active customers\nselect a.city, sum(o.total) revenue\nfrom orders o\njoin (\n    select c.id, c.name, 'city ' || (c.id % 3) as city\n    from customers c\n    where exists (select 1 from orders x where x.customer_id = c.id)\n) a on a.id = o.customer_id\ngroup by a.city\norder by revenue desc;\n";
    let (mut h, _g) = harness("ai-live-show", src, false);
    let docs = std::env::temp_dir().join(format!("zapros-ai-live-show-{}", std::process::id()));
    {
        let app = h.state_mut();
        app.settings.ai_providers = vec![crate::ai::Provider { id: "o".into(), name: "Ollama".into(), api: crate::ai::Api::Ollama, url: String::new(), model }];
        app.settings.ai_provider = "o".into();
        app.settings.ai_docs = Some(docs.clone());
        app.ai.open = true;
    }
    let script_tab = h.state().tab().id.clone();
    let ask = |h: &mut Harness<'static, App>, q: &str| {
        h.state_mut().ai.history.clear();
        crate::ai_ui::send(h.state_mut(), q.into());
        let t0 = std::time::Instant::now();
        while h.state().ai.busy() && t0.elapsed().as_secs() < 300 {
            h.step();
            std::thread::sleep(Duration::from_millis(20));
        }
        let hist = &h.state().ai.history;
        let calls: Vec<String> = hist.iter().flat_map(|m| m.calls.iter().map(|c| format!("{} {}", c.name, c.args))).collect();
        let answers: Vec<String> = hist.iter().filter(|m| m.role == crate::ai::Role::Tool).map(|m| m.text.chars().take(120).collect()).collect();
        eprintln!("Q: {q} ({:.1}s)\n  calls: {calls:#?}\n  tools said: {answers:?}\n  A: {}\n", t0.elapsed().as_secs_f32(), hist.last().map(|m| m.text.clone()).unwrap_or_default());
        calls
    };
    let mut good = 0;
    let c = ask(&mut h, "Где в настройках меняется скорость прокрутки тачпада? Покажи.");
    let ok = c.iter().any(|c| c.starts_with("show_in_app") && c.contains("setting")) && h.state().settings_open;
    good += ok as usize;
    eprintln!("setting shown: {ok}");
    h.state_mut().settings_open = false;
    let c = ask(&mut h, "Покажи вкладку «Черновик».");
    let ok = c.iter().any(|c| c.starts_with("show_in_app")) && crate::ui::tab_title(h.state().tab()) == "Черновик";
    good += ok as usize;
    eprintln!("tab shown: {ok}");
    h.state_mut().ws_mut().active = h.state().ws().tabs.iter().position(|t| t.id == script_tab).unwrap();
    let had: Vec<String> = h.state().ws().tabs.iter().map(|t| t.id.clone()).collect();
    ask(&mut h, "Выпиши в новую вкладку все таблицы, которые используются в текущем скрипте, по select * from на каждую.");
    let text = h.state().ws().tabs.iter().filter(|t| !had.contains(&t.id)).map(|t| t.full_text().to_lowercase()).collect::<Vec<_>>().join("\n");
    let ok = text.contains("select * from orders") && text.contains("select * from customers");
    good += ok as usize;
    eprintln!("tables tab: {ok}\n{text}\n");
    h.state_mut().ws_mut().active = h.state().ws().tabs.iter().position(|t| t.id == script_tab).unwrap();
    let had: Vec<String> = h.state().ws().tabs.iter().map(|t| t.id.clone()).collect();
    ask(&mut h, "Вынеси подзапрос, где формируются клиенты, в отдельную вкладку.");
    let tabs = h.state().ws().tabs.clone();
    let new: Vec<String> = tabs.iter().filter(|t| !had.contains(&t.id)).map(|t| t.full_text().to_lowercase()).collect();
    let copied = new.iter().any(|t| t.contains("from customers c") && t.contains("where exists (select 1 from orders x where x.customer_id = c.id)"));
    // (The script as it was, or the part as a CTE of it: it still runs.)
    let now = tabs.iter().find(|t| t.id == script_tab).unwrap().text.to_lowercase();
    let kept = now == src || now.trim_start_matches(|c: char| c != 'w').starts_with("with ");
    let ok = copied && kept;
    good += ok as usize;
    eprintln!("subquery tab: copied {copied}, script kept {kept}, new tabs {}\n{new:#?}\nthe script now:\n{}\n", new.len(), tabs.iter().find(|t| t.id == script_tab).unwrap().text);
    h.run();
    shot(&mut h, "ai-live-show");
    std::fs::remove_dir_all(&docs).ok();
    eprintln!("good: {good}/4");
}

/// Very small windows (chat closed and open): the workspaces' tabs short
/// of the window's buttons, the sheet kept, the side panel's own width
/// back once there's room; the chat's gap as the side panel's.
#[test]
fn tiny_windows_fit() {
    let (mut h, _g) = harness("tiny", "select 1;\n", false);
    h.state_mut().settings.system_titlebar = false;
    let side_w = h.state().session.side_width;
    for (w, hh) in [(900.0, 600.0), (640.0, 480.0), (480.0, 360.0), (360.0, 300.0)] {
        for chat in [false, true] {
            h.state_mut().ai.open = chat;
            h.set_size(egui::vec2(w, hh));
            for _ in 0..6 {
                h.step();
            }
            shot(&mut h, &format!("tiny-{w}-{}", if chat { "chat" } else { "plain" }));
            let buttons = h.get_by_label("Свернуть").rect();
            for name in ["Отчёты", "Миграции", "Прод"] {
                if let Some(n) = h.query_by_label(name) {
                    assert!(n.rect().right() <= buttons.left(), "{w}×{hh} chat {chat}: {name} {:?} under the buttons {buttons:?}", n.rect());
                }
            }
            if let Some(n) = h.query_by_label("Ещё пространства") {
                assert!(n.rect().right() <= buttons.left(), "{w}: ⋯ under the buttons");
            }
            let sheet = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).unwrap();
            let want = if chat && w >= crate::ui::CENTER_MIN + crate::ui::AI_MIN + 20.0 { crate::ui::CENTER_MIN - 20.0 } else if chat { 100.0 } else { (w - 20.0).min(crate::ui::CENTER_MIN - 20.0) };
            assert!(sheet.width() >= want, "{w}×{hh} chat {chat}: the sheet {}", sheet.width());
            // The side panel's own width kept (not the squeezed one).
            assert!((h.state().session.side_width - side_w).abs() < 1.0 && !h.state().session.side_hidden, "{w}: side {} hidden {}", h.state().session.side_width, h.state().session.side_hidden);
        }
    }
    // Wide again: the side panel as wide as before.
    h.state_mut().ai.open = false;
    h.set_size(egui::vec2(1280.0, 800.0));
    for _ in 0..6 {
        h.step();
    }
    let side = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).unwrap().left();
    assert!(side > side_w - 10.0, "the side panel back to its width: the sheet starts at {side}, the panel was {side_w}");
    // The chat's gap to the sheet as the side panel's.
    h.state_mut().ai.open = true;
    for _ in 0..6 {
        h.step();
    }
    let sheet = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).unwrap();
    let chat = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("ai-panel-rect"))).unwrap();
    let gap = chat.left() - sheet.right();
    assert!((3.0..=9.0).contains(&gap), "the chat's gap {gap}");
}

/// Clicks all along directive lines' hidden "--" (a notebook cell of the
/// user's: " --@print(x | sql)" with a space before and none after).
#[test]
fn click_on_hidden_directive_dashes() {
    let src = "-- @var yyyymm = 202611\n-- @print(yyyymm)\n\n  SELECT 1 FROM dual\n\n --@print(msfo_sql | sql)\n INSERT INTO t &msfo_sql\n\t--@print(a)\n--@print(b)\n";
    let (mut h, _g) = harness("hidden-dashes", src, false);
    h.run();
    // All over the code's first lines (the gutter's right to past the text).
    // (The lines with an indent before their "--".)
    for line in [5, 7] {
        let y = 128.0 + 19.5 * line as f32;
        let mut x = 330.0;
        while x < 420.0 {
            let p = egui::pos2(x, y);
            h.event(egui::Event::PointerMoved(p));
            h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: true, modifiers: Default::default() });
            h.event(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed: false, modifiers: Default::default() });
            h.step();
            h.step();
            x += 2.0;
        }
    }
}

/// The chat's card as tall as the sheet, its edges on theirs.
#[test]
fn chat_card_lines_up_with_the_sheet() {
    for scale in [1.0, 1.25, 1.5, 1.75] {
        let (mut h, _g) = harness_at("chat-edges", "select 1;\n", false, scale);
        h.state_mut().ai.open = true;
        for _ in 0..6 {
            h.step();
        }
        let sheet = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).unwrap();
        let card = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("ai-card-rect"))).unwrap();
        let px = 1.0 / h.ctx.pixels_per_point();
        eprintln!("{scale}: sheet {sheet:?} card {card:?}");
        assert!((sheet.top() - card.top()).abs() < px * 0.5 && (sheet.bottom() - card.bottom()).abs() < px * 0.5, "{scale}: sheet {sheet:?} card {card:?}");
    }
}

/// Code from the editor: a folded bubble over the input (not in it),
/// unfolded on a click, sent to the model, shown so in the talk; the input
/// keeps its place however long the text.
#[test]
fn ai_code_bubble() {
    let (mut h, _g) = harness("ai-code", "select 1;\n", false);
    let (url, got) = fake_model(vec!["{\"message\":{\"content\":\"Это выборка единицы.\"},\"done\":true}\n".into()]);
    h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url, model: "test".into() }];
    h.state_mut().settings.ai_provider = "p".into();
    let code = (1..=30).map(|i| format!("select {i} as n{i} from dual")).collect::<Vec<_>>().join("\nunion all\n");
    crate::ai_ui::ask_later(&h.ctx, crate::ai_ui::Ask::Code(code.clone()));
    h.run();
    assert!(h.state().ai.draft.is_empty() && h.state().ai.snippets == vec![code.clone()]);
    shot(&mut h, "ai-code-folded");
    h.get_by_label("Развернуть код").click();
    h.run();
    shot(&mut h, "ai-code-open");
    h.get_by_label("Свернуть код").click();
    // A long question: the Send button stays inside the chat.
    h.state_mut().ai.draft = (1..=40).map(|i| format!("строка вопроса {i}")).collect::<Vec<_>>().join("\n");
    for _ in 0..4 {
        h.step();
    }
    let send = h.get_by_label_contains("Отправить").rect();
    let card = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("ai-card-rect"))).unwrap();
    assert!(send.bottom() <= card.bottom(), "send {send:?} card {card:?}");
    shot(&mut h, "ai-code-long");
    h.state_mut().ai.draft = "Что делает этот код?".into();
    h.run();
    h.get_by_label_contains("Отправить").click();
    ai_wait(&mut h);
    let body = got.lock().unwrap().last().cloned().unwrap_or_default();
    assert!(body.contains("Что делает этот код?") && body.contains("select 30 as n30 from dual"), "{body}");
    assert!(h.state().ai.snippets.is_empty());
    h.run();
    shot(&mut h, "ai-code-sent");
    assert!(h.query_by_label("Развернуть код").is_some(), "a folded bubble in the talk");
}

/// The talks' list with long names in a narrow chat: the buttons clear of
/// the names; the input in greys.
#[test]
fn ai_talks_list_long_names() {
    let (mut h, _g) = harness("ai-talks-long", "select 1;\n", false);
    let (url, _got) = fake_model(vec!["{\"message\":{\"content\":\"Ок\"},\"done\":true}\n".into(); 2]);
    h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url, model: "test".into() }];
    h.state_mut().settings.ai_provider = "p".into();
    h.state_mut().ai.open = true;
    h.state_mut().ai.width = 260.0;
    for q in ["Очень длинный вопрос про выручку по всем филиалам за прошлый год с разбивкой по месяцам", "Второй длинный вопрос про миграцию таблиц и индексов в новую схему"] {
        crate::ai_ui::send(h.state_mut(), q.into());
        ai_wait(&mut h);
        h.state_mut().ai.new_chat();
    }
    h.get_by_label("Диалоги").click();
    h.run();
    shot(&mut h, "ai-talks-long");
    let pens: Vec<egui::Rect> = h.get_all_by_label("✏").map(|n| n.rect()).collect();
    assert!(pens.len() >= 2, "{pens:?}");
    for n in h.get_all_by_label_contains("длинный вопрос") {
        let r = n.rect();
        assert!(pens.iter().all(|p| (p.center().y - r.center().y).abs() > 10.0 || r.right() <= p.left()), "the name {r:?} under a button {pens:?}");
    }
    h.state_mut().ai.list_open = false;
    h.state_mut().ai.draft = "вопрос".into();
    h.run();
    shot(&mut h, "ai-input-grey");
}

/// The chat's input and its buttons inside the card with room below, at
/// any scale.
#[test]
fn chat_input_inside_the_card() {
    for scale in [1.0, 1.25, 1.5, 1.75] {
        let (mut h, _g) = harness_at("chat-bottom", "select 1;\n", false, scale);
        h.state_mut().settings.ai_providers = vec![crate::ai::Provider { id: "p".into(), name: "Local".into(), api: crate::ai::Api::Ollama, url: "http://127.0.0.1:9".into(), model: "test".into() }];
        h.state_mut().settings.ai_provider = "p".into();
        h.state_mut().ai.open = true;
        for _ in 0..8 {
            h.step();
        }
        let card = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("ai-card-rect"))).unwrap();
        let send = h.get_by_label_contains("Отправить").rect();
        let input = h.get_all_by_role(egui::accesskit::Role::MultilineTextInput).map(|n| n.rect()).filter(|r| r.left() > card.left()).next().unwrap();
        eprintln!("{scale}: card {card:?} input {input:?} send {send:?}");
        if scale == 1.25 {
            shot(&mut h, "chat-bottom");
        }
        let sheet = h.ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(crate::ui::SHEET_KEY))).unwrap();
        assert!((card.bottom() - sheet.bottom()).abs() < 0.5, "{scale}: the card past the sheet: {card:?} {sheet:?}");
        assert!(send.bottom() + 6.0 <= card.bottom() && input.bottom() < send.top(), "{scale}: card {card:?} input {input:?} send {send:?}");
    }
}

/// Partitions hinted in `PARTITION (` from the live database, asked for
/// as it's typed; the alias after the partition keeps its columns' hints.
#[test]
fn partitions_hinted_live() {
    let Ok(v) = std::env::var("ZAPROS_TEST_ORA") else { return };
    let p: Vec<String> = v.split(':').map(String::from).collect();
    let (mut h, _g) = harness("oraparts", "", false);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: p[0].clone(), port: p[1].parse().unwrap(), database: p[2].clone(), user: p[3].clone(), save_password: true, ..Default::default() };
    crate::secrets::set("ora", &p[4]).unwrap();
    h.state_mut().conns.list.push(ora);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "ora", None);
    settle(&mut h);
    let apply = |h: &mut Harness<'static, App>, sql: &str| {
        h.state().live["ora"].meta.send(crate::db::Req::Apply { key: "parts".into(), stmts: vec![sql.into()] });
        settle(h);
    };
    apply(&mut h, "BEGIN EXECUTE IMMEDIATE 'DROP TABLE zz_uiparts PURGE'; EXCEPTION WHEN OTHERS THEN NULL; END;");
    apply(&mut h, "CREATE TABLE zz_uiparts (id NUMBER, d DATE) PARTITION BY RANGE (d) (PARTITION p_20261101 VALUES LESS THAN (DATE '2026-12-01'), PARTITION p_20261201 VALUES LESS THAN (DATE '2027-01-01'))");
    h.state_mut().refresh_relations("ora");
    settle(&mut h);
    h.state_mut().tab_mut().conn = Some("ora".into());
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, 0);
    type_text(&mut h, "select * from zz_uiparts partition (");
    let mut labels: Vec<String> = Vec::new();
    for _ in 0..200 {
        h.step();
        labels = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default();
        if !labels.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(labels, ["P_20261201", "P_20261101"]);
    shot(&mut h, "partitions-hinted");
    type_text(&mut h, "p_202611");
    h.step();
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().tab().text.to_lowercase(), "select * from zz_uiparts partition (p_20261101)");
    // The alias after it: its columns.
    let text = "select z. from zz_uiparts partition (P_20261101) z";
    h.state_mut().tab_mut().text = text.into();
    h.step();
    focus_editor(&mut h, 9);
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    let labels: Vec<String> = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default();
    assert_eq!(labels, ["ID", "D"]);
    apply(&mut h, "DROP TABLE zz_uiparts PURGE");
    // Oracle's packages beside the user's: DBMS_RANDOM's functions.
    h.state_mut().tab_mut().text = String::new();
    h.step();
    focus_editor(&mut h, 0);
    type_text(&mut h, "select dbms_random.st");
    h.step();
    let items: Vec<(String, String)> = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| (i.label.clone(), i.detail.clone())).collect()).unwrap_or_default();
    assert_eq!(items.first().map(|i| i.0.as_str()), Some("STRING"), "{items:?}");
    shot(&mut h, "package-functions");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().tab().text.to_lowercase(), "select dbms_random.string()");
    // In the call: its parameters with their types and the result's.
    type_text(&mut h, "'x', ");
    h.step();
    let sig = h.state().rt[&id].ed.sig.clone().expect("the call's hint");
    assert_eq!((sig.cur, sig.types.clone(), sig.ret.as_str()), (1, vec!["CHAR".to_string(), "NUMBER".to_string()], "VARCHAR2"));
    shot(&mut h, "signature-types");
    // One with two overloads: the other one shown below.
    key(&mut h, egui::Key::A, egui::Modifiers::COMMAND);
    type_text(&mut h, "select dbms_random.value(1, ");
    h.step();
    let sig = h.state().rt[&id].ed.sig.clone().expect("the call's hint");
    assert_eq!((sig.params.clone(), sig.others.clone()), (vec!["LOW".to_string(), "HIGH".to_string()], vec!["() → NUMBER".to_string()]));
    shot(&mut h, "signature-overloads");
}

const RENAME_SCRIPT: &str = "select o.id, o.total\n  from orders o\n where o.total > 10\n order by o.id;\n\nselect o.id from other o;\n";

/// The name at a resting caret lit with its places (its statement's when
/// it's defined there, the definition framed); F2 renames them all, one
/// undo step.
#[test]
fn rename_alias_and_marks() {
    let tail: String = (0..80).map(|k| format!("select {k} from orders;\n")).collect();
    let script = format!("{RENAME_SCRIPT}{tail}");
    let (mut h, _g) = harness("rename", &script, false);
    let id = h.state().tab().id.clone();
    let at = script.find("o.total").unwrap();
    focus_editor(&mut h, at);
    std::thread::sleep(Duration::from_millis(350));
    for _ in 0..4 {
        h.step();
    }
    {
        let ed = &h.state().rt[&id].ed;
        let w = ed.words.as_ref().expect("the name's places");
        assert_eq!(w.places.len(), 5, "the first statement's o only: {:?}", w.places);
        assert_eq!(w.defs, vec![script.find("orders o").unwrap() + 7..script.find("orders o").unwrap() + 8]);
    }
    shot(&mut h, "name-places");
    key(&mut h, egui::Key::F2, egui::Modifiers::NONE);
    h.step();
    assert!(h.state().rt[&id].ed.rename.is_some(), "F2 opened the box");
    shot(&mut h, "rename-box");
    // The old name's picked in the box: typing replaces it.
    type_text(&mut h, "ord");
    h.step();
    // Shown at every place as typed, the text itself not changed yet.
    assert_eq!(h.state().tab().text, script);
    shot(&mut h, "rename-live");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    let want = script.replacen("select o.id, o.total\n  from orders o\n where o.total > 10\n order by o.id;", "select ord.id, ord.total\n  from orders ord\n where ord.total > 10\n order by ord.id;", 1);
    assert_eq!(h.state().tab().text, want);
    assert!(h.state().rt[&id].ed.rename.is_none());
    // One Ctrl+Z: as it was.
    h.step();
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    h.step();
    assert_eq!(h.state().tab().text, script);
    // Esc leaves it be.
    focus_editor(&mut h, at);
    key(&mut h, egui::Key::F2, egui::Modifiers::NONE);
    h.step();
    type_text(&mut h, "zz");
    h.step();
    shot(&mut h, "rename-live-esc-before");
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    h.step();
    shot(&mut h, "rename-live-esc-after");
    h.step();
    assert!(h.state().rt[&id].ed.rename.is_none());
    assert_eq!(h.state().tab().text, script);
}

/// F2 on a CTE's column read outside it: renamed in the CTE too.
#[test]
fn rename_cte_column() {
    let script = "WITH t AS ( SELECT 123 cnt FROM dual )\nSELECT r.cnt FROM t r\n WHERE r.cnt > 0;\n";
    let (mut h, _g) = harness("rename-cte", script, false);
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, script.find("r.cnt").unwrap() + 3);
    key(&mut h, egui::Key::F2, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().rt[&id].ed.rename.as_ref().map(|r| r.places.len()), Some(3));
    type_text(&mut h, "total");
    h.step();
    shot(&mut h, "rename-cte-live");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().tab().text, script.replace("cnt", "total"));
}

/// A column's values asked of the database as its string's typed (the
/// most frequent first), and JOIN … ON by the foreign key (Oracle).
#[test]
fn values_and_keys_hinted_live() {
    let Ok(v) = std::env::var("ZAPROS_TEST_ORA") else { return };
    let p: Vec<String> = v.split(':').map(String::from).collect();
    let (mut h, _g) = harness("oravalues", "", false);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: p[0].clone(), port: p[1].parse().unwrap(), database: p[2].clone(), user: p[3].clone(), save_password: true, ..Default::default() };
    crate::secrets::set("ora", &p[4]).unwrap();
    h.state_mut().conns.list.push(ora);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "ora", None);
    settle(&mut h);
    let apply = |h: &mut Harness<'static, App>, stmts: &[&str]| {
        h.state().live["ora"].meta.send(crate::db::Req::Apply { key: "values".into(), stmts: stmts.iter().map(|s| s.to_string()).collect() });
        settle(h);
    };
    let drop = ["BEGIN EXECUTE IMMEDIATE 'DROP TABLE zz_uival_o PURGE'; EXCEPTION WHEN OTHERS THEN NULL; END;", "BEGIN EXECUTE IMMEDIATE 'DROP TABLE zz_uival_c PURGE'; EXCEPTION WHEN OTHERS THEN NULL; END;"];
    apply(&mut h, &drop);
    apply(
        &mut h,
        &[
            "CREATE TABLE zz_uival_c (id NUMBER PRIMARY KEY, kind VARCHAR2(20))",
            "CREATE TABLE zz_uival_o (id NUMBER, cust NUMBER CONSTRAINT zz_uival_o_cust_fk REFERENCES zz_uival_c (id), status VARCHAR2(20))",
            "INSERT INTO zz_uival_c VALUES (1, 'vip')",
            "INSERT INTO zz_uival_o SELECT level, 1, CASE WHEN level <= 3 THEN 'paid' ELSE 'new' END FROM dual CONNECT BY level <= 4",
            "COMMIT",
        ],
    );
    h.state_mut().refresh_relations("ora");
    settle(&mut h);
    // (The keys come just after the tables.)
    for _ in 0..400 {
        h.step();
        if h.state().hints_of(Some("ora")).keys.iter().any(|k| k.name == "ZZ_UIVAL_O_CUST_FK") {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    h.state_mut().tab_mut().conn = Some("ora".into());
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, 0);
    type_text(&mut h, "select * from zz_uival_o o where o.status = '");
    let mut labels: Vec<String> = Vec::new();
    for _ in 0..300 {
        h.step();
        labels = h.state().rt[&id].ed.popup.as_ref().map(|p| p.hints.items.iter().map(|i| i.label.clone()).collect()).unwrap_or_default();
        if !labels.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(labels, ["paid", "new"]);
    shot(&mut h, "values-hinted");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().tab().text.to_lowercase(), "select * from zz_uival_o o where o.status = 'paid'");
    // JOIN … ON: the foreign key's condition first.
    let text = "select * from zz_uival_c c join zz_uival_o o on ";
    h.state_mut().tab_mut().text = text.into();
    h.step();
    focus_editor(&mut h, text.len());
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    let first = h.state().rt[&id].ed.popup.as_ref().and_then(|p| p.hints.items.first().map(|i| (i.insert.clone(), i.detail.clone()))).expect("join hints");
    assert_eq!(first.0.to_lowercase(), "o.cust = c.id");
    assert!(first.1.contains("ZZ_UIVAL_O_CUST_FK"), "{first:?}");
    shot(&mut h, "join-by-key");
    apply(&mut h, &drop);
}

/// Where a piece of the editor's text is on screen (its middle).
fn place_of(h: &Harness<'static, App>, piece: &str) -> egui::Pos2 {
    let tab = h.state().tab();
    let at = tab.text.find(piece).unwrap();
    let before = &tab.text[..at];
    let line = before.matches('\n').count() as f32;
    let col = before.rsplit('\n').next().unwrap().chars().count() as f32 + piece.chars().count() as f32 / 2.0;
    let r = h.state().rt[&tab.id].ed.text_rect.unwrap();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let cw = h.ctx.fonts_mut(|f| f.glyph_width(&font, '0'));
    let rows = tab.text.matches('\n').count() as f32 + 1.0;
    let g = h.ctx.fonts_mut(|f| f.row_height(&font));
    let _ = rows;
    egui::pos2(r.left() + col * cw, r.top() + (line + 0.5) * g)
}

/// The card about what's under the pointer; each statement's last run
/// after it, gone once the statement's changed.
#[test]
fn hover_card_and_run_marks() {
    use crate::ran::How;
    let src = "select c.name, o.total\n  from customers c\n  join orders o on o.customer_id = c.id;\n\nselect * from no_such;\n\nselect 1;\n";
    let (mut h, _g) = harness("hovercard", src, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    h.state_mut().settings.continue_on_error = true;
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::F5, egui::Modifiers::NONE);
    settle(&mut h);
    let hows: Vec<How> = h.state().rt[&id].ed.ran.list().iter().map(|m| m.how.clone()).collect();
    assert_eq!(hows.len(), 3, "{hows:?}");
    assert!(matches!(hows[0], How::Rows(..)) && matches!(hows[1], How::Failed(_)) && hows[2] == How::Rows(1, false), "{hows:?}");
    shot(&mut h, "ran-marks");
    let hover = |h: &mut Harness<'static, App>, piece: &str, name: &str| {
        let p = place_of(h, piece);
        h.input_mut().events.push(egui::Event::PointerMoved(p));
        for _ in 0..60 {
            h.step();
            std::thread::sleep(Duration::from_millis(15));
        }
        shot(h, name);
    };
    hover(&mut h, "customer_id", "card-column");
    assert!(!h.state().live["lite"].about.is_empty());
    h.get_by_label_contains("→ customers.id");
    hover(&mut h, "orders", "card-table");
    h.get_by_label_contains("main.orders");
    // Typing in the second one: its mark goes, the third's moves along.
    focus_editor(&mut h, src.find("no_such").unwrap());
    type_text(&mut h, "x");
    assert!(h.query_by_label_contains("main.orders").is_none());
    let text = h.state().tab().text.clone();
    let left: Vec<String> = h.state().rt[&id].ed.ran.list().iter().map(|m| text[m.at.clone()].to_string()).collect();
    assert_eq!(left.len(), 2);
    assert_eq!(left[1], "select 1");
}

/// Ctrl+. — the quick actions: the menu by keys, undone in one step; the
/// lamp by itself where one fits.
#[test]
fn quick_actions_menu() {
    let src = "select c.name, sum(o.total)\n  from customers c\n  join orders o on o.customer_id = c.id\n order by 2;\n";
    let (mut h, _g) = harness("quick", src, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, src.find("sum").unwrap() + 1);
    std::thread::sleep(Duration::from_millis(450));
    for _ in 0..3 {
        h.step();
    }
    shot(&mut h, "quick-lamp");
    key(&mut h, egui::Key::Period, egui::Modifiers::COMMAND);
    h.step();
    let titles: Vec<String> = h.state().rt[&id].ed.quick.as_ref().expect("menu").fixes.iter().map(|f| f.title.clone()).collect();
    assert!(titles[0].contains("GROUP BY") && titles.len() >= 3, "{titles:?}");
    shot(&mut h, "quick-menu");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().tab().text, src.replace("\n order by", "\n group by c.name\n order by"));
    assert!(h.state().rt[&id].ed.quick.is_none());
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    h.step();
    assert_eq!(h.state().tab().text, src);
    // Esc closes; a letter goes on typing.
    key(&mut h, egui::Key::Period, egui::Modifiers::COMMAND);
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    assert!(h.state().rt[&id].ed.quick.is_none() && h.state().tab().text == src);
    // A name given is picked, to be typed over.
    focus_editor(&mut h, src.find("sum").unwrap() + 1);
    key(&mut h, egui::Key::Period, egui::Modifiers::COMMAND);
    let n = h.state().rt[&id].ed.quick.as_ref().unwrap().fixes.iter().position(|f| f.pick.is_some()).unwrap();
    for _ in 0..n {
        key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    }
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    type_text(&mut h, "spent");
    assert!(h.state().tab().text.starts_with("select c.name, sum(o.total) as spent\n"), "{}", h.state().tab().text);
}

/// Alt+Shift+→ grows the pick by meaning, Alt+Shift+← goes back by the same
/// steps to the caret.
#[test]
fn pick_grows_and_shrinks() {
    let src = "select c.name, sum(o.total)\n  from customers c\n  join orders o on o.customer_id = c.id;\nselect 2;\n";
    let (mut h, _g) = harness("grow", src, false);
    let id = h.state().tab().id.clone();
    let at = src.find("total").unwrap() + 2;
    focus_editor(&mut h, at);
    let m = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
    let picked = |h: &Harness<'static, App>| {
        let (p, s) = h.state().rt[&id].ed.cursor.unwrap();
        src[p.min(s)..p.max(s)].to_string()
    };
    let want = ["total", "o.total", "sum(o.total)", "c.name, sum(o.total)", "select c.name, sum(o.total)"];
    for w in want {
        key(&mut h, egui::Key::ArrowRight, m);
        h.step();
        assert_eq!(picked(&h), w);
    }
    shot(&mut h, "grow");
    for w in want.iter().rev().skip(1) {
        key(&mut h, egui::Key::ArrowLeft, m);
        h.step();
        assert_eq!(picked(&h), *w);
    }
    for _ in 0..2 {
        key(&mut h, egui::Key::ArrowLeft, m);
        h.step();
        assert_eq!(h.state().rt[&id].ed.cursor, Some((at, at)));
    }
    // The caret moved: the steps left aren't gone back to.
    key(&mut h, egui::Key::ArrowRight, m);
    key(&mut h, egui::Key::ArrowRight, egui::Modifiers::NONE);
    h.step();
    let c = h.state().rt[&id].ed.cursor;
    key(&mut h, egui::Key::ArrowLeft, m);
    h.step();
    assert_eq!(h.state().rt[&id].ed.cursor, c);
    assert_eq!(h.state().tab().text, src);
}

/// FROM a, b with nothing to tie them: marked, and tied by the lamp's menu.
#[test]
fn tables_not_tied() {
    let src = "select c.name, o.total\n  from customers c,\n       orders o\n where o.total > 10;\n";
    let (mut h, _g) = harness("cross", src, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, src.find("orders o").unwrap() + 2);
    std::thread::sleep(Duration::from_millis(450));
    for _ in 0..4 {
        h.step();
    }
    let found: Vec<String> = h.state().rt[&id].issues.iter().map(|i| src[i.range.clone()].to_string()).collect();
    assert_eq!(found, ["orders o"]);
    key(&mut h, egui::Key::Period, egui::Modifiers::COMMAND);
    h.step();
    shot(&mut h, "cross-menu");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0..4 {
        h.step();
        std::thread::sleep(Duration::from_millis(150));
    }
    assert!(h.state().tab().text.contains("o.customer_id = c.id") && h.state().rt[&id].issues.is_empty(), "{}", h.state().tab().text);
}

/// Scrolled into a long text: the lines it's in stay on top; a click goes
/// to one; the caret moved up isn't hidden under them.
#[test]
fn lines_stay_on_top() {
    let cols: String = (0..60).map(|i| format!("       o.col_{i},\n")).collect();
    let src = format!("select 1;\n\nselect c.name,\n{cols}       o.total\n  from customers c\n  join (\n    select id, customer_id,\n{cols}           total\n      from orders\n  ) o on o.customer_id = c.id\n where c.id > 1\n{}   and c.id < 9;\nselect 2;\n{}", "   and c.id <> 5\n".repeat(60), "\n".repeat(40));
    let lines: Vec<&str> = src.lines().collect();
    let starts: Vec<usize> = std::iter::once(0).chain(src.match_indices('\n').map(|(i, _)| i + 1)).collect();
    let (mut h, _g) = harness("sticky", &src, false);
    let id = h.state().tab().id.clone();
    let on = |h: &Harness<'static, App>| h.state().rt[&id].ed.sticky_now.iter().map(|&l| lines[l].trim().to_string()).collect::<Vec<_>>();
    focus_editor(&mut h, 0);
    assert!(on(&h).is_empty());
    let inner = lines.iter().position(|l| l.contains("select id, customer_id")).unwrap();
    focus_editor(&mut h, starts[inner + 50]);
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(on(&h), ["select c.name,", "from customers c", "join (", "select id, customer_id,"]);
    shot(&mut h, "sticky");
    // Up by keys, line by line: the caret always below them.
    for _ in 0..40 {
        key(&mut h, egui::Key::ArrowUp, egui::Modifiers::NONE);
        h.step();
        let ed = &h.state().rt[&id].ed;
        let (line, n) = (starts.partition_point(|&s| s <= ed.cursor.unwrap().0) - 1, ed.sticky_now.len());
        let y = caret_y(&h);
        assert!(n == 0 || y >= ed.sticky_bottom().unwrap() - 0.5, "line {line}: {y} under {:?}", ed.sticky_bottom());
    }
    // The wheel: by the WHERE's end, then past the query.
    focus_editor(&mut h, src.find("c.id < 9").unwrap() - 200);
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(on(&h), ["select c.name,", "where c.id > 1"]);
    shot(&mut h, "sticky-where");
    // A click on the first: there.
    let r = h.state().rt[&id].ed.sticky_spot().unwrap();
    let pos = egui::pos2(r.left() + 200.0, r.top() + 5.0);
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().rt[&id].ed.cursor, Some((starts[2], starts[2])));
    assert!(on(&h).is_empty(), "{:?}", on(&h));
    // Turned off: none.
    focus_editor(&mut h, starts[inner + 50]);
    h.state_mut().settings.sticky_lines = false;
    h.step();
    h.step();
    assert!(on(&h).is_empty());
}

/// Scrolled by a few points: a line stays the moment it gets to its place,
/// no gap between those that stay, no jump as one leaves.
#[test]
fn lines_stay_without_gaps() {
    let fill = |n: usize, ind: usize| (0..n).map(|i| format!("{}c_{i},\n", " ".repeat(ind))).collect::<String>();
    let mut src = String::from("with a as (\n  select\n") + &fill(4, 4) + "    1\n  from t\n  where x in (\n    1,\n    2\n  )\n), b as (\n  select\n" + &fill(4, 4) + "    2\n)\n";
    // Eight deep, then back out, and a sibling after.
    for k in 0..4 {
        src += &format!("{}select\n{}{}z\n{}from (\n", " ".repeat(k * 2), fill(2, k * 2 + 2), " ".repeat(k * 2 + 2), " ".repeat(k * 2));
    }
    src += &format!("        select\n{}        z from u\n", fill(6, 10));
    for k in (0..4).rev() {
        src += &format!("{}) q{k}\n{}where a = 1\n{}and b = 2\n{}and c = 3\n", " ".repeat(k * 2), " ".repeat(k * 2), " ".repeat(k * 2 + 2), " ".repeat(k * 2 + 2));
    }
    src += &format!(";\nselect\n{}  1;\n{}", fill(30, 2), "\n".repeat(60));
    let (mut h, _g) = harness("sticky-fine", &src, false);
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, 0);
    let r = h.state().rt[&id].ed.text_rect.unwrap();
    h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(r.left() + 300.0, r.top() + 100.0)));
    h.step();
    let font = egui::FontId::monospace(h.state().settings.font_size);
    let mut was: Vec<(usize, f32, f32)> = Vec::new();
    let mut top = r.top();
    let (mut deepest, mut shots) = (0, 0);
    let rh = h.ctx.fonts_mut(|f| f.row_height(&font));
    for _ in 0..900 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -3.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
        let ed = &h.state().rt[&id].ed;
        let now = ed.sticky_at.clone();
        let here = ed.text_rect.unwrap().top();
        let step = (top - here).abs() + 1.5;
        top = here;
        for w in now.windows(2) {
            let gap = w[1].1 - w[0].1;
            assert!(gap <= rh.ceil() + 0.5, "a gap of {gap} (a row is {rh}): {now:?}");
        }
        for (l, y, at) in &now {
            assert!(*at <= y + 0.1, "line {l} shown before it got there: {now:?}");
        }
        if let (Some(a), Some(b)) = (was.last(), now.last()) {
            assert!(a.1 - b.1 <= step, "jumped up by {} in a step of {step}:\n{was:?}\n{now:?}", a.1 - b.1);
            assert!(b.1 - a.1 <= step || b.1 - b.2 <= step, "line {} came late:\n{was:?}\n{now:?}", b.0);
        }
        deepest = deepest.max(now.len());
        if now.len() == 5 && shots < 1 {
            shots += 1;
            shot(&mut h, "sticky-deep");
        }
        was = now;
    }
    assert!(deepest >= 4 && top < r.top() - 900.0, "{deepest} {top}");
}

/// The caret's row's top, on the screen.
fn caret_y(h: &Harness<'static, App>) -> f32 {
    let id = h.state().tab().id.clone();
    h.state().rt[&id].ed.caret_top.unwrap()
}

/// In a notebook: under the cell's own stuck header.
#[test]
fn lines_stay_under_cell_header() {
    let cols: String = (0..80).map(|i| format!("       o.col_{i},\n")).collect();
    let cell = format!("select c.name,\n{cols}       o.total\n  from customers c\n where c.id > 1\n{}   and c.id < 9;", "   and c.id <> 5\n".repeat(60));
    let (mut h, _g) = harness("nb-lines", &format!("-- %%\n{cell}\n-- %%\nselect 1;\n"), false);
    h.state_mut().toggle_notebook();
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let cell0 = h.state().tab().notebook.as_ref().unwrap().cells[0].id.clone();
    let key0 = crate::app::App::cell_key(&id, &cell0);
    let text = h.state().tab().notebook.as_ref().unwrap().cells[0].text.clone();
    let lines: Vec<String> = text.lines().map(|l| l.trim().to_string()).collect();
    let on = |h: &Harness<'static, App>| h.state().rt[&key0].ed.sticky_now.iter().map(|&l| lines[l].clone()).collect::<Vec<_>>();
    assert!(on(&h).is_empty());
    let wheel = |h: &mut Harness<'static, App>, dy: f32| {
        h.input_mut().events.push(egui::Event::PointerMoved(egui::pos2(700.0, 400.0)));
        for _ in 0..10 {
            h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, dy), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
            h.step();
        }
        for _ in 0..30 {
            h.step();
        }
    };
    wheel(&mut h, -60.0);
    assert_eq!(on(&h), ["select c.name,"]);
    wheel(&mut h, -150.0);
    assert_eq!(on(&h), ["select c.name,", "where c.id > 1"]);
    shot(&mut h, "notebook-lines");
    // Below the header, its buttons free.
    let r = h.state().rt[&key0].ed.sticky_spot().unwrap();
    let head = h.get_all_by_label("[1]").next().unwrap().rect();
    assert!(head.max.y as f32 <= r.top() + 1.0 && r.top() - (head.max.y as f32) < 16.0, "{head:?} {r:?}");
    // A click goes to WHERE, in sight under what stays.
    let pos = egui::pos2(r.left() + 250.0, r.bottom() - 5.0);
    h.input_mut().events.push(egui::Event::PointerMoved(pos));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    for _ in 0..10 {
        h.step();
    }
    let at = text.find("where").unwrap();
    let hid = |h: &Harness<'static, App>| {
        let ed = &h.state().rt[&key0].ed;
        ed.sticky_bottom().is_some_and(|b| ed.caret_top.unwrap() < b - 0.5) || ed.caret_top.unwrap() < r.top() - 0.5
    };
    assert_eq!(h.state().rt[&key0].ed.cursor, Some((at, at)));
    assert!(!hid(&h), "{:?} {:?}", h.state().rt[&key0].ed.caret_top, h.state().rt[&key0].ed.sticky_spot());
    // Up by keys: never under them.
    for _ in 0..40 {
        key(&mut h, egui::Key::ArrowUp, egui::Modifiers::NONE);
        h.step();
        h.step();
        assert!(!hid(&h), "{:?} {:?}", h.state().rt[&key0].ed.caret_top, h.state().rt[&key0].ed.sticky_spot());
    }
    shot(&mut h, "notebook-lines-up");
    // Past the cell: gone.
    wheel(&mut h, -600.0);
    assert!(on(&h).is_empty());
}

/// A cell's middle (the line above the table may show its value too: the
/// cell comes after).
fn cell_at(h: &Harness<'static, App>, value: &str) -> egui::Pos2 {
    h.get_all_by_label(value).last().unwrap_or_else(|| panic!("no «{value}»")).rect().center()
}

fn click_with(h: &mut Harness<'static, App>, p: egui::Pos2, modifiers: egui::Modifiers) {
    h.input_mut().events.push(egui::Event::ModifiersChanged(modifiers));
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers });
        h.step();
    }
    h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    // (Two clicks in a row aren't a double one.)
    std::thread::sleep(Duration::from_millis(1));
    for _ in 0..30 {
        h.step();
    }
}

fn paste_text(h: &mut Harness<'static, App>, s: &str) {
    h.input_mut().events.push(egui::Event::Paste(s.into()));
    h.step();
    h.step();
}

/// What the last frames put on the clipboard.
fn copied(h: &mut Harness<'static, App>) -> String {
    h.input_mut().events.push(egui::Event::Copy);
    h.step();
    h.output().platform_output.commands.iter().find_map(|c| if let egui::OutputCommand::CopyText(s) = c { Some(s.clone()) } else { None }).expect("copied")
}

#[test]
fn result_rows_changed() {
    for (round, scale) in [1.0f32, 1.25].into_iter().enumerate() {
        let script = "select * from customers where id < 12 order by id;\n\nselect name, count(*) n from customers group by name;\n";
        let (mut h, _g) = harness_at("edit-rows", script, false, scale);
        let id = h.state().tab().id.clone();
        focus_editor(&mut h, 3);
        key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
        settle(&mut h);
        let v = |h: &Harness<'static, App>| -> *const crate::app::ResultView { &h.state().rt[&id].results[0] };
        macro_rules! v {
            () => {
                unsafe { &*v(&h) }
            };
        }
        macro_rules! e {
            () => {
                v!().edit.as_ref().expect("its lock's off")
            };
        }
        h.state_mut().results_max = true;
        for _ in 0..5 {
            h.step();
        }
        // Several cells: Ctrl adds, Shift takes all between.
        let (a, b) = (cell_at(&h, "Customer 2"), cell_at(&h, "c5@example.com"));
        click_with(&mut h, a, egui::Modifiers::NONE);
        click_with(&mut h, b, egui::Modifiers::COMMAND);
        assert_eq!(v!().cells.iter().copied().collect::<Vec<_>>(), vec![(1, 1), (4, 2)]);
        assert_eq!(copied(&mut h), "Customer 2\t\n\tc5@example.com");
        click_with(&mut h, a, egui::Modifiers::NONE);
        click_with(&mut h, b, egui::Modifiers::SHIFT);
        assert_eq!(v!().cells.len(), 8);
        shot(&mut h, &format!("edit-cells-{round}"));
        assert_eq!(copied(&mut h).lines().next(), Some("Customer 2\tc2@example.com"));
        h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        key(&mut h, egui::Key::ArrowDown, egui::Modifiers::SHIFT);
        h.input_mut().events.push(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.step();
        assert_eq!(v!().cells.len(), 10, "Shift and an arrow go on with the run");
        click_with(&mut h, a, egui::Modifiers::NONE);
        assert!(v!().cells.is_empty() && v!().sel == Some((1, 1)));
        // Locked: typing changes nothing; nothing to undo either.
        type_text(&mut h, "x");
        assert!(v!().edit.is_none());
        h.state_mut().edit_act(&id, 0, Act::Lock);
        settle(&mut h);
        assert!(e!().open(), "{:?}", h.state().toast);
        // Typed over a cell, Enter: taken, one down.
        click_with(&mut h, a, egui::Modifiers::NONE);
        type_text(&mut h, "Новое имя");
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(e!().drafts.cells.get(&(1, 1)), Some(&Some("Новое имя".into())));
        assert_eq!(v!().sel, Some((2, 1)));
        // Escape drops what's typed (and leaves the table the keys).
        type_text(&mut h, "no");
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        assert_eq!(e!().drafts.cells.len(), 1);
        assert!(h.state().area == crate::nav::Area::Results && e!().typing.is_none());
        // Delete: NULL where the column takes it; undone.
        let mail = cell_at(&h, "c3@example.com");
        click_with(&mut h, mail, egui::Modifiers::NONE);
        key(&mut h, egui::Key::Delete, egui::Modifiers::NONE);
        assert_eq!(e!().drafts.cells.get(&(2, 2)), Some(&None));
        key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
        assert_eq!(e!().drafts.cells.len(), 1);
        key(&mut h, egui::Key::Delete, egui::Modifiers::NONE);
        // A row's end, by the button.
        let gone = cell_at(&h, "Customer 7");
        click_with(&mut h, gone, egui::Modifiers::NONE);
        h.state_mut().edit_act(&id, 0, Act::Delete);
        h.step();
        assert!(e!().drafts.gone.contains(&6));
        // A whole row copied, pasted into a new one: its id makes itself.
        {
            let v = &mut h.state_mut().rt.get_mut(&id).unwrap().results[0];
            v.rows_picked = [3].into();
        }
        let row = copied(&mut h);
        assert_eq!(row, "4\tCustomer 4\tc4@example.com\t1");
        key(&mut h, egui::Key::Insert, egui::Modifiers::NONE);
        h.step();
        assert_eq!(e!().at_new, Some((0, 1)));
        paste_text(&mut h, &row);
        use crate::edit::New;
        assert_eq!(e!().drafts.new[0], vec![New::Unset, New::Text("Customer 4".into()), New::Text("c4@example.com".into()), New::Text("1".into())]);
        // A second one typed by hand, cell after cell.
        key(&mut h, egui::Key::Insert, egui::Modifiers::NONE);
        h.step();
        type_text(&mut h, "Вторая");
        key(&mut h, egui::Key::Tab, egui::Modifiers::NONE);
        type_text(&mut h, "b@x");
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(e!().drafts.new[1][1..3], [New::Text("Вторая".into()), New::Text("b@x".into())]);
        // Totals: a row of the table's own.
        crate::results::set_total(&mut h.state_mut().rt.get_mut(&id).unwrap().results[0], 0, crate::results::Agg::Sum);
        for _ in 0..3 {
            h.step();
        }
        shot(&mut h, &format!("edit-rows-{round}"));
        // Nothing's written yet.
        let path = h.state().live["lite"].spec.database.clone();
        let one = |q: &str| -> i64 { rusqlite::Connection::open(&path).unwrap().query_row(q, [], |r| r.get(0)).unwrap() };
        assert_eq!(one("select count(*) from customers where name like 'Customer%'"), 300);
        rusqlite::Connection::open(&path).unwrap().execute("delete from orders where customer_id = 7", []).unwrap();
        // Running again would lose them: asked.
        let ctx = h.ctx.clone();
        h.state_mut().run(&ctx, false, false);
        h.step();
        h.step();
        assert_eq!(h.state().edit_ask.len(), 1);
        shot(&mut h, &format!("edit-ask-{round}"));
        key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(h.state().edit_ask.is_empty() && e!().drafts.count() == 5, "{:?}", e!().drafts);
        // The window's own Commit writes them, all together.
        h.state_mut().commit_current(true);
        settle(&mut h);
        assert!(e!().error.is_none(), "{:?}", e!().error);
        assert_eq!(e!().drafts.count(), 0);
        assert_eq!(one("select count(*) from customers"), 301);
        assert_eq!(one("select count(*) from customers where name = 'Новое имя' and id = 2"), 1);
        assert_eq!(one("select count(*) from customers where email is null and id = 3"), 1);
        assert_eq!(one("select count(*) from customers where id = 7"), 0);
        // Shown as they're in the database now (the new ids too).
        assert_eq!(v!().table.rows.len(), 12);
        assert_eq!(v!().table.rows[10][0].as_deref(), Some("301"));
        assert_eq!(v!().table.rows[11], vec![Some("302".into()), Some("Вторая".into()), Some("b@x".into()), Some("1".into())], "the default's shown");
        shot(&mut h, &format!("edit-done-{round}"));
        // What the database won't take: none of it stays, the changes do.
        let name = cell_at(&h, "Customer 5");
        click_with(&mut h, name, egui::Modifiers::NONE);
        type_text(&mut h, "пять");
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        let eid = h.get_all_by_label("Customer 6").last().unwrap().rect().left_center() - egui::vec2(20.0, 0.0);
        click_with(&mut h, eid, egui::Modifiers::NONE);
        assert_eq!(v!().sel.map(|s| s.1), Some(0));
        type_text(&mut h, "1");
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        h.state_mut().edit_act(&id, 0, Act::Commit);
        settle(&mut h);
        assert!(e!().error.is_some() && e!().drafts.cells.len() == 2);
        assert_eq!(one("select count(*) from customers where name = 'пять'"), 0);
        shot(&mut h, &format!("edit-failed-{round}"));
        // The lock put back asks; then it's shut.
        h.state_mut().edit_act(&id, 0, Act::Lock);
        assert_eq!(h.state().edit_ask.len(), 1);
        h.state_mut().edit_ask.clear();
        h.state_mut().edit_act(&id, 0, Act::Discard);
        h.state_mut().edit_act(&id, 0, Act::Lock);
        assert!(v!().edit.is_none());
        // Gathered rows can't be changed: told at once.
        h.state_mut().results_max = false;
        h.step();
        focus_editor(&mut h, script.find("count").unwrap());
        key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
        settle(&mut h);
        h.state_mut().edit_act(&id, 0, Act::Lock);
        assert!(v!().edit.is_none());
        assert!(h.state().toast.as_ref().unwrap().0.contains("GROUP BY"));
    }
}

#[test]
fn notebook_rows_changed() {
    let (mut h, _g) = harness_at("edit-notebook", "", false, 1.25);
    h.state_mut().settings.theme = crate::config::ThemePref::Light;
    h.state_mut().toggle_notebook();
    let tab = h.state().tab().id.clone();
    let cell = {
        let nb = h.state_mut().tab_mut().notebook.as_mut().unwrap();
        // (Wider than the room: the new rows scroll along.)
        nb.cells[0].text = "select id, customer_id, total, note, total * 2 as twice, note || ' and a longer text made of it' as long_one, customer_id as again, note as note2, total as total2, id as id2, 'x' as one, 'y' as two, 'z' as three from orders where id <= 40".into();
        nb.cells[0].id.clone()
    };
    let ctx = h.ctx.clone();
    h.state_mut().run_cells(&ctx, Some(cell.clone()));
    settle(&mut h);
    let key_ = App::cell_key(&tab, &cell);
    h.state_mut().edit_act(&key_, 0, Act::Lock);
    settle(&mut h);
    {
        let v = &mut h.state_mut().rt.get_mut(&key_).unwrap().results[0];
        let e = v.edit.as_ref().expect("its lock's off");
        assert!(e.can(2, false) && !e.can(4, false) && !e.can(5, false), "expressions aren't changed");
        crate::results::set_total(v, 2, crate::results::Agg::Avg);
        crate::results::set_total(v, 0, crate::results::Agg::Count);
    }
    // Its focus goes to the cell whose table's worked in.
    h.state_mut().rt.get_mut(&tab).unwrap().cell_focus = None;
    let p = cell_at(&h, "gift");
    click_at(&mut h, p, egui::PointerButton::Primary);
    h.step();
    assert_eq!(h.state().rt[&tab].cell_focus.as_deref(), Some(cell.as_str()));
    for k in 0..7 {
        key(&mut h, egui::Key::Insert, egui::Modifiers::NONE);
        h.step();
        type_text(&mut h, &format!("{}", k + 1));
        key(&mut h, egui::Key::Tab, egui::Modifiers::NONE);
        type_text(&mut h, if k == 6 { "oops" } else { "10,5" });
        key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    }
    for _ in 0..5 {
        h.step();
    }
    shot(&mut h, "edit-notebook");
    let e = |h: &Harness<'static, App>| h.state().rt[&key_].results[0].edit.as_ref().unwrap().drafts.clone();
    assert_eq!(e(&h).new.len(), 7);
    // The tab can't be shut over them unasked.
    h.state_mut().ask_close_tabs(0, vec![tab.clone()]);
    assert_eq!(h.state().edit_ask.len(), 1);
    h.state_mut().edit_ask.clear();
    // Past the right edge with Tab: the column comes into sight.
    for _ in 0..12 {
        key(&mut h, egui::Key::ArrowRight, egui::Modifiers::NONE);
    }
    for _ in 0..40 {
        h.step();
    }
    shot(&mut h, "edit-notebook-right");
    h.state_mut().commit_current(true);
    settle(&mut h);
    assert_eq!(e(&h).count(), 0, "{:?}", h.state().toast);
    let path = h.state().live["lite"].spec.database.clone();
    let n: i64 = rusqlite::Connection::open(&path).unwrap().query_row("select count(*) from orders where id > 3000 and total = 10.5", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 6);
    assert_eq!(h.state().rt[&key_].results[0].table.rows.len(), 47);
}

/// A variable font picked (its bold is an instance inside the one file):
/// the window goes on, keeps it, and opens with it next time.
#[test]
#[cfg(target_os = "linux")]
fn variable_font_picked() {
    let Some(name) = ["Adwaita Sans", "Cantarell", "Inter"].into_iter().find(|n| crate::fonts::families().iter().any(|f| f.0 == *n)) else { return };
    let (mut h, _g) = harness("variable-font", SCRIPT, false);
    h.state_mut().settings.fonts.ui = name.into();
    h.state_mut().settings.fonts.code = name.into();
    settle(&mut h);
    assert!(h.state().toast.is_none(), "{:?}", h.state().toast);
    shot(&mut h, "variable-font");
    let ctx = h.ctx.clone();
    assert!(crate::fonts::install(&ctx, &h.state().settings.fonts.clone()).is_empty());
}

/// Steps until the change's window closed itself or said something.
fn password_changed(h: &mut Harness<'static, App>) {
    for _ in 0..600 {
        h.step();
        if h.state().pw_change.is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    shot(h, "password-stuck");
    panic!("not changed");
}

fn type_in(h: &mut Harness<'static, App>, id: &str, s: &str) {
    h.ctx.memory_mut(|m| m.request_focus(egui::Id::new(id)));
    h.step();
    type_text(h, s);
}

#[test]
fn password_told_and_changed() {
    let Ok(v) = std::env::var("ZAPROS_TEST_PG") else { return };
    let p: Vec<String> = v.split(':').map(String::from).collect();
    let (mut h, _g) = harness("password", SCRIPT, true);
    let admin = h.state().spec("pg").unwrap().clone();
    let sql = |q: &str| crate::db::open(&admin, &p[4]).unwrap().run_limit(q, 10, &mut |_| {}).map(|_| ());
    sql("drop role if exists zap_ui").unwrap();
    sql("create role zap_ui login password 'old'").unwrap();
    sql("do $$ begin execute format('alter role zap_ui valid until %L', now() + interval '5 days 1 hour'); end $$").unwrap();
    // Two connections of the one user: a saved password, and one typed in.
    for (id, save) in [("own", true), ("twin", true), ("typed", false)] {
        h.state_mut().conns.list.push(Spec { id: id.into(), name: format!("{id} (zap_ui)"), user: "zap_ui".into(), save_password: save, ..admin.clone() });
        if save {
            crate::secrets::set(id, "old").unwrap();
        }
    }
    let ctx = h.ctx.clone();
    let typed = h.state().spec("typed").unwrap().clone();
    h.state_mut().start_live(&ctx, typed, "old".into());
    h.state_mut().ensure_live(&ctx, "own", None);
    settle(&mut h);
    assert!(h.state().pw_soon("own").is_some_and(|s| s.contains("через 5 дней")), "{:?}", h.state().pw_soon("own"));
    assert!(h.state().pw_soon("lite").is_none());
    shot(&mut h, "password-strip");
    // Put off till tomorrow: the user's other connection too.
    h.get_by_label("Завтра").click();
    h.step();
    h.step();
    assert!(h.query_by_label("Завтра").is_none());
    h.state_mut().session.pw_later.clear();
    h.step();
    h.get_by_label("Сменить…").click();
    h.step();
    h.step();
    type_in(&mut h, "pw-new", "Новый_1");
    type_in(&mut h, "pw-again", "Новый_2");
    h.step();
    shot(&mut h, "password-window");
    h.get_by_label("Пароли не совпадают");
    key(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    type_text(&mut h, "1");
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    password_changed(&mut h);
    settle(&mut h);
    // Kept everywhere: in the store, for the twin, for the one typed in.
    for id in ["own", "twin"] {
        assert_eq!(crate::secrets::get(id).as_deref(), Some("Новый_1"), "{id}");
    }
    let l = &h.state().live["typed"];
    assert_eq!(l.pass.read(&l.spec), "Новый_1");
    assert!(h.state().toast.as_ref().unwrap().0.contains("twin"), "{:?}", h.state().toast);
    // A new session of a connection open all along logs in with it.
    assert!(!h.state().live["typed"].seats[""].up);
    h.state().live["typed"].seats[""].worker.send(crate::db::Req::Connect);
    for _ in 0..400 {
        h.step();
        if h.state().live["typed"].seats[""].up {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(h.state().live["typed"].seats[""].up);
    // Wrong: told in the window, nothing changed.
    h.state_mut().change_password("own", false);
    h.step();
    type_in(&mut h, "pw-old", "wrong");
    type_in(&mut h, "pw-new", "x1");
    type_in(&mut h, "pw-again", "x1");
    h.get_by_label("Сменить").click();
    for _ in 0..200 {
        h.step();
        std::thread::sleep(Duration::from_millis(5));
    }
    shot(&mut h, "password-refused");
    assert!(h.state().pw_change.is_some());
    assert_eq!(crate::secrets::get("own").as_deref(), Some("Новый_1"));
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    assert!(h.state().pw_change.is_none());
    for id in ["own", "typed"] {
        h.state_mut().disconnect(id);
    }
    sql("drop role zap_ui").unwrap();
}

/// Refused only for its term: the window to change it opens by itself,
/// and the connection goes on with the new one.
#[test]
fn expired_password_changed_at_login() {
    let Ok(v) = std::env::var("ZAPROS_TEST_MY") else { return };
    let p: Vec<&str> = v.split(':').collect();
    let (mut h, _g) = harness("password-expired", SCRIPT, false);
    let root = Spec { id: "my".into(), name: "магазин".into(), kind: Kind::MySql, host: p[0].into(), port: p[1].parse().unwrap(), user: "root".into(), ..Default::default() };
    let pw = p[4].to_string();
    let sql = |q: &str| crate::db::open(&root, &pw).unwrap().run_limit(q, 10, &mut |_| {}).map(|_| ());
    sql("drop user if exists zap_ui").unwrap();
    sql("create user zap_ui identified by 'old' password expire").unwrap();
    h.state_mut().conns.list.push(Spec { user: "zap_ui".into(), ..root.clone() });
    crate::secrets::set("my", "old").unwrap();
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "my", None);
    settle(&mut h);
    assert!(h.state().pw_change.is_some() && h.state().ask.is_none());
    h.get_by_label("Придумать").click();
    h.step();
    h.step();
    shot(&mut h, "password-expired");
    h.get_by_label("Сменить").click();
    password_changed(&mut h);
    settle(&mut h);
    assert!(h.state().live["my"].state == ConnState::Ready, "{:?}", h.state().live["my"].state);
    assert_eq!(crate::secrets::get("my").unwrap().len(), 20);
    h.state_mut().disconnect("my");
    sql("drop user zap_ui").unwrap();
}

/// shop_pkg in two parts in a tab of an Oracle connection (not connected).
fn pkg_tab(h: &mut Harness<'static, App>, lock: Option<bool>) {
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    h.state_mut().conns.list.push(ora);
    let pkg = include_str!("../examples/seed/ora.sql");
    let a = pkg.find("create or replace package shop_pkg").unwrap();
    let b = pkg.find("create or replace function order_vat").unwrap();
    h.state_mut().new_tab(Some("SHOP_PKG".into()), pkg[a..b].to_string(), Some("ora".into()));
    h.state_mut().tab_mut().split_package();
    h.state_mut().tab_mut().lock = lock;
    h.state_mut().session.outline = true;
    h.state_mut().ask = None;
    settle(h);
    h.state_mut().ask = None;
    for _ in 0..5 {
        h.step();
    }
}

fn caret_text(h: &Harness<'static, App>) -> String {
    let st = h.state();
    let at = st.rt[&st.tab().id].ed.cursor.expect("a caret").0;
    st.tab().text[at..].chars().take(24).collect()
}

/// Where the byte `at` of the editor's text is on the screen (the caret's
/// put there).
fn char_pos(h: &mut Harness<'static, App>, at: usize) -> egui::Pos2 {
    focus_editor(h, at);
    for _ in 0..40 {
        h.step();
    }
    h.state().rt[&h.state().tab().id].ed.caret_at.unwrap()
}

#[test]
fn objects_code_is_locked() {
    let (mut h, _g) = harness("lock", "", false);
    pkg_tab(&mut h, Some(true));
    let was = h.state().tab().text.clone();
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, 10);
    let before = h.state().rt[&id].ed.cursor;
    assert!(h.state().rt[&id].lock_nudge.is_none());
    shot(&mut h, "lock-shut");
    // Typing, erasing, a paste, a line moved or commented: nothing changes,
    // the caret stays, the lock says so.
    type_text(&mut h, "x");
    assert!(h.state().rt[&id].lock_nudge.is_some(), "the lock flashes");
    for _ in 0..8 {
        h.step();
    }
    shot(&mut h, "lock-nudged");
    for (k, m) in [(egui::Key::Enter, egui::Modifiers::NONE), (egui::Key::Tab, egui::Modifiers::NONE), (egui::Key::Backspace, egui::Modifiers::NONE), (egui::Key::Delete, egui::Modifiers::NONE), (egui::Key::D, egui::Modifiers::COMMAND), (egui::Key::Slash, egui::Modifiers::COMMAND), (egui::Key::ArrowDown, egui::Modifiers::ALT | egui::Modifiers::SHIFT), (egui::Key::Z, egui::Modifiers::COMMAND)] {
        h.state_mut().rt.get_mut(&id).unwrap().lock_nudge = None;
        key(&mut h, k, m);
        h.step();
        assert_eq!(h.state().tab().text, was, "{k:?}");
        assert_eq!(h.state().rt[&id].ed.cursor, before, "{k:?}: the caret stays");
        assert!(h.state().rt[&id].lock_nudge.is_some(), "{k:?}: the lock flashes");
    }
    h.input_mut().events.push(egui::Event::Paste("drop".into()));
    h.step();
    h.state_mut().format();
    h.step();
    assert_eq!(h.state().tab().text, was);
    // The arrows still move.
    h.state_mut().rt.get_mut(&id).unwrap().lock_nudge = None;
    key(&mut h, egui::Key::ArrowRight, egui::Modifiers::NONE);
    h.step();
    assert_ne!(h.state().rt[&id].ed.cursor, before);
    assert!(h.state().rt[&id].lock_nudge.is_none());
    // Unlocked by a click: typed in as ever.
    let p = h.get_by_label("Защищено от правки").rect().center();
    click_at(&mut h, p, egui::PointerButton::Primary);
    assert_eq!(h.state().tab().lock, Some(false));
    focus_editor(&mut h, 0);
    type_text(&mut h, "x");
    h.step();
    assert!(h.state().tab().text.starts_with('x'));
    shot(&mut h, "lock-open");
    assert!(h.query_by_label("Правка разрешена").is_some());
}

#[test]
fn own_scripts_have_no_lock() {
    let (mut h, _g) = harness("lock-none", "select 1;\n", false);
    settle(&mut h);
    assert_eq!(h.state().tab().lock, None);
    assert!(h.query_by_label("Защищено от правки").is_none());
}

#[test]
fn package_function_there_and_back() {
    let (mut h, _g) = harness("pkg-twin", "", false);
    pkg_tab(&mut h, Some(true));
    focus_editor(&mut h, 0);
    // The structure: the part on screen only.
    assert_eq!(h.get_all_by_label("→ customer_ltv").count(), 1);
    let at = h.state().tab().text.find("customer_ltv").unwrap();
    // Ctrl+click on the declaration: the body's heading.
    let p = char_pos(&mut h, at + 2);
    click_with(&mut h, p, egui::Modifiers::COMMAND);
    assert!(h.state().tab().on_body, "the body's shown");
    assert!(caret_text(&h).starts_with("customer_ltv"), "{}", caret_text(&h));
    shot(&mut h, "twin-body");
    // And back, by the menu.
    let p = h.state().rt[&h.state().tab().id].ed.caret_at.unwrap() + egui::vec2(12.0, 0.0);
    click_at(&mut h, p, egui::PointerButton::Secondary);
    for _ in 0..5 {
        h.step();
    }
    shot(&mut h, "twin-menu");
    let b = h.get_by_label_contains("К объявлению customer_ltv").rect().center();
    click_at(&mut h, b, egui::PointerButton::Primary);
    for _ in 0..10 {
        h.step();
    }
    assert!(!h.state().tab().on_body);
    assert!(caret_text(&h).starts_with("customer_ltv"));
    // The structure's row has the menu too.
    let r = h.get_by_label("→ customer_ltv").rect().center();
    click_at(&mut h, r, egui::PointerButton::Secondary);
    for _ in 0..5 {
        h.step();
    }
    shot(&mut h, "twin-panel-menu");
    let b = h.get_by_label_contains("К телу customer_ltv").rect().center();
    click_at(&mut h, b, egui::PointerButton::Primary);
    for _ in 0..10 {
        h.step();
    }
    assert!(h.state().tab().on_body && caret_text(&h).starts_with("customer_ltv"));
}

#[test]
fn structure_row_clicked_again_after_scrolling_away() {
    let mut text = String::from("select 1 as first_one;\n");
    for i in 0..200 {
        text += &format!("select {i} from t{i};\n");
    }
    let (mut h, _g) = harness("outline-again", &text, false);
    h.state_mut().session.outline = true;
    focus_editor(&mut h, 0);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let top = |h: &Harness<'static, App>| h.state().rt[&id].ed.text_rect.unwrap().top();
    let row = h.get_by_label("→ SELECT … FROM t3").rect().center();
    click_at(&mut h, row, egui::PointerButton::Primary);
    for _ in 0..40 {
        h.step();
    }
    let home = top(&h);
    // The wheel takes the text away; the caret's still there.
    let over = egui::pos2(500.0, 300.0);
    h.input_mut().events.push(egui::Event::PointerMoved(over));
    h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -1500.0), phase: egui::TouchPhase::Move, modifiers: egui::Modifiers::NONE });
    for _ in 0..60 {
        h.step();
    }
    assert!(top(&h) < home - 500.0, "scrolled away: {} {home}", top(&h));
    let c = h.state().rt[&id].ed.cursor;
    click_at(&mut h, row, egui::PointerButton::Primary);
    for _ in 0..60 {
        h.step();
    }
    assert_eq!(h.state().rt[&id].ed.cursor.map(|c| c.0), c.map(|c| c.0));
    assert!((top(&h) - home).abs() < 2.0, "back in sight: {} {home}", top(&h));
    // A slow press (egui's no click) goes there too.
    let row = h.get_by_label("→ SELECT … FROM t5").rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(row));
    h.step();
    h.input_mut().events.push(egui::Event::PointerButton { pos: row, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    for _ in 0..70 {
        h.step();
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: row, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    for _ in 0..5 {
        h.step();
    }
    assert!(caret_text(&h).starts_with("select 5 from t5"), "{}", caret_text(&h));
}

#[test]
fn hints_taken_by_a_click() {
    let text = "select o.\n  from orders o";
    let (mut h, _g) = harness("hints-click", text, false);
    settle(&mut h);
    focus_editor(&mut h, 9);
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    for _ in 0..3 {
        h.step();
    }
    let id = h.state().tab().id.clone();
    let row = {
        let n = h.get_by_label_contains("  total").rect();
        // Beside its name: the whole row clicks.
        egui::pos2(n.right() + 60.0, n.center().y)
    };
    h.input_mut().events.push(egui::Event::PointerMoved(row));
    h.step();
    h.step();
    shot(&mut h, "hints-hover");
    // (A hand's press is some frames long.)
    h.input_mut().events.push(egui::Event::PointerButton { pos: row, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    for _ in 0..6 {
        h.step();
        assert!(h.state().rt[&id].ed.popup.is_some(), "the list stays while pressed");
    }
    h.input_mut().events.push(egui::Event::PointerButton { pos: row, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().tab().text.starts_with("select o.total\n"), "{}", h.state().tab().text);
    assert!(h.state().rt[&id].ed.popup.is_none());
    // Typed on at once, after what was put in.
    type_text(&mut h, ",");
    h.step();
    assert!(h.state().tab().text.starts_with("select o.total,\n"), "{}", h.state().tab().text);
    // A click elsewhere closes the list.
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    assert!(h.state().rt[&id].ed.popup.is_some());
    click_at(&mut h, egui::pos2(600.0, 400.0), egui::PointerButton::Primary);
    h.step();
    assert!(h.state().rt[&id].ed.popup.is_none());
}

#[test]
fn opened_from_the_database_locked() {
    let (mut h, _g) = harness("lock-db", "", false);
    settle(&mut h);
    h.state_mut().request_children("lite", Vec::new());
    settle(&mut h);
    // Beside (Ctrl+click in the tree, a search), and by a double click.
    h.state_mut().open_source_next("lite", vec!["tables".into(), "orders".into()], crate::db::ObjKind::Table, "orders".into());
    settle(&mut h);
    assert_eq!(h.state().tab().lock, Some(true));
    assert!(h.state().tab().text.to_lowercase().contains("orders"), "{}", h.state().tab().text);
    h.state().live["lite"].meta.send(crate::db::Req::Source { path: vec!["tables".into(), "orders".into()], kind: crate::db::ObjKind::Table, open_as: "orders again".into(), into: None });
    for _ in 0..200 {
        std::thread::sleep(Duration::from_millis(5));
        h.step();
        if h.state().tab().title == "orders again" {
            break;
        }
    }
    assert_eq!((h.state().tab().title.as_str(), h.state().tab().lock), ("orders again", Some(true)));
    // Replace in all leaves it as it is.
    let was = h.state().tab().text.clone();
    h.state_mut().format();
    assert_eq!(h.state().tab().text, was);
}

#[test]
fn hint_in_the_middle_of_a_word() {
    let (mut h, _g) = harness("hint-mid", "select o.customer_id\n  from orders o", false);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    focus_editor(&mut h, "select o.cust".len());
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    h.step();
    assert!(h.state().rt[&id].ed.popup.as_ref().is_some_and(|p| p.hints.items[0].label == "customer_id"));
    key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
    h.step();
    assert_eq!(h.state().tab().text, "select o.customer_id\n  from orders o");
    // The caret past the whole word.
    assert_eq!(h.state().rt[&id].ed.cursor.unwrap().0, "select o.customer_id".len());
}

#[test]
fn export_name_dimmed_when_empty() {
    let (mut h, _g) = harness("export-name", SCRIPT, false);
    settle(&mut h);
    focus_editor(&mut h, 30);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    crate::results::export_of(h.state_mut(), &id, 0);
    h.step();
    h.step();
    let path = |h: &Harness<'static, App>| h.state().export.as_ref().unwrap().2.path.file_name().unwrap().to_string_lossy().into_owned();
    let own = path(&h);
    assert!(own.starts_with("result-"));
    let field = h.get_all_by_value(own.trim_end_matches(".csv")).next().unwrap().rect().center();
    click_at(&mut h, field, egui::PointerButton::Primary);
    key(&mut h, egui::Key::A, egui::Modifiers::COMMAND);
    key(&mut h, egui::Key::Backspace, egui::Modifiers::NONE);
    for _ in 0..3 {
        h.step();
    }
    // Emptied: it stays empty, the usual name dimmed (and saved as).
    assert!(h.state().export.as_ref().unwrap().2.unnamed);
    assert_eq!(path(&h), own);
    shot(&mut h, "export-unnamed");
    // Typed: just that.
    type_text(&mut h, "orders");
    h.step();
    assert_eq!(path(&h), "orders.csv");
    assert!(!h.state().export.as_ref().unwrap().2.unnamed);
}

/// Frames till `ok` (a worker's answer on its way).
fn until(h: &mut Harness<'static, App>, what: &str, ok: impl Fn(&App) -> bool) {
    for _ in 0..1500 {
        h.step();
        if ok(h.state()) {
            h.step();
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    let st = h.state();
    panic!("never came: {what}; log {:?}", st.rt.get(&st.tab().id).map(|r| r.log.iter().map(|l| l.text.clone()).collect::<Vec<_>>()));
}

/// Looks at the shown tab's object now, and waits for what's said.
fn look(h: &mut Harness<'static, App>) {
    let id = h.state().tab().id.clone();
    h.state_mut().rt.get_mut(&id).unwrap().drift.due = true;
    until(h, "a look at the database", |a| a.rt[&id].drift.idle() && !a.rt[&id].drift.due);
}

fn drift_open(a: &App) -> bool {
    a.rt[&a.tab().id].drift.open
}

fn press(h: &mut Harness<'static, App>, label: &str) {
    let p = h.get_by_label(label).rect().center();
    click_at(h, p, egui::PointerButton::Primary);
    h.step();
}

/// big_orders opened from the file and unlocked, the caret in it.
fn view_tab(h: &mut Harness<'static, App>) -> impl Fn(&str) -> rusqlite::Connection + use<> {
    settle(h);
    h.state_mut().request_children("lite", Vec::new());
    settle(h);
    h.state_mut().tx_seat("lite", "", crate::db::TxOp::Auto(true));
    h.state_mut().open_source_next("lite", vec!["views".into(), "big_orders".into()], crate::db::ObjKind::View, "big_orders".into());
    until(h, "the view's code", |a| a.tab().origin.is_some());
    h.state_mut().tab_mut().lock = Some(false);
    let path = h.state().spec("lite").unwrap().database.clone();
    move |sql: &str| {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(sql).unwrap();
        c
    }
}

const OTHERS: &str = "drop view big_orders; create view big_orders as\nselect id, total\nfrom orders\nwhere total > 500;";

#[test]
fn objects_code_is_no_notebook() {
    let (mut h, _g) = harness("no-notebook", "select 1;\n", false);
    h.set_size(egui::vec2(1800.0, 800.0));
    settle(&mut h);
    assert!(h.query_by_label_contains("Блокнот").is_some());
    let _db = view_tab(&mut h);
    h.step();
    assert!(h.query_by_label_contains("Блокнот").is_none(), "no switch over an object's code");
    for lock in [Some(false), Some(true)] {
        h.state_mut().tab_mut().lock = lock;
        h.state_mut().toggle_notebook();
        assert!(!h.state().tab().is_notebook());
    }
    // One made so by an older build goes back, locked or not.
    h.state_mut().tab_mut().set_notebook(true, crate::sql::Dialect::Sqlite);
    h.state_mut().toggle_notebook();
    assert!(!h.state().tab().is_notebook());
}

#[test]
fn changed_in_the_database_untouched_here() {
    let (mut h, _g) = harness("drift-follow", "", false);
    let db = view_tab(&mut h);
    look(&mut h);
    assert!(!drift_open(h.state()));
    db(OTHERS);
    look(&mut h);
    // Not edited here: the code's simply the new one.
    assert!(h.state().tab().text.contains("total > 500"), "{}", h.state().tab().text);
    assert!(!drift_open(h.state()) && h.state().rt[&h.state().tab().id].drift.theirs.is_none());
    assert!(h.state().toast.as_ref().is_some_and(|t| t.0.contains("код во вкладке обновлён")));
    // Dropped there: the code stays.
    db("drop view big_orders");
    look(&mut h);
    assert!(h.state().tab().text.contains("total > 500"));
}

#[test]
fn changed_in_the_database_and_here() {
    let (mut h, _g) = harness("drift-window", "", false);
    let db = view_tab(&mut h);
    let end = h.state().tab().text.find(';').unwrap();
    focus_editor(&mut h, end);
    type_text(&mut h, " and note = 'gift'");
    let mine = h.state().tab().text.clone();
    assert!(mine.contains("gift"));
    db(OTHERS);
    look(&mut h);
    assert!(drift_open(h.state()), "the window's come by itself");
    assert_eq!(h.state().tab().text, mine);
    h.step();
    shot(&mut h, "drift-window");
    press(&mut h, "Что изменили в базе");
    shot(&mut h, "drift-was");
    // Put off: edited on, not asked again for the same change.
    press(&mut h, "Отложить до записи");
    assert!(!drift_open(h.state()));
    look(&mut h);
    assert!(!drift_open(h.state()), "once for a change");
    shot(&mut h, "drift-later");
    // Its mark brings the window back; another change there too.
    press(&mut h, "⚠ Изменён в базе");
    assert!(drift_open(h.state()));
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    h.step();
    assert!(!drift_open(h.state()));
    db("drop view big_orders; create view big_orders as select id from orders where total > 900;");
    look(&mut h);
    assert!(drift_open(h.state()), "a new change there asks anew");
    // The database's taken; undo brings ours back.
    press(&mut h, "⟲ Отменить мои правки");
    assert!(h.state().tab().text.contains("total > 900"));
    look(&mut h);
    assert!(!drift_open(h.state()) && h.query_by_label("⚠ Изменён в базе").is_none());
    for _ in 0..80 {
        h.step();
    }
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    h.step();
    assert_eq!(h.state().tab().text, mine, "Ctrl+Z after taking the database's");
}

#[test]
fn asked_again_before_its_written() {
    let (mut h, _g) = harness("drift-write", "", false);
    let db = view_tab(&mut h);
    let id = h.state().tab().id.clone();
    let mine = "DROP VIEW big_orders;\nCREATE VIEW big_orders AS select id, note from orders;\n";
    h.state_mut().tab_mut().text = mine.into();
    h.step();
    db(OTHERS);
    let there = |db: &dyn Fn(&str) -> rusqlite::Connection| db("select 1").query_row("select sql from sqlite_master where name = 'big_orders'", [], |r| r.get::<_, String>(0)).unwrap();
    let ctx = h.ctx.clone();
    // Nothing looked at it since: the run does, before anything's written.
    h.state_mut().settings.check_names = false;
    h.state_mut().run(&ctx, true, false);
    until(&mut h, "the window", drift_open);
    assert!(there(&db).contains("total > 500"), "not written yet");
    assert!(h.query_by_label("Точно записать поверх?").is_some());
    shot(&mut h, "drift-write");
    press(&mut h, "Пока не записывать");
    for _ in 0..40 {
        h.step();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(there(&db).contains("total > 500") && h.state().rt[&id].run.is_none());
    // Again, the same change there: asked again all the same.
    h.state_mut().run(&ctx, true, false);
    until(&mut h, "the window again", drift_open);
    press(&mut h, "Записать моё поверх");
    until(&mut h, "the run", |a| a.rt[&id].last_run.is_some() && a.rt[&id].run.is_none());
    assert!(there(&db).contains("id, note"), "{}", there(&db));
    // What it wrote is its own: no window, no mark, the text as typed.
    look(&mut h);
    assert!(!drift_open(h.state()) && h.state().rt[&id].drift.theirs.is_none());
    assert_eq!(h.state().tab().text, mine);
    // Other statements aren't held up.
    h.state_mut().tab_mut().text = "select 1;\n".into();
    db("drop view big_orders; create view big_orders as select 7 as seven;");
    h.step();
    h.state_mut().run(&ctx, true, false);
    assert!(h.state().rt[&id].run.is_some());
    settle(&mut h);
}

/// A run of untouched code that's old by now doesn't put the old one back.
#[test]
fn old_code_run_is_called_off() {
    let (mut h, _g) = harness("drift-old", "", false);
    let db = view_tab(&mut h);
    let id = h.state().tab().id.clone();
    db(OTHERS);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, true, false);
    until(&mut h, "the new code", |a| a.tab().text.contains("total > 500"));
    for _ in 0..40 {
        h.step();
    }
    assert!(h.state().rt[&id].run.is_none() && h.state().rt[&id].last_run.is_none());
    assert!(h.state().toast.as_ref().is_some_and(|t| t.0.contains("запуск отменён")));
}

/// What's typed in an object's code and not run is there after the window's
/// closed and opened again (and what it was compared with).
#[test]
fn unwritten_edits_outlive_the_window() {
    let (mut h, _g) = harness("drift-exit", "", false);
    let db = view_tab(&mut h);
    let end = h.state().tab().text.find(';').unwrap();
    focus_editor(&mut h, end);
    type_text(&mut h, " and note = 'gift'");
    let mine = h.state().tab().text.clone();
    let data = PathBuf::from(std::env::var("ZAPROS_DATA").unwrap());
    // (Closed at once, before the autosave's turn.)
    eframe::App::on_exit(h.state_mut(), None);
    drop(h);
    db(OTHERS);
    let s: crate::config::Session = serde_json::from_slice(&std::fs::read(data.join("session.json")).unwrap()).unwrap();
    let tab = s.workspaces.iter().flat_map(|w| &w.tabs).find(|t| t.title == "big_orders").expect("the tab");
    assert_eq!((tab.text.as_str(), tab.lock), (mine.as_str(), Some(false)));
    let mut h = Harness::builder().with_size([1280.0, 800.0]).with_step_dt(1.0 / 60.0).wgpu().build_eframe(|cc| App::new(cc));
    h.state_mut().settings.russian = Some(true);
    until(&mut h, "connected", |a| a.live.get("lite").is_some_and(|l| l.state == ConnState::Ready) || a.live.is_empty());
    assert_eq!(h.state().tab().text, mine);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    // Changed there meanwhile: told of once connected.
    until(&mut h, "the window after a restart", |a| a.rt.contains_key(&a.tab().id) && drift_open(a));
}

/// On the servers: their own text of what was run is taken as ours, others'
/// changes are told of, a transaction rolled back leaves no trace.
#[test]
fn drift_on_the_servers() {
    use crate::db::{ObjKind, TxOp};
    let (mut h, _g) = harness("drift-live", "", true);
    let other = |spec: &Spec, pw: &str, sql: &[&str]| {
        let mut s = crate::db::open(spec, pw).unwrap();
        for q in sql {
            s.run_limit(q, 0, &mut |_| {}).unwrap_or_else(|e| panic!("{q}: {}", e.message));
        }
    };
    let spec = |id: &str, kind: Kind, var: &str| {
        let v = std::env::var(var).ok()?;
        let p: Vec<String> = v.split(':').map(Into::into).collect();
        Some((Spec { id: id.into(), name: id.into(), kind, host: p[0].clone(), port: p[1].parse().unwrap(), database: p[2].clone(), user: p[3].clone(), save_password: true, tls: Tls::Disable, ..Default::default() }, p[4].clone()))
    };
    let ctx = h.ctx.clone();
    h.state_mut().settings.check_names = false;
    let open = |h: &mut Harness<'static, App>, conn: &str, path: &[&str], kind: ObjKind| {
        h.state_mut().open_source_next(conn, path.iter().map(|s| s.to_string()).collect(), kind, path.last().unwrap().to_string());
        until(h, "the code", |a| a.tab().origin.is_some() && a.live[conn].state == ConnState::Ready);
        h.state_mut().tab_mut().lock = Some(false);
        settle(h);
        h.state_mut().tx_seat(conn, "", TxOp::Auto(true));
    };
    let run = |h: &mut Harness<'static, App>| {
        let id = h.state().tab().id.clone();
        h.state_mut().rt.get_mut(&id).unwrap().last_run = None;
        h.state_mut().run(&ctx, true, false);
        assert!(h.state().confirm.is_none(), "{:?}", h.state().confirm.as_ref().map(|c| c.text.clone()));
        until(h, "the run's end", |a| a.rt[&id].last_run.is_some() && a.rt[&id].run.is_none());
        let errs: Vec<String> = h.state().rt[&id].log.iter().filter(|l| l.kind == crate::app::LogKind::Error).map(|l| l.text.clone()).collect();
        assert!(errs.is_empty(), "{errs:?}");
    };
    let clean = |h: &Harness<'static, App>| !drift_open(h.state()) && h.state().rt[&h.state().tab().id].drift.theirs.is_none();

    if let Some((sp, pw)) = spec("pg", Kind::Postgres, "ZAPROS_TEST_PG") {
        let make = "create or replace function zz_drift(x int) returns int language sql as $$ select x + 1 $$";
        other(&sp, &pw, &["drop view if exists zz_drift_v", "create view zz_drift_v as select 1 as a", make]);
        open(&mut h, "pg", &["public", "functions", "zz_drift(x integer)"], ObjKind::Function);
        // Ours, laid out by the server its own way: no window.
        let t = h.state().tab().text.clone();
        h.state_mut().tab_mut().text = "create or replace function public.zz_drift(x int) returns int language sql\nas $$ select x + 2 $$;\n".into();
        run(&mut h);
        look(&mut h);
        assert!(clean(&h));
        assert!(h.state().tab().origin.as_ref().unwrap().base[0].contains("x + 2"), "ours is what the next change is told from");
        assert_ne!(h.state().tab().text, t);
        // Someone's after that.
        other(&sp, &pw, &[make]);
        look(&mut h);
        assert!(drift_open(h.state()));
        press(&mut h, "⟲ Отменить мои правки");
        assert!(h.state().tab().text.contains("x + 1"));
        // A view replaced in an open transaction: the look doesn't hang on
        // its lock; rolled back, then committed.
        open(&mut h, "pg", &["public", "views", "zz_drift_v"], ObjKind::View);
        h.state_mut().tx_seat("pg", "", TxOp::Auto(false));
        let mine = "create or replace view public.zz_drift_v as select 1 as a, 2 as b;\n";
        for commit in [false, true] {
            h.state_mut().tab_mut().text = mine.into();
            run(&mut h);
            until(&mut h, "the open transaction", |a| a.live["pg"].seats[""].pending);
            for _ in 0..30 {
                h.step();
            }
            assert!(clean(&h));
            h.state_mut().tx_seat("pg", "", if commit { TxOp::Commit } else { TxOp::Rollback });
            until(&mut h, "its end", |a| !a.live["pg"].seats[""].pending);
            look(&mut h);
            assert!(clean(&h));
            let o = h.state().tab().origin.clone().unwrap();
            assert_eq!((o.base[0].contains("AS b"), o.applied), (commit, [false; 2]), "{}", o.base[0]);
            assert_eq!(h.state().tab().text, mine);
        }
        h.state_mut().tx_seat("pg", "", TxOp::Auto(true));
        other(&sp, &pw, &["drop view zz_drift_v", "drop function zz_drift(int)"]);
        h.state_mut().disconnect("pg");
    }
    if let Some((sp, pw)) = spec("ora", Kind::Oracle, "ZAPROS_TEST_ORA") {
        let head = "create or replace package zz_drift as\n  function f return number;\nend zz_drift;";
        let body = |n: u32| format!("create or replace package body zz_drift as\n  function f return number is\n  begin\n    return {n};\n  end f;\nend zz_drift;");
        other(&sp, &pw, &[head, &body(1)]);
        crate::secrets::set("ora", &pw).unwrap();
        h.state_mut().conns.list.push(sp.clone());
        open(&mut h, "ora", &[&sp.user.to_uppercase(), "packages", "ZZ_DRIFT"], ObjKind::Package);
        assert!(h.state().tab().other.is_some());
        look(&mut h);
        look(&mut h);
        assert!(clean(&h));
        // Ours in the specification, theirs in the body: no clash, the body
        // followed.
        let spec = h.state().tab().text.replace("function f return number;", "function f return number; -- ours");
        assert!(spec.contains("ours"));
        h.state_mut().tab_mut().text = spec.clone();
        std::thread::sleep(Duration::from_millis(1100));
        other(&sp, &pw, &[&body(2)]);
        look(&mut h);
        assert!(clean(&h));
        assert_eq!(h.state().tab().text, spec);
        assert!(h.state().tab().other.as_ref().unwrap().contains("return 2"));
        // Both in the body.
        h.state_mut().show_part(true);
        let mine = h.state().tab().text.replace("return 2", "return 20");
        h.state_mut().tab_mut().text = mine.clone();
        std::thread::sleep(Duration::from_millis(1100));
        other(&sp, &pw, &[&body(3)]);
        let id = h.state().tab().id.clone();
        h.state_mut().run(&ctx, true, false);
        until(&mut h, "the window", drift_open);
        assert_eq!(h.state().rt[&id].drift.theirs.as_ref().unwrap().parts, [false, true]);
        press(&mut h, "Записать моё поверх");
        until(&mut h, "the run", |a| a.rt[&id].last_run.is_some() && a.rt[&id].run.is_none());
        look(&mut h);
        assert!(clean(&h));
        assert_eq!(h.state().tab().text, mine);
        assert!(h.state().tab().origin.as_ref().unwrap().base[1].contains("return 20"));
        // Compiled with errors: stored all the same, ours.
        h.state_mut().tab_mut().text = mine.replace("return 20", "return nope");
        h.state_mut().rt.get_mut(&id).unwrap().last_run = None;
        h.state_mut().run(&ctx, true, false);
        until(&mut h, "the failed run", |a| a.rt[&id].last_run.is_some() && a.rt[&id].run.is_none());
        look(&mut h);
        assert!(clean(&h));
        assert!(h.state().tab().origin.as_ref().unwrap().base[1].contains("nope"));
        other(&sp, &pw, &["drop package zz_drift"]);
        h.state_mut().disconnect("ora");
    }
    if let Some((sp, pw)) = spec("my", Kind::MySql, "ZAPROS_TEST_MY") {
        other(&sp, &pw, &["drop table if exists zz_drift", "create table zz_drift (id int auto_increment primary key, a int)"]);
        crate::secrets::set("my", &pw).unwrap();
        h.state_mut().conns.list.push(sp.clone());
        open(&mut h, "my", &[&sp.database, "tables", "zz_drift"], ObjKind::Table);
        let mine = h.state().tab().text.replace("a int", "a bigint").replace("`a` int", "`a` bigint");
        assert!(mine.contains("bigint"), "{mine}");
        h.state_mut().tab_mut().text = mine;
        // Rows added: the counter's moved, the table's the same.
        other(&sp, &pw, &["insert into zz_drift (a) values (1), (2)", "analyze table zz_drift"]);
        look(&mut h);
        assert!(clean(&h));
        other(&sp, &pw, &["alter table zz_drift add b int"]);
        look(&mut h);
        assert!(drift_open(h.state()));
        other(&sp, &pw, &["drop table zz_drift"]);
        h.state_mut().disconnect("my");
    }
}

/// The encoding's command at hand at any width: a button where there's
/// room, in the "⋯" menu when narrow; none once there's nothing to fix.
#[test]
fn encoding_button_at_any_width() {
    let (mut h, _g) = harness("garble-bar", "select 'РџСЂРёРІРµС‚' as x;\n", false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    h.state_mut().tx("lite", crate::db::TxOp::Auto(false));
    settle(&mut h);
    let mut seen = 0;
    for w in (700u16..=1900).step_by(40) {
        h.set_size(egui::vec2(w as f32, 800.0));
        for _ in 0..4 {
            h.step();
        }
        if [860, 1100, 1500, 1900].contains(&w) {
            shot(&mut h, &format!("garble-bar-{w}"));
        }
        if h.query_by_label("⋯").is_some() {
            h.get_by_label("⋯").click();
            h.step();
            h.step();
            assert!(h.query_by_label_contains("Восстановить кодировку (1)").is_some(), "{w}: in the menu");
            key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
            h.step();
            continue;
        }
        let b = h.get_by_label("Восстановить кодировку (1)").rect();
        let back = h.query_by_label_contains("Откатить").map(|n| n.rect());
        let right = ["Структура", "Блокнот"].iter().flat_map(|l| h.query_all_by_label_contains(l).map(|n| n.rect()).collect::<Vec<_>>()).filter(|r| (r.center().y - b.center().y).abs() < 4.0).map(|r| r.min.x).fold(w as f32 - 76.0, f32::min);
        assert!(b.max.x < right && back.is_none_or(|k| b.max.x < k.min.x && k.max.x < right), "{w}: {b:?} {back:?} {right}");
        seen += 1;
    }
    assert!(seen > 10, "mostly a button: {seen}");
    h.get_by_label("Восстановить кодировку (1)").click();
    h.step();
    assert_eq!(h.state().tab().text, "select 'Привет' as x;\n");
    // (Counted anew once the text's been still.)
    for _ in 0..100 {
        h.step();
        if h.query_by_label("Восстановить кодировку (1)").is_none() {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(h.query_by_label("Восстановить кодировку (1)").is_none());
}

#[test]
fn toolbar_fits_its_width() {
    let (mut h, _g) = harness("toolbar-fit", "select 1;\n", false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    h.state_mut().tx("lite", crate::db::TxOp::Auto(false));
    settle(&mut h);
    for w in (700u16..=1900).step_by(40).chain((700u16..=1900).step_by(40).rev()) {
        h.set_size(egui::vec2(w as f32, 800.0));
        for _ in 0..4 {
            h.step();
        }
        if std::env::var_os("ZAPROS_SHOT_ALL").is_some() {
            shot(&mut h, &format!("toolbar-{w}"));
        }
        // The roll-back button (or the "⋯" menu holding it) ends before
        // the right group's first button.
        let back = h.query_by_label_contains("Откатить").map(|n| n.rect());
        if let Some(b) = back {
            let right = ["Структура", "Блокнот"].iter().flat_map(|l| h.query_all_by_label_contains(l).map(|n| n.rect()).collect::<Vec<_>>()).filter(|r| (r.center().y - b.center().y).abs() < 4.0).map(|r| r.min.x).fold(w as f32 - 76.0, f32::min);
            assert!(b.max.x < right, "width {w}: roll back ends at {} but the panel buttons start at {right}", b.max.x);
        }
    }
}

#[test]
fn picks_keep_stripes_and_totals_show_on_top() {
    let (mut h, _g) = harness("picks", "select id, total, note from orders order by id limit 12;\n", false);
    focus_editor(&mut h, 5);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    {
        let v = &mut h.state_mut().rt.get_mut(&id).unwrap().results[0];
        v.totals.insert(1, (crate::results::Agg::Sum, String::new()));
        v.totals_stale = true;
        crate::results::pick_cell(v, (2, 0), egui::Modifiers::NONE);
        crate::results::pick_cell(v, (3, 1), egui::Modifiers::COMMAND);
        crate::results::pick_cell(v, (5, 2), egui::Modifiers::COMMAND);
    }
    for _ in 0..4 {
        h.step();
    }
    shot(&mut h, "picks-stripes");
    let sum = h.state().rt[&id].results[0].totals[&1].1.clone();
    assert!(!sum.is_empty());
    // (The keys on the table: it mustn't take its first cell then.)
    h.state_mut().area = crate::nav::Area::Results;
    if let Some(f) = h.ctx.memory(|m| m.focused()) {
        h.ctx.memory_mut(|m| m.surrender_focus(f));
    }
    h.step();
    // (A mouse's click: one through accesskit would focus the total.)
    let p = h.get_by_label(&format!("Σ {sum}")).rect().center();
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().area, crate::nav::Area::Results);
    let v = &h.state().rt[&id].results[0];
    assert_eq!(v.total_sel, Some(1));
    assert!(v.sel.is_none() && v.cells.is_empty());
    assert!(h.query_by_label_contains("Σ Сумма · total:").is_some(), "the total over the table");
    shot(&mut h, "total-on-top");
    // A cell clicked: the cell's value there again.
    {
        let v = &mut h.state_mut().rt.get_mut(&id).unwrap().results[0];
        crate::results::pick_cell(v, (0, 2), egui::Modifiers::NONE);
    }
    h.step();
    h.step();
    assert!(h.query_by_label_contains("Σ Сумма · total:").is_none());
    assert_eq!(h.state().rt[&id].results[0].total_sel, None);
}

#[test]
fn find_opens_in_the_middle() {
    let (mut h, _g) = harness("find-mid", SCRIPT, false);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::F, egui::Modifiers::COMMAND);
    for _ in 0..4 {
        h.step();
    }
    assert!(h.state().find.open);
    let r = h.ctx.memory(|m| m.area_rect(egui::Id::new("find-window"))).expect("the window");
    let mid = h.ctx.content_rect().center();
    assert!((r.center() - mid).length() < 30.0, "{r:?} vs {mid:?}");
    shot(&mut h, "find-middle");
}

#[test]
fn variable_card_in_a_procedure() {
    let (mut h, _g) = harness("varcard", "", false);
    let ora = Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: "127.0.0.1".into(), port: 1, save_password: false, ..Default::default() };
    h.state_mut().conns.list.push(ora);
    let src = "create or replace procedure add_order(p_id in number, p_note varchar2 default 'web') is\n  v_total number(12,2) not null := 0; -- what the order costs\n  cursor c_lines is select id, total from orders where customer_id = p_id;\nbegin\n  for r in c_lines loop\n    v_total := v_total + r.total;\n  end loop;\nend;\n/\n";
    h.state_mut().new_tab(Some("ADD_ORDER".into()), src.to_string(), Some("ora".into()));
    h.state_mut().ask = None;
    settle(&mut h);
    h.state_mut().ask = None;
    let hover = |h: &mut Harness<'static, App>, piece: &str, name: &str| {
        let p = place_of(h, piece);
        h.input_mut().events.push(egui::Event::PointerMoved(p));
        for _ in 0..60 {
            h.step();
            std::thread::sleep(Duration::from_millis(15));
        }
        shot(h, name);
    };
    hover(&mut h, "v_total + r", "card-variable");
    h.get_by_label_contains("number(12,2)");
    h.get_by_label_contains("what the order costs");
    h.get_by_label_contains("объявлено в строке 2 · в add_order");
    hover(&mut h, "p_id;", "card-parameter");
    h.get_by_label_contains("параметр IN");
}

#[test]
fn blob_contents_window() {
    // A picture in a BLOB.
    let mut png = Vec::new();
    let img = image::RgbaImage::from_fn(40, 30, |x, y| image::Rgba([(x * 6) as u8, (y * 8) as u8, 160, 255]));
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let script = format!("create table pics (id integer primary key, img blob);\ninsert into pics (img) values (X'{}'), (X'00FF'), (X'{}');\nselect id, img from pics order by id;\n", crate::blob::hex(&png), crate::blob::hex("{\"a\": [1, 2]}".as_bytes()));
    let (mut h, _g) = harness("blobs", &script, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    h.state_mut().tx("lite", crate::db::TxOp::Auto(true));
    settle(&mut h);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let v = h.state().rt[&id].results.last().unwrap();
    let cell = v.table.rows[0][1].clone().unwrap();
    assert!(cell.starts_with("0x89504E47"), "{}", &cell[..20]);
    // The cell tells what it is; a short one stays hex.
    assert!(h.query_by_label_contains("PNG ·").is_some(), "the picture's label");
    assert!(h.query_by_label_contains("JSON ·").is_some());
    assert!(h.query_by_label("0x00FF").is_some(), "two bytes: as they are");
    shot(&mut h, "blob-cells");
    crate::blob::ask(&ctx, crate::blob::Want { title: "img_1".into(), val: Some(cell.clone()), ty: "BLOB".into(), ..Default::default() });
    for _ in 0..10 {
        h.step();
    }
    let b = h.state().blob.as_ref().expect("the window");
    assert_eq!((b.kind, b.dims, b.total), (crate::blob::Kind::Png, Some((40, 30)), png.len()));
    assert!(h.query_by_label_contains("40 × 30").is_some());
    shot(&mut h, "blob-picture");
    // Its scale: 1:1, bigger, fitted again.
    h.get_all_by_label("1:1").last().unwrap().click();
    h.step();
    h.get_by_label("+").click();
    h.step();
    assert_eq!(h.state().blob.as_ref().unwrap().zoom, Some(1.25));
    h.get_by_label("+").click();
    for _ in 0..3 {
        h.step();
    }
    assert!(h.query_by_label("150%").is_some());
    shot(&mut h, "blob-zoom");
    h.get_by_label("Вписать").click();
    h.step();
    assert_eq!(h.state().blob.as_ref().unwrap().zoom, None);
    // Saved where asked.
    let out = dir("blobs").join("out/pic.png");
    h.state_mut().blob.as_mut().unwrap().path = out.display().to_string();
    h.get_by_label("Сохранить").click();
    h.step();
    h.step();
    assert_eq!(std::fs::read(&out).unwrap(), png);
    // JSON: pretty.
    let json = h.state().rt[&id].results.last().unwrap().table.rows[2][1].clone().unwrap();
    crate::blob::ask(&ctx, crate::blob::Want { title: "img_3".into(), val: Some(json), ty: "BLOB".into(), ..Default::default() });
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().blob.as_ref().unwrap().kind, crate::blob::Kind::Json);
    shot(&mut h, "blob-json");
    // Outside: no window, the file in the temporary folder.
    h.state_mut().blob = None;
    h.state_mut().settings.blob_outside = true;
    crate::blob::ask(&ctx, crate::blob::Want { title: "img_1".into(), val: Some(cell), ty: "BLOB".into(), ..Default::default() });
    h.step();
    h.step();
    assert!(h.state().blob.is_none());
    let p = std::env::temp_dir().join("zapros-blobs/img_1.png");
    assert_eq!(std::fs::read(&p).unwrap(), png);
    let _ = std::fs::remove_file(p);
}

#[test]
fn contents_window_changes_cells() {
    let mut png = Vec::new();
    let img = image::RgbaImage::from_fn(20, 10, |x, _| image::Rgba([(x * 12) as u8, 90, 200, 255]));
    image::DynamicImage::ImageRgba8(img).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let script = "create table docs (id integer primary key, body text, pic blob);\ninsert into docs (body) values ('{\"a\": 1,\n \"b\": [true, null]}');\nselect id, body, pic from docs;\n";
    let (mut h, _g) = harness("contents-edit", script, false);
    let ctx = h.ctx.clone();
    h.state_mut().ensure_live(&ctx, "lite", None);
    settle(&mut h);
    h.state_mut().tx("lite", crate::db::TxOp::Auto(true));
    settle(&mut h);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND | egui::Modifiers::SHIFT);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let i = h.state().rt[&id].results.len() - 1;
    let cell = |c: usize| Some(crate::blob::Cell { key: id.clone(), i, r: 0, c });
    let body = h.state().rt[&id].results[i].table.rows[0][1].clone();
    // Locked: the text shown coloured, not to be typed into.
    crate::blob::ask(&ctx, crate::blob::Want { title: "body_1".into(), val: body.clone(), ty: "TEXT".into(), cell: cell(1), text: true });
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(h.state().blob.as_ref().unwrap().kind, crate::blob::Kind::Json);
    assert!(h.query_by_label("Записать в ячейку").is_none());
    shot(&mut h, "clob-view");
    h.state_mut().blob = None;
    h.state_mut().edit_act(&id, i, crate::edit_ui::Act::Lock);
    settle(&mut h);
    // Open: typed into, put in the cell.
    crate::blob::ask(&ctx, crate::blob::Want { title: "body_1".into(), val: body, ty: "TEXT".into(), cell: cell(1), text: true });
    for _ in 0..4 {
        h.step();
    }
    h.state_mut().blob.as_mut().unwrap().text = Some("{\"a\": 2}".into());
    h.step();
    shot(&mut h, "clob-edit");
    h.get_by_label("Записать в ячейку").click();
    h.step();
    h.step();
    let e = h.state().rt[&id].results[i].edit.as_ref().unwrap();
    assert_eq!(e.drafts.cells.get(&(0, 1)).cloned().flatten().as_deref(), Some("{\"a\": 2}"));
    // A picture loaded from a file into the NULL bytes.
    let base = std::env::temp_dir().join(format!("zapros-ui-{}-contents-edit", std::process::id()));
    let file = base.join("pic.png");
    std::fs::write(&file, &png).unwrap();
    h.state_mut().blob = None;
    crate::blob::ask(&ctx, crate::blob::Want { title: "pic_1".into(), val: None, ty: "BLOB".into(), cell: cell(2), text: false });
    for _ in 0..4 {
        h.step();
    }
    h.state_mut().blob.as_mut().unwrap().load = file.display().to_string();
    h.step();
    h.get_all_by_label("Загрузить").last().unwrap().click();
    for _ in 0..3 {
        h.step();
    }
    assert_eq!(h.state().blob.as_ref().unwrap().kind, crate::blob::Kind::Png);
    shot(&mut h, "blob-load");
    h.get_by_label("Записать в ячейку").click();
    h.step();
    h.step();
    h.state_mut().blob = None;
    h.state_mut().edit_act(&id, i, crate::edit_ui::Act::Commit);
    settle(&mut h);
    let v = &h.state().rt[&id].results[i];
    assert!(v.edit.as_ref().is_none_or(|e| e.error.is_none()), "{:?}", v.edit.as_ref().and_then(|e| e.error.clone()));
    // In the database.
    let conn = rusqlite::Connection::open(base.join("shop.db")).unwrap();
    let (b, p): (String, Vec<u8>) = conn.query_row("select body, pic from docs where id = 1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(b, "{\"a\": 2}");
    assert_eq!(p, png);
}

/// Many connections with many schemas: the filter's menu stays in the
/// window and scrolls.
#[test]
fn schema_filter_menu_scrolls() {
    let (mut h, _g) = harness("schemas-many", "select 1;\n", false);
    for k in 0..12 {
        let id = format!("db{k}");
        let spec = crate::db::Spec { id: id.clone(), name: format!("База {k}"), kind: crate::db::Kind::Postgres, ..Default::default() };
        h.state_mut().conns.list.push(spec);
        let items = (0..15).map(|n| crate::db::Obj { name: format!("user_{k}_{n}"), kind: crate::db::ObjKind::Schema, note: String::new(), leaf: false }).collect();
        h.state_mut().tree.insert((id, Vec::new()), crate::app::Node::Ready(items));
    }
    settle(&mut h);
    h.get_by_label("Какие схемы / базы показывать").click();
    settle(&mut h);
    let screen = h.ctx.content_rect();
    let first = h.get_by_label("user_0_0").rect();
    assert!(first.max.y as f32 <= screen.bottom());
    // As tall as the window lets it be; each connection's list too.
    let tall = h.get_all_by_label("user_0_6").count() + h.get_all_by_label("user_0_5").count();
    assert_eq!(tall, 2, "a connection's list shows several schemas");
    // The last one out of sight at first, reached by the wheel.
    let last = |h: &Harness<'static, App>| h.query_all_by_label("отметить все").map(|n| n.rect()).max_by(|a, b| a.min.y.total_cmp(&b.min.y)).filter(|_| h.query_by_label("user_11_0").is_some());
    assert!(last(&h).is_none_or(|r| r.min.y as f32 > screen.bottom() - 30.0), "{:?}", last(&h));
    let p = egui::pos2(first.min.x as f32 + 20.0, first.max.y as f32 + 10.0);
    h.input_mut().events.push(egui::Event::PointerMoved(p));
    h.step();
    for _ in 0..40 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -400.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    settle(&mut h);
    let r = last(&h).expect("the last connection reached");
    assert!((r.max.y as f32) < screen.bottom(), "{r:?}");
    assert!(h.query_all_by_label("снять все").count() > 0);
    shot(&mut h, "schema-filter-scroll");
}

/// A column's values filter: only those ticked, or all but those; the
/// header's funnel lit while it's on.
#[test]
fn column_values_filter() {
    let script = "select customer_id, note, total from orders where id <= 40 order by id;\n";
    let (mut h, _g) = harness("col-filter", script, false);
    focus_editor(&mut h, 0);
    key(&mut h, egui::Key::Enter, egui::Modifiers::COMMAND);
    settle(&mut h);
    let id = h.state().tab().id.clone();
    let n = |h: &Harness<'static, App>| h.state().rt[&id].results[0].order.len();
    assert_eq!(n(&h), 40);
    h.get_by_label("Фильтр по значениям колонки: note").click();
    settle(&mut h);
    assert!(h.query_by_label("только отмеченные").is_some(), "the popup");
    // NULL and "gift": 32 and 8.
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "gift").click();
    settle(&mut h);
    assert_eq!(n(&h), 8, "only gifts");
    assert!(h.state().rt[&id].results[0].order.iter().all(|&r| h.state().rt[&id].results[0].table.rows[r][1].as_deref() == Some("gift")));
    shot(&mut h, "col-filter-only");
    h.get_by_label("скрыть отмеченные").click();
    settle(&mut h);
    assert_eq!(n(&h), 32, "gifts hidden");
    // A second column: both apply.
    h.get_by_label("Фильтр по значениям колонки: customer_id").click();
    settle(&mut h);
    assert!(h.query_by_label("только отмеченные").is_some());
    h.get_by_role_and_label(egui::accesskit::Role::CheckBox, "2").click();
    settle(&mut h);
    assert_eq!(n(&h), 1, "only customer 2, its row without a gift");
    shot(&mut h, "col-filter-two");
    // Search narrows the list; clearing drops the filter.
    h.get_by_label("Сбросить фильтр").click();
    settle(&mut h);
    assert_eq!(n(&h), 32);
    assert_eq!(h.state().rt[&id].results[0].col_filter.len(), 1);
    h.get_by_label("1 ✕").click();
    settle(&mut h);
    assert_eq!(n(&h), 40);
    assert!(h.state().rt[&id].results[0].col_filter.is_empty());
}

/// Each language draws: its fonts hold every letter of its table, and a
/// shot of the window with settings open (ZAPROS_SHOT_DIR).
#[test]
fn other_languages_draw() {
    let (mut h, _g) = harness("langs", SCRIPT, false);
    for (code, own, _, table) in &crate::i18n::LANGUAGES[2..] {
        crate::i18n::set(Some(code));
        {
            let st = h.state_mut();
            st.settings.language = Some((*code).into());
            st.settings.russian = None;
            st.settings_open = true;
        }
        for _ in 0..4 {
            h.step();
        }
        let ctx = h.ctx.clone();
        let id = egui::FontId::proportional(14.0);
        let missing: std::collections::BTreeSet<char> = ctx.fonts_mut(|f| table.iter().flat_map(|(en, v)| v.chars().filter(move |c| !en.contains(*c))).chain(own.chars()).filter(|c| !c.is_whitespace() && !f.has_glyph(&id, *c)).collect());
        assert!(missing.is_empty(), "{code}: no glyphs for {missing:?}");
        shot(&mut h, &format!("lang_{code}"));
    }
    crate::i18n::set_ru(true);
}

/// Text in the wrong encoding: counted for the toolbar, read back in
/// both parts of a split package.
#[test]
fn encoding_read_back() {
    let (mut h, _g) = harness("garble", "select 'РџСЂРёРІРµС‚' as x from dual;\n-- РєРѕРјРјРµРЅС‚Р°СЂРёР№\n", false);
    settle(&mut h);
    {
        let st = h.state_mut();
        st.tab_mut().other = Some("-- Ïðèâåò, ìèð\n".into());
    }
    assert_eq!(h.state().garbled(), 3);
    // The quick actions at it (Ctrl+.): read back here, or all.
    focus_editor(&mut h, 10);
    key(&mut h, egui::Key::Period, egui::Modifiers::COMMAND);
    for _ in 0..3 {
        h.step();
    }
    let id = h.state().tab().id.clone();
    let offered: Vec<String> = h.state().rt[&id].ed.quick.as_ref().map(|m| m.fixes.iter().map(|f| f.title.clone()).collect()).unwrap_or_default();
    assert!(offered.len() >= 2 && offered[0].contains("Привет"), "{offered:?}");
    shot(&mut h, "garble_quick");
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    h.state_mut().fix_encoding();
    h.step();
    let tab = h.state().tab().clone();
    assert_eq!(tab.text, "select 'Привет' as x from dual;\n-- комментарий\n");
    assert_eq!(tab.other.as_deref(), Some("-- Привет, мир\n"));
    assert_eq!(h.state().garbled(), 0);
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    h.step();
    assert_eq!(h.state().garbled(), 2, "undone in one step: {}", h.state().tab().text);
}

/// A hint with a long name or detail is cut to the list's width (it
/// stretched the list across the screen), and the list keeps the row
/// picked in sight all the way down and back up.
#[test]
fn long_hints_keep_the_list_narrow() {
    let (mut h, _g) = harness("hints-wide", "select o.\n  from orders o", false);
    settle(&mut h);
    focus_editor(&mut h, 9);
    key(&mut h, egui::Key::Space, egui::Modifiers::COMMAND);
    for _ in 0..3 {
        h.step();
    }
    let id = h.state().tab().id.clone();
    {
        let pop = h.state_mut().rt.get_mut(&id).unwrap().ed.popup.as_mut().unwrap();
        pop.hints.items = (0..40)
            .map(|k| crate::sql::complete::Item {
                label: if k == 25 { format!("c{k:02}_{}", "very_long_value_".repeat(6)) } else { format!("c{k:02}_") },
                insert: format!("c{k:02}_"),
                kind: crate::sql::complete::Kind::Column,
                detail: if k == 20 { "a long detail ".repeat(30) } else { "number · orders".into() },
            })
            .collect();
        pop.sel = 0;
    }
    h.step();
    let mut frames = Vec::new();
    for down in [true; 39].into_iter().chain([false; 39]) {
        key(&mut h, if down { egui::Key::ArrowDown } else { egui::Key::ArrowUp }, egui::Modifiers::NONE);
        h.step();
        h.step();
        let st = &h.state().rt[&id].ed;
        let (sel, list) = (st.popup.as_ref().unwrap().sel, st.popup_rect_dbg().unwrap());
        assert!(list.width() < 560.0, "row {sel}: the list {list:?}");
        let row = h.get_by_label_contains(&format!("c{sel:02}_")).rect();
        assert!(list.contains_rect(row.shrink2(egui::vec2(0.0, 2.0))) || list.top() <= row.top() && row.bottom() <= list.bottom(), "row {sel} out of sight: {row:?} in {list:?}");
        frames.push(list.left());
        if sel == 25 {
            shot(&mut h, "hints-long");
        }
    }
    assert!(frames.windows(2).all(|w| w[0] == w[1]), "the list stays put: {frames:?}");
    // The wheel scrolls the list away from the row picked (it was pulled
    // back to it each frame).
    let list = h.state().rt[&id].ed.popup_rect_dbg().unwrap();
    h.input_mut().events.push(egui::Event::PointerMoved(list.center()));
    h.step();
    for _ in 0..12 {
        h.input_mut().events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -60.0), modifiers: egui::Modifiers::NONE, phase: egui::TouchPhase::Move });
        h.step();
    }
    for _ in 0..10 {
        h.step();
    }
    let first = h.get_by_label_contains("c00_").rect();
    assert!(first.bottom() < list.top() + 4.0, "scrolled down: the first row at {first:?}, the list {list:?}");
    assert_eq!(h.state().rt[&id].ed.popup.as_ref().unwrap().sel, 0);
    // A key brings the row picked back in sight.
    key(&mut h, egui::Key::ArrowDown, egui::Modifiers::NONE);
    for _ in 0..10 {
        h.step();
    }
    let row = h.get_by_label_contains("c01_").rect();
    assert!(list.top() <= row.top() && row.bottom() <= list.bottom(), "row 1 in sight: {row:?} in {list:?}");
}

/// "�" isn't written into a database unasked, however it's shown; a query
/// with it just runs.
#[test]
fn lost_letters_asked_before_a_run() {
    let (mut h, _g) = harness("lost-run", "create view zz_v as select 'пїЅпїЅпїЅ' as x;", false);
    settle(&mut h);
    let ctx = h.ctx.clone();
    let there = |h: &Harness<'static, App>| {
        let db = h.state().spec("lite").unwrap().database.clone();
        rusqlite::Connection::open(db).unwrap().query_row("select count(*) from sqlite_master where name = 'zz_v'", [], |r| r.get::<_, i64>(0)).unwrap()
    };
    h.state_mut().run(&ctx, true, false);
    h.step();
    h.step();
    assert_eq!(h.state().lost_ask.len(), 1);
    shot(&mut h, "lost-ask");
    assert!(h.query_by_label("Проверить байты в базе").is_none(), "not an Oracle object");
    h.get_by_label("Отмена").click();
    h.step();
    h.step();
    assert!(h.state().lost_ask.is_empty());
    assert_eq!(there(&h), 0, "cancelled");
    h.state_mut().run(&ctx, true, false);
    h.step();
    h.step();
    h.get_by_label("Всё равно выполнить").click();
    settle(&mut h);
    assert!(h.state().lost_ask.is_empty());
    h.state_mut().tab_mut().text = "select '\u{FFFD}' as x;".into();
    settle(&mut h);
    h.state_mut().run(&ctx, true, false);
    settle(&mut h);
    assert!(h.state().lost_ask.is_empty(), "a query: not asked");
    let id = h.state().tab().id.clone();
    assert_eq!(h.state().rt[&id].results.len(), 1);
}

/// A package opened from Oracle with "�" for letters its bytes have: asked
/// about before a run, the letters put back from there in both parts.
#[cfg(feature = "oracle")]
#[test]
fn lost_letters_back_from_the_database() {
    let Ok(v) = std::env::var("ZAPROS_TEST_ORA") else { return };
    let p: Vec<String> = v.split(':').map(String::from).collect();
    let hex = |s: &str| encoding_rs::WINDOWS_1251.encode(s).0.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let (mut h, _g) = harness("lost-ora", "", false);
    settle(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().conns.list.push(Spec { id: "ora".into(), name: "ora".into(), kind: Kind::Oracle, host: p[0].clone(), port: p[1].parse().unwrap(), database: p[2].clone(), user: p[3].clone(), save_password: true, ..Default::default() });
    crate::secrets::set("ora", &p[4]).unwrap();
    let user = p[3].to_uppercase();
    let make = format!(
        "begin execute immediate utl_raw.cast_to_varchar2(hextoraw('{}')); execute immediate utl_raw.cast_to_varchar2(hextoraw('{}')); end;",
        hex("create or replace package zz_lost_ui is\n  -- Заказы\n  procedure p;\nend;"),
        hex("create or replace package body zz_lost_ui is\n  procedure p is\n  begin\n    dbms_output.put_line('Привет, мир');\n  end;\nend;")
    );
    let wait = |h: &mut Harness<'static, App>, what: &str, f: &dyn Fn(&App) -> bool| {
        for _ in 0..2000 {
            std::thread::sleep(Duration::from_millis(5));
            h.step();
            if f(h.state()) {
                return;
            }
        }
        panic!("{what}: never");
    };
    let run = |h: &mut Harness<'static, App>, sql: &str| {
        h.state_mut().new_tab(Some("run".into()), sql.into(), Some("ora".into()));
        let id = h.state().tab().id.clone();
        h.state_mut().dispatch(&ctx, id.clone(), vec![crate::db::Stmt { sql: sql.into(), at: 0 }], "ora");
        wait(h, sql, &|a| a.rt.get(&id).is_some_and(|r| r.run.is_none() && !r.log.is_empty()));
    };
    run(&mut h, &make);
    let path = vec![user, "packages".to_string(), "ZZ_LOST_UI".to_string()];
    h.state_mut().open_source_next("ora", path, crate::db::ObjKind::Package, "zz_lost_ui".into());
    wait(&mut h, "the code", &|a| a.tab().origin.is_some());
    assert_eq!(h.state().lost_letters(), 2, "{:?}", h.state().tab());
    // At hand on the toolbar too.
    let was = h.ctx.content_rect().size();
    h.set_size(egui::vec2(1900.0, 900.0));
    // (Counted once the text's been still.)
    for _ in 0..200 {
        h.step();
        if h.query_by_label("Проверить байты в базе (2)").is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    shot(&mut h, "lost-bar");
    assert!(h.query_by_label("Проверить байты в базе (2)").is_some(), "the button");
    h.set_size(was);
    h.step();
    // Locked: not touched.
    h.state_mut().check_bytes();
    h.state_mut().tab_mut().lock = Some(false);
    // In the quick actions (Ctrl+.).
    let here = h.state().tab().text.find('�').or(h.state().tab().text.find("пїЅ")).unwrap_or(0);
    let here = h.state().tab().text[..here].chars().count();
    focus_editor(&mut h, here);
    key(&mut h, egui::Key::Period, egui::Modifiers::COMMAND);
    h.step();
    h.step();
    shot(&mut h, "lost-quick");
    let id = h.state().tab().id.clone();
    let offered: Vec<String> = h.state().rt[&id].ed.quick.as_ref().map(|m| m.fixes.iter().map(|f| f.title.clone()).collect()).unwrap_or_default();
    assert_eq!(offered, ["Проверить байты в базе (1)"]);
    key(&mut h, egui::Key::Escape, egui::Modifiers::NONE);
    h.step();
    let before = h.state().tab().text.clone();
    h.state_mut().run(&ctx, true, false);
    h.step();
    h.step();
    assert_eq!(h.state().lost_ask.len(), 1);
    shot(&mut h, "lost-ask-ora");
    h.get_by_label("Проверить байты в базе").click();
    wait(&mut h, "the letters", &|a| a.lost_letters() == 0);
    let tab = h.state().tab().clone();
    let all = tab.text.clone() + tab.other.as_deref().unwrap_or_default();
    shot(&mut h, "lost-back");
    // Undone as any edit.
    focus_editor(&mut h, 3);
    key(&mut h, egui::Key::Z, egui::Modifiers::COMMAND);
    h.step();
    let undone = h.state().tab().text.clone();
    // Lost again by that: the quick action brings them back as well (by
    // the key, then by a click).
    let mut back = Vec::new();
    for click in [false, true] {
        for _ in 0..40 {
            h.step();
            std::thread::sleep(Duration::from_millis(10));
        }
        focus_editor(&mut h, 3);
        key(&mut h, egui::Key::Period, egui::Modifiers::COMMAND);
        h.step();
        h.step();
        if click {
            // (The menu's, not the toolbar's above.)
            h.query_all_by_label("Проверить байты в базе (1)").max_by(|a, b| a.rect().top().total_cmp(&b.rect().top())).unwrap().click();
        } else {
            key(&mut h, egui::Key::Enter, egui::Modifiers::NONE);
        }
        for _ in 0..400 {
            h.step();
            if h.state().tab().text != before {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        back.push(h.state().tab().text.clone());
        h.state_mut().tab_mut().text = before.clone();
    }
    run(&mut h, "drop package zz_lost_ui");
    assert!(back.iter().all(|b| *b != before && !b.contains('�')), "{back:?}");
    assert!(all.contains("-- Заказы") && all.contains("'Привет, мир'"), "{all}");
    assert_eq!(undone, before, "Ctrl+Z");
}

/// The editor's text and its own caret (bytes: anchor, head).
fn text_and_pick(h: &Harness<'static, App>) -> (String, (usize, usize)) {
    let st = h.state();
    let id = crate::editor::tab_editor(&st.tab().id, st.tab().on_body);
    let text = st.tab().text.clone();
    let b = |ci: usize| text.char_indices().nth(ci).map_or(text.len(), |(b, _)| b);
    let r = egui::text_edit::TextEditState::load(&h.ctx, id).and_then(|s| s.cursor.char_range()).map_or((0, 0), |r| (b(r.secondary.index.0), b(r.primary.index.0)));
    (text, r)
}

fn picked(h: &Harness<'static, App>) -> String {
    let (t, (a, b)) = text_and_pick(h);
    t[a.min(b)..a.max(b)].to_string()
}

/// Snippets: picked from Ctrl+J's list, Tab through the fields (Shift+Tab
/// back), the same field typed in all its places, the pick wrapped; from the
/// hints as well, undone at once.
#[test]
fn snippets_fill_in_by_tab() {
    use egui::{Key, Modifiers as M};
    let (mut h, _g) = harness("snip", "", false);
    h.state_mut().settings.hints = false;
    focus_editor(&mut h, 0);
    key(&mut h, Key::J, M::COMMAND);
    type_text(&mut h, "selw");
    shot(&mut h, "snip-list");
    key(&mut h, Key::Enter, M::NONE);
    assert_eq!(text_and_pick(&h).0, "SELECT *\n  FROM t\n WHERE 1 = 1");
    assert_eq!(picked(&h), "t");
    type_text(&mut h, "orders");
    key(&mut h, Key::Tab, M::NONE);
    assert_eq!(picked(&h), "1 = 1");
    type_text(&mut h, "total > 10");
    shot(&mut h, "snip-fields");
    key(&mut h, Key::Tab, M::SHIFT);
    assert_eq!(picked(&h), "orders", "back");
    key(&mut h, Key::Tab, M::NONE);
    key(&mut h, Key::Tab, M::NONE);
    assert_eq!(picked(&h), "*");
    type_text(&mut h, "id");
    key(&mut h, Key::Tab, M::NONE);
    let id = h.state().tab().id.clone();
    assert!(h.state().rt[&id].ed.snip.is_none(), "done");
    let (text, (a, b)) = text_and_pick(&h);
    assert_eq!(text, "SELECT id\n  FROM orders\n WHERE total > 10");
    assert_eq!((a, b), (text.len(), text.len()));

    // The same field in two places: typed in both.
    h.state_mut().tab_mut().text = "select *\n  from customers c\n  ".into();
    focus_editor(&mut h, 30);
    key(&mut h, Key::J, M::COMMAND);
    type_text(&mut h, "lj");
    key(&mut h, Key::Enter, M::NONE);
    type_text(&mut h, "orders");
    key(&mut h, Key::Tab, M::NONE);
    type_text(&mut h, "o");
    shot(&mut h, "snip-mirror");
    key(&mut h, Key::Tab, M::NONE);
    type_text(&mut h, "customer_id");
    key(&mut h, Key::Tab, M::NONE);
    type_text(&mut h, "c.id");
    assert_eq!(text_and_pick(&h).0, "select *\n  from customers c\n  LEFT JOIN orders o\n    ON o.customer_id = c.id");

    // The pick wrapped (and kept as a new snippet from the list).
    h.state_mut().tab_mut().text = "select 1".into();
    h.state_mut().rt.get_mut(&id).unwrap().ed.select = Some((0, 8));
    h.step();
    h.step();
    key(&mut h, Key::J, M::COMMAND);
    type_text(&mut h, "cte");
    key(&mut h, Key::Enter, M::NONE);
    type_text(&mut h, "one");
    assert_eq!(text_and_pick(&h).0, "WITH one AS (\n  select 1\n)\nSELECT *\n  FROM one");
    h.state_mut().rt.get_mut(&id).unwrap().ed.select = Some((16, 24));
    h.step();
    h.step();
    key(&mut h, Key::J, M::COMMAND);
    h.get_by_label("Сохранить выделенное как сниппет…").click();
    settle(&mut h);
    assert_eq!(h.state().snip_edit.as_ref().map(|e| e.body.as_str()), Some("select 1"));
    h.state_mut().snip_edit = None;

    // From the hints; Ctrl+Z: as typed.
    h.state_mut().settings.hints = true;
    h.state_mut().tab_mut().text = String::new();
    focus_editor(&mut h, 0);
    type_text(&mut h, "sel");
    for _ in 0..30 {
        h.step();
        if h.state().rt[&id].ed.popup.is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    key(&mut h, Key::Enter, M::NONE);
    assert_eq!(text_and_pick(&h).0, "SELECT *\n  FROM t");
    assert_eq!(picked(&h), "t");
    key(&mut h, Key::Z, M::COMMAND);
    assert_eq!(text_and_pick(&h).0, "sel");
}

/// One's own snippet written in its window, offered in the hints; the
/// program's hidden; one's own given in a file and taken back.
#[test]
fn snippets_own_kept_and_offered() {
    let (mut h, _g) = harness("snip-own", "", false);
    h.state_mut().settings_open = true;
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("settings-page"), crate::dialogs::SNIPPETS_PAGE));
    h.run();
    shot(&mut h, "snip-settings");
    h.get_by_label_contains("Новый сниппет").click();
    h.run();
    {
        let e = h.state_mut().snip_edit.as_mut().expect("its window");
        e.key = "top".into();
        e.about = "первые строки".into();
        e.body = "SELECT ${2:*}\n  FROM ${1:t}\n LIMIT ${3:10}$0".into();
        e.dialects = vec![crate::sql::Dialect::Sqlite];
    }
    h.run();
    shot(&mut h, "snip-edit");
    h.get_by_label("Сохранить").click();
    h.run();
    assert!(h.state().snip_edit.is_none());
    let own = h.state().settings.snippets.own.clone();
    assert_eq!(own.len(), 1);
    let offered = crate::snippets::offered(&h.state().settings.snippets, crate::sql::Dialect::Sqlite);
    assert_eq!(offered[0].key, "top");
    assert!(!crate::snippets::offered(&h.state().settings.snippets, crate::sql::Dialect::Postgres).iter().any(|s| s.key == "top"));
    // The same word for the same database: not kept twice.
    h.get_by_label_contains("Новый сниппет").click();
    h.run();
    {
        let e = h.state_mut().snip_edit.as_mut().unwrap();
        e.key = "top".into();
        e.body = "x".into();
    }
    h.run();
    assert!(format!("{:?}", h.get_by_label("Сохранить")).contains("disabled: true"));
    h.state_mut().snip_edit = None;
    h.run();
    // The program's hidden.
    h.get_all_by_label("Скрыть").next().unwrap().click();
    h.run();
    assert_eq!(h.state().settings.snippets.hidden.len(), 1);
    // In a file and back.
    let file = std::env::temp_dir().join(format!("zapros-ui-{}-snip-own", std::process::id())).join("mine.json");
    h.ctx.data_mut(|d| d.insert_temp(egui::Id::new("snip-settings-path"), file.to_string_lossy().into_owned()));
    h.run();
    h.get_by_label("Выгрузить свои").click();
    h.run();
    let said: Option<Option<(bool, String)>> = h.ctx.data(|d| d.get_temp(egui::Id::new("snip-settings-said")));
    assert!(std::fs::read_to_string(&file).unwrap_or_default().contains("\"top\""), "{said:?} {file:?}");
    h.state_mut().settings.snippets.own.clear();
    h.run();
    h.get_by_label("Загрузить").click();
    h.run();
    assert_eq!(h.state().settings.snippets.own, own);
    // Kept in the settings' file.
    let saved: crate::config::Settings = crate::config::load(&std::path::PathBuf::from(std::env::var("ZAPROS_CONFIG").unwrap()).join("settings.json"));
    assert_eq!(saved.snippets.own, own);
}

/// Snippets in a notebook's cell: the list, the fields by Tab (it stays in
/// the cell), one from the hints; the other cell untouched.
#[test]
fn snippets_in_a_notebook_cell() {
    use egui::{Key, Modifiers as M};
    let (mut h, _g) = harness("snip-nb", "-- %%\nselect 1;\n-- %%\n\n", false);
    h.state_mut().toggle_notebook();
    for _ in 0..2 {
        h.step();
    }
    let tab = h.state().tab().id.clone();
    let cells: Vec<String> = h.state().tab().notebook.as_ref().unwrap().cells.iter().map(|c| c.id.clone()).collect();
    let text = |h: &Harness<'static, App>, k: usize| h.state().tab().notebook.as_ref().unwrap().cells[k].text.clone();
    let last = cells.len() - 1;
    assert!(last >= 1, "{cells:?}");
    focus_editor_key(&mut h, &App::cell_key(&tab, &cells[last]));
    key(&mut h, Key::J, M::COMMAND);
    type_text(&mut h, "selw");
    shot(&mut h, "snip-nb-list");
    key(&mut h, Key::Enter, M::NONE);
    type_text(&mut h, "orders");
    key(&mut h, Key::Tab, M::NONE);
    type_text(&mut h, "id = 5");
    key(&mut h, Key::Tab, M::SHIFT);
    type_text(&mut h, "items");
    shot(&mut h, "snip-nb-fields");
    key(&mut h, Key::Tab, M::NONE);
    key(&mut h, Key::Tab, M::NONE);
    type_text(&mut h, "id");
    key(&mut h, Key::Tab, M::NONE);
    type_text(&mut h, ";");
    assert_eq!(text(&h, last).trim_end(), "SELECT id\n  FROM items\n WHERE id = 5;");
    // A hint chosen by the arrows is what Tab takes, the field stays.
    let ck = App::cell_key(&tab, &cells[last]);
    key(&mut h, Key::A, M::COMMAND);
    key(&mut h, Key::Backspace, M::NONE);
    key(&mut h, Key::J, M::COMMAND);
    type_text(&mut h, "selw");
    key(&mut h, Key::Enter, M::NONE);
    key(&mut h, Key::Tab, M::NONE);
    type_text(&mut h, "co");
    assert!(h.state().rt[&ck].ed.popup.is_some(), "hints in a field");
    key(&mut h, Key::ArrowDown, M::NONE);
    let hint = {
        let p = h.state().rt[&ck].ed.popup.as_ref().unwrap();
        assert!(p.moved);
        p.hints.items[p.sel - p.typed_first as usize].insert.clone()
    };
    key(&mut h, Key::Tab, M::NONE);
    assert!(!text(&h, last).contains("WHERE co\n") && text(&h, last).to_lowercase().contains(&hint.to_lowercase()[..3]), "{hint}: {}", text(&h, last));
    assert!(h.state().rt[&ck].ed.snip.as_ref().is_some_and(|r| r.at == 1), "still in the field");
    assert_eq!(text(&h, 0).trim(), "select 1;");
}

/// The tree's search asks every connection in use, whatever it was up to
/// when the typing paused: connecting, or its link just lost.
#[test]
fn tree_search_waits_for_the_connection() {
    let (mut h, _g) = harness("treewait", "select 1;\n", false);
    let ctx = h.ctx.clone();
    let hits = |h: &mut Harness<'static, App>| -> Vec<String> {
        for _ in 0..60 {
            settle(h);
            if let Some(Some(r)) = h.state().tree_search.hits.get("lite") {
                return r.as_ref().unwrap().iter().map(|f| f.name.clone()).collect();
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Vec::new()
    };
    // Typed first, connected after.
    h.state_mut().live.remove("lite");
    h.state_mut().tree_filter = "order".into();
    settle(&mut h);
    std::thread::sleep(Duration::from_millis(400));
    settle(&mut h);
    assert!(h.state().tree_search.q == "order" && h.state().tree_search.hits.is_empty(), "nobody to ask yet");
    h.state_mut().ensure_live(&ctx, "lite", None);
    assert!(hits(&mut h).contains(&"orders".to_string()), "connected after the typing");
    // Its link lost, by the state shown: asked all the same.
    h.state_mut().live.get_mut("lite").unwrap().state = crate::app::ConnState::Failed("lost".into());
    h.state_mut().tree_filter = "big_".into();
    settle(&mut h);
    std::thread::sleep(Duration::from_millis(400));
    settle(&mut h);
    assert_eq!(hits(&mut h), ["big_orders"], "after a lost link");
    // An answer to a word typed over is not taken for the new one's.
    h.state_mut().tree_filter = "customers".into();
    settle(&mut h);
    std::thread::sleep(Duration::from_millis(400));
    settle(&mut h);
    h.state_mut().tree_search.answered("lite", "big_", Ok(Vec::new()));
    settle(&mut h);
    assert!(hits(&mut h).contains(&"customers".to_string()));
    // A failed one: asked again once connected.
    h.state_mut().tree_search.hits.insert("lite".into(), Some(Err("no link".into())));
    h.state_mut().tree_search.connected("lite");
    assert!(hits(&mut h).contains(&"customers".to_string()), "again after the failure");
}

/// A place a widget told of (see `spot::put_place`).
fn told(h: &Harness<'static, App>, id: egui::Id) -> egui::Rect {
    h.ctx.data(|d| d.get_temp::<(egui::Rect, u64)>(id)).expect("told its place").0
}

#[test]
fn kanban_of_the_tabs() {
    use crate::kanban::{Card, New};
    let (mut h, _g) = harness("kanban", SCRIPT, false);
    let ws = |h: &Harness<'static, App>, n: &str| h.state().session.workspaces.iter().find(|w| w.name == n).cloned().unwrap_or_else(|| panic!("no {n}"));
    let names = |h: &Harness<'static, App>| h.state().session.workspaces.iter().map(|w| w.name.clone()).collect::<Vec<_>>();
    let script = h.state().tab().id.clone();
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::K);
    settle(&mut h);
    assert!(h.state().tab().kanban);
    // No tab is a card by itself.
    assert!(h.state().cards().is_empty());
    shot(&mut h, "kanban-first");
    // A main card through its window: a workspace, its tab the first there.
    h.get_by_label("➕ Карточка").click();
    settle(&mut h);
    let title = egui::Id::new("kanban-title");
    assert!(h.ctx.memory(|m| m.has_focus(title)));
    h.input_mut().events.push(egui::Event::Text("Витрина продаж".into()));
    h.step();
    let red = [229, 57, 53];
    {
        let e = h.state_mut().kanban.edit.as_mut().unwrap();
        e.new.text = "```sql\nselect 1\n```".into();
        e.new.card.color = Some(red);
        e.new.card.urgency = "now".into();
        e.due = "31.02.2027".into();
    }
    settle(&mut h);
    h.get_by_label("Создать").click();
    settle(&mut h);
    assert!(h.state().kanban.edit.is_some(), "no such date: not made");
    h.state_mut().kanban.edit.as_mut().unwrap().due = "1.1.2026".into();
    settle(&mut h);
    h.get_by_label("Создать").click();
    settle(&mut h);
    assert!(h.state().kanban.edit.is_some(), "code before any words: not made");
    h.state_mut().kanban.edit.as_mut().unwrap().new.text = "Собрать **витрину** за месяц\n- [x] источники\n- [ ] сверка\n```sql\nselect c.name, sum(o.total)\n  from customers c\n  join orders o on o.customer_id = c.id\n group by c.name\n```\nПотом показать отделу.\n```sql\nselect 2\n```".into();
    settle(&mut h);
    shot(&mut h, "kanban-new");
    h.get_by_label("Создать").click();
    settle(&mut h);
    let main = ws(&h, "Витрина продаж");
    let id = main.tabs[0].id.clone();
    let c = &main.tabs[0].card;
    assert!(c.on && c.parent.is_empty() && main.color == red);
    assert_eq!((c.column.as_str(), c.due.as_str(), c.urgency.as_str(), main.conn.as_deref()), ("todo", "2026-01-01", "now", Some("lite")));
    assert!(main.tabs.len() == 1 && main.tabs[0].about && main.tabs[0].notebook.as_ref().unwrap().cells.len() == 4);
    // Children: cards as any, in the main one's workspace.
    let child = |title: &str, text: &str, column: &str, urgency: &str| New { title: title.into(), text: text.into(), card: Card { parent: id.clone(), column: column.into(), urgency: urgency.into(), color: Some(red), labels: vec![0, 3], ..Default::default() }, ..Default::default() };
    let a = h.state_mut().make_card(child("Источники", "что\nсделать", "done", "low")).unwrap();
    let b = h.state_mut().make_card(child("Сверка", "Сравнить суммы\n```sql\nselect sum(total) from orders\n```", "doing", "high")).unwrap();
    assert_eq!(ws(&h, "Витрина продаж").tabs[2].notebook.as_ref().unwrap().cells.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(), ["Сравнить суммы", "select sum(total) from orders"]);
    settle(&mut h);
    shot(&mut h, "kanban-cards");
    // Numbered: the main ones, and the children of each.
    let no = |h: &Harness<'static, App>, k: &str| h.state().card_no(h.state().card_of(k).unwrap());
    assert_eq!([&id, &a, &b].map(|k| no(&h, k)), ["1", "1 | 1", "1 | 2"]);
    let other = h.state_mut().make_card(New { title: "Другая".into(), text: "x".into(), ..Default::default() }).unwrap();
    assert_eq!(no(&h, &other), "2");
    // Another's child now: numbered there; a main one again: as the last.
    h.state_mut().card_mut(&b).unwrap().parent = other.clone();
    h.state_mut().number_cards();
    assert_eq!([&a, &b].map(|k| no(&h, k)), ["1 | 1", "2 | 1"]);
    h.state_mut().card_mut(&b).unwrap().parent = id.clone();
    h.state_mut().number_cards();
    assert_eq!([&a, &b].map(|k| no(&h, k)), ["1 | 1", "1 | 2"]);
    // Two the same (made in two windows): one of them gets the next.
    h.state_mut().card_mut(&other).unwrap().no = 1;
    h.state_mut().number_cards();
    let mut two = [no(&h, &id), no(&h, &other)];
    two.sort();
    assert_eq!(two, ["1", "2"]);
    h.state_mut().card_mut(&id).unwrap().no = 1;
    let (w, _) = h.state().tab_at(&other).unwrap();
    h.state_mut().session.workspaces.remove(w);
    settle(&mut h);
    assert_eq!(no(&h, &id), "1");
    let theme = std::mem::replace(&mut h.state_mut().settings.theme, crate::config::ThemePref::Light);
    settle(&mut h);
    shot(&mut h, "kanban-light");
    h.state_mut().settings.theme = theme;
    settle(&mut h);
    // Carried to "On review" by the mouse; taken back.
    let card = |h: &Harness<'static, App>, k: &str| told(h, egui::Id::new(("kanban-card", k)));
    let col = |h: &Harness<'static, App>, k: usize| told(h, egui::Id::new(("kanban-col", k)));
    let from = card(&h, &id).min + egui::vec2(80.0, 16.0);
    let to = egui::pos2(col(&h, 2).center().x, 600.0);
    drag_to(&mut h, from, to, 10);
    assert_eq!(h.state().card_of(&id).unwrap().column, "review");
    assert!(h.state().tab().kanban && h.state().kanban.edit.is_none(), "a carry isn't a click");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    settle(&mut h);
    assert_eq!(h.state().card_of(&id).unwrap().column, "todo");
    // One before another; the tabs stay where they were.
    h.state_mut().move_card(&a, "doing", None);
    settle(&mut h);
    let order = |h: &Harness<'static, App>| h.state().cards().into_iter().map(|(w, k)| h.state().session.workspaces[w].tabs[k].id.clone()).collect::<Vec<_>>();
    let place = |h: &Harness<'static, App>, x: &str| order(h).iter().position(|i| i == x).unwrap();
    assert!(place(&h, &b) < place(&h, &a));
    let (from, to) = (card(&h, &a).min + egui::vec2(80.0, 32.0), card(&h, &b).min + egui::vec2(80.0, 3.0));
    drag_to(&mut h, from, to, 8);
    assert!(place(&h, &a) < place(&h, &b));
    assert_eq!(ws(&h, "Витрина продаж").tabs.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Описание", "Источники", "Сверка"]);
    h.state_mut().move_card(&a, "done", None);
    // How urgent: by the number before the name; the grades set on the board.
    settle(&mut h);
    let dot = card(&h, &id).min + egui::vec2(16.0, 16.0);
    for pressed in [true, false] {
        h.input_mut().events.push(egui::Event::PointerMoved(dot));
        h.input_mut().events.push(egui::Event::PointerButton { pos: dot, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    settle(&mut h);
    shot(&mut h, "kanban-urgency");
    h.get_by_label("Средняя").click();
    settle(&mut h);
    assert_eq!(h.state().card_of(&id).unwrap().urgency, "mid");
    assert!(h.state().kanban.edit.is_none());
    h.get_by_label("Срочность…").click();
    settle(&mut h);
    h.get_by_label("➕ Степень").click();
    settle(&mut h);
    assert_eq!(h.state().session.urgency.len(), 5);
    shot(&mut h, "kanban-grades");
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(!h.state().kanban.setting);
    // Found by urgency only.
    h.state_mut().kanban.grades = vec!["high".into()];
    settle(&mut h);
    assert!(h.query_by_label("Сверка").is_some());
    assert!(h.query_by_label("Потом показать отделу.").is_none());
    h.state_mut().kanban.grades.clear();
    // Off the kanban: its tab stays.
    h.state_mut().drop_card(&a);
    settle(&mut h);
    assert!(h.state().find_tab(&a).is_some() && h.state().cards().len() == 2);
    // Archived: its tab gone from the row, the text kept; found by it.
    h.state_mut().session.workspaces.iter_mut().flat_map(|w| w.tabs.iter_mut()).find(|x| x.id == b).unwrap().notebook.as_mut().unwrap().cells[1].text += " -- сверено";
    h.state_mut().archive_card(&b);
    settle(&mut h);
    assert!(h.state().find_tab(&b).is_none());
    h.state_mut().archive_card(&id);
    settle(&mut h);
    assert_eq!(names(&h), ["Отчёты", "Миграции", "Прод"]);
    h.state_mut().open_kanban(true);
    settle(&mut h);
    assert_eq!(h.state().archive.list.iter().map(|i| (i.whole, i.title().to_string())).collect::<Vec<_>>(), [(true, "Витрина продаж".into()), (false, "Сверка".into())]);
    h.state_mut().kanban.archive_query = "СВЕРЕНО".into();
    settle(&mut h);
    assert_eq!(h.query_all_by_label("Вернуть").count(), 1);
    shot(&mut h, "kanban-archive");
    // The child back before its main card: in a workspace as it was; the
    // main card then joins it, its tab first, and it's its child again.
    h.get_by_label("Вернуть").click();
    settle(&mut h);
    assert_eq!(ws(&h, "Витрина продаж").tabs.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Сверка"]);
    assert!(h.state().parent_card(h.state().card_of(&b).unwrap()).is_none());
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::T);
    settle(&mut h);
    let back = ws(&h, "Витрина продаж");
    assert_eq!(back.tabs.iter().map(|x| x.title.as_str()).collect::<Vec<_>>(), ["Описание", "Сверка", "Источники"]);
    assert_eq!((back.id.as_str(), h.state().ws().id.as_str()), (main.id.as_str(), main.id.as_str()));
    assert!(h.state().parent_card(h.state().card_of(&b).unwrap()).is_some_and(|p| p.id == id));
    assert!(h.state().find_tab(&b).unwrap().full_text().trim_end().ends_with("-- сверено"));
    h.state_mut().archive.refresh();
    assert!(h.state().archive.list.is_empty());
    // An empty tab leaves nothing there; the kanban goes on when its own
    // workspace is archived.
    h.state_mut().new_tab(None, String::new(), None);
    let (w, empty) = (h.state().session.active, h.state().tab().id.clone());
    h.state_mut().ask_close_tabs(w, vec![empty]);
    h.state_mut().open_kanban(false);
    let home = h.state().ws().id.clone();
    assert!(h.state().ws().tabs.iter().any(|x| x.id == script));
    h.state_mut().ask_close_ws(&home);
    settle(&mut h);
    assert!(h.state().tab().kanban && h.state().ws().id != home);
    assert_eq!(h.state().archive.list.len(), 1);
    // A column deleted: its cards with no status.
    h.state_mut().move_card(&b, "done", None);
    h.state_mut().delete_column("done");
    assert_eq!(h.state().column_of(h.state().card_of(&b).unwrap()), None);
    settle(&mut h);
}

#[test]
fn cards_order_when_theres_no_room() {
    use crate::kanban::{Card, New};
    let (mut h, _g) = harness("card-order", SCRIPT, false);
    let ids: Vec<String> = ["а", "б", "в"].iter().map(|n| h.state_mut().make_card(New { title: n.to_string(), text: "x".into(), card: Card { column: "todo".into(), ..Default::default() }, ..Default::default() }).unwrap()).collect();
    let order = |h: &Harness<'static, App>| h.state().cards().into_iter().map(|(w, _)| h.state().session.workspaces[w].name.clone()).collect::<String>();
    // The halves between two run out after some fifty times.
    for k in 0..200 {
        let (a, z) = if k % 2 == 0 { (2, 1) } else { (1, 2) };
        h.state_mut().move_card(&ids[a], "todo", Some(&ids[z]));
        assert_eq!(order(&h), if k % 2 == 0 { "авб" } else { "абв" }, "{k}");
    }
    h.state_mut().undo_card();
    assert_eq!(order(&h), "авб");
}

#[test]
fn typed_in_a_card() {
    use crate::config::CellKind::{Markdown, Sql};
    use crate::kanban::{Card, New};
    let (mut h, _g) = harness("card-text", SCRIPT, false);
    let script = h.state().tab().id.clone();
    h.state_mut().open_kanban(false);
    let key = h.state_mut().make_card(New { title: "Витрина".into(), card: Card { column: "todo".into(), ..Default::default() }, ..Default::default() }).unwrap();
    settle(&mut h);
    let cells = |h: &Harness<'static, App>, k: &str| h.state().find_tab(k).unwrap().notebook.as_ref().unwrap().cells.clone();
    let kinds = |h: &Harness<'static, App>, k: &str| cells(h, k).into_iter().map(|c| (c.kind, c.text)).collect::<Vec<_>>();
    let place = |h: &Harness<'static, App>, k: &str| told(h, egui::Id::new(("kanban-card", k)));
    let click = |h: &mut Harness<'static, App>, p: egui::Pos2| {
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerMoved(p));
            h.input_mut().events.push(egui::Event::PointerButton { pos: p, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        settle(h);
    };
    let say = |h: &mut Harness<'static, App>, s: &str| {
        for (k, l) in s.split('\n').enumerate() {
            if k > 0 {
                h.key_press(egui::Key::Enter);
                h.step();
            }
            if !l.is_empty() {
                h.input_mut().events.push(egui::Event::Text(l.into()));
                h.step();
            }
        }
        settle(h);
    };
    // A click opens the card, not its tab; an empty one is typed in at once,
    // the tab following: words, then a block of code by "```" and Enter.
    let p = place(&h, &key).min + egui::vec2(60.0, 14.0);
    click(&mut h, p);
    assert!(h.state().tab().kanban && h.state().kanban.edit.as_ref().is_some_and(|e| e.write));
    let field = |h: &Harness<'static, App>| h.state().kanban.edit.as_ref().unwrap().field;
    assert!(h.ctx.memory(|m| m.has_focus(field(&h))));
    say(&mut h, "# План\n- [x] раз\n- [ ] два");
    assert_eq!(kinds(&h, &key), [(Markdown, "# План\n- [x] раз\n- [ ] два".into())]);
    let first = cells(&h, &key)[0].id.clone();
    say(&mut h, "\n```\nselect name\nfrom customers");
    assert_eq!(h.state().kanban.edit.as_ref().unwrap().new.text, "# План\n- [x] раз\n- [ ] два\n```sql\nselect name\nfrom customers\n```");
    assert_eq!(kinds(&h, &key), [(Markdown, "# План\n- [x] раз\n- [ ] два".into()), (Sql, "select name\nfrom customers".into())]);
    assert_eq!(cells(&h, &key)[0].id, first);
    shot(&mut h, "card-typed");
    // Nothing runs from here, by the keys neither.
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Enter);
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Enter);
    h.key_press(egui::Key::F5);
    settle(&mut h);
    assert!(h.state().rt.values().all(|r| r.run.is_none() && r.last_run.is_none()));
    assert_eq!(cells(&h, &key).len(), 2);
    // The tab changed: the card shows it. Esc: looked at; again: closed.
    let w = key.clone();
    let (a, b) = h.state().tab_at(&w).unwrap();
    h.state_mut().session.workspaces[a].tabs[b].notebook.as_mut().unwrap().cells[1].text = "select 7".into();
    settle(&mut h);
    assert!(h.state().kanban.edit.as_ref().unwrap().new.text.ends_with("```sql\nselect 7\n```"));
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(h.state().kanban.edit.as_ref().is_some_and(|e| !e.write));
    shot(&mut h, "card-looked-at");
    // The marks at once.
    h.get_by_label("Завтра").click();
    settle(&mut h);
    assert!(h.state().card_of(&key).unwrap().due().is_some());
    h.key_press(egui::Key::Escape);
    settle(&mut h);
    assert!(h.state().kanban.edit.is_none());
    // Folded on the board to its first words, and back; a block of code by
    // its own arrow.
    let tall = place(&h, &key).height();
    shot(&mut h, "card-on-board");
    let r = place(&h, &key);
    let p = egui::pos2(r.right() - 15.0, r.top() + 17.0);
    click(&mut h, p);
    assert!(h.state().card_of(&key).unwrap().folded && h.state().kanban.edit.is_none());
    settle(&mut h);
    let low = place(&h, &key).height();
    assert!(low < tall - 30.0 && low > 70.0, "{low} of {tall}: the words stay");
    shot(&mut h, "card-folded");
    click(&mut h, p);
    settle(&mut h);
    assert_eq!(place(&h, &key).height(), tall);
    let r = place(&h, &key);
    let row = h.get_by_label("SQL").rect().center().y;
    click(&mut h, egui::pos2(r.left() + 22.0, row));
    settle(&mut h);
    assert_eq!(h.state().card_of(&key).unwrap().shut, [cells(&h, &key)[1].id.clone()]);
    assert!(h.state().kanban.edit.is_none() && place(&h, &key).height() < tall);
    shot(&mut h, "card-code-folded");
    // A card of a tab there is, a script: it needs words above its code, and
    // becomes a notebook with them; a child of the other.
    crate::kanban_ui::card_of_tab(h.state_mut(), &script);
    settle(&mut h);
    assert!(h.state().kanban.edit.as_ref().is_some_and(|e| e.write && e.new.text.starts_with("```sql\n")));
    let was = h.state().find_tab(&script).unwrap().text.clone();
    h.state_mut().kanban.edit.as_mut().unwrap().new.card.parent = key.clone();
    settle(&mut h);
    shot(&mut h, "card-of-script");
    h.ctx.memory_mut(|m| m.request_focus(h.state().kanban.edit.as_ref().unwrap().field));
    settle(&mut h);
    // (Ctrl+Z here takes back nothing of the other card.)
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    settle(&mut h);
    assert_eq!(h.state().find_tab(&script).unwrap().text, was);
    crate::notebook_ui::pick_in(&h.ctx, field(&h), "", 0, 0);
    settle(&mut h);
    say(&mut h, "Зачем\n");
    shot(&mut h, "card-script-typed");
    // (Not till it's made.)
    assert_eq!(h.state().find_tab(&script).unwrap().text, was);
    h.get_by_label("Создать").click();
    settle(&mut h);
    assert_eq!(kinds(&h, &script), [(Markdown, "Зачем".into()), (Sql, was)]);
    assert!(h.state().parent_card(h.state().card_of(&script).unwrap()).is_some_and(|p| p.id == key));
    shot(&mut h, "card-children");
    crate::kanban_ui::open(h.state_mut(), key.clone());
    settle(&mut h);
    let high = |h: &Harness<'static, App>| h.ctx.memory(|m| m.area_rect(egui::Id::new("kanban-card-window"))).unwrap().height();
    let was_high = high(&h);
    for _ in 0..10 {
        h.step();
    }
    assert!(high(&h) == was_high && was_high < 640.0, "the window stays as it is: {was_high}");
    shot(&mut h, "card-main-open");
    crate::kanban_ui::open(h.state_mut(), script.clone());
    settle(&mut h);
    h.get_by_label("Перейти к вкладке").click();
    settle(&mut h);
    assert!(h.state().tab().id == script && h.state().kanban.edit.is_none());
    shot(&mut h, "card-its-tab");
    // An object's code: the card's own words, the code as it was.
    h.state_mut().new_tab(Some("v_orders".into()), "create view v_orders as select 1".into(), None);
    h.state_mut().tab_mut().lock = Some(true);
    let locked = h.state().tab().id.clone();
    let made = h.state_mut().make_card(New { tab: Some(locked.clone()), title: "v_orders".into(), text: "Переписать".into(), card: Card::default(), ..Default::default() });
    assert_eq!(made.as_ref(), Some(&locked));
    let x = h.state().find_tab(&locked).unwrap();
    assert_eq!((x.card.note.as_str(), x.text.as_str(), x.is_notebook()), ("Переписать", "create view v_orders as select 1", false));
    h.state_mut().open_kanban(false);
    settle(&mut h);
    shot(&mut h, "card-locked");
}

#[test]
fn archive_keeps_what_it_cannot_write() {
    let (mut h, _g) = harness("archive-ro", SCRIPT, false);
    // Its folder's place taken by a file: nothing can be written there.
    std::fs::write(config::data_dir().join("archive"), "").unwrap();
    let id = h.state().tab().id.clone();
    h.state_mut().ask_close_tabs(0, vec![id.clone()]);
    settle(&mut h);
    assert!(h.state().find_tab(&id).is_some(), "not written: the tab stays");
    let ws = h.state().ws().id.clone();
    h.state_mut().ask_close_ws(&ws);
    assert!(h.state().ws_at(&ws).is_some());
}
