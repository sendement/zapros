//! Against real servers, when told where they are:
//! ZAPROS_TEST_PG=host:port:db:user:password, ZAPROS_TEST_CH=…, ZAPROS_TEST_ORA=host:port:service:user:password,
//! ZAPROS_TEST_MY=… (MySQL).

use std::time::{Duration, Instant};

use super::*;

fn spec(var: &str, kind: Kind) -> Option<(Spec, String)> {
    let v = std::env::var(var).ok()?;
    let p: Vec<&str> = v.split(':').collect();
    let s = Spec { kind, host: p[0].into(), port: p[1].parse().unwrap(), database: p[2].into(), user: p[3].into(), save_password: false, tls: Tls::Disable, ..Default::default() };
    Some((s, p[4].into()))
}

fn rows(o: Outcome) -> Table {
    match o {
        Outcome::Rows(t) => t,
        other => panic!("{other:?}"),
    }
}

fn common(s: &mut dyn Session, big: &str, slow: &str, bad: &str) {
    let mut notes = Vec::new();
    let t = rows(s.run_limit(big, 100, &mut |n| notes.push(n)).unwrap());
    assert_eq!(t.rows.len(), 100);
    assert!(t.more);
    // The session is fine after a cut-short query.
    let t = rows(s.run_limit("select 1 as x", 10, &mut |_| {}).unwrap());
    assert_eq!(t.rows[0][0].as_deref(), Some("1"));
    assert!(t.cols[0].numeric);
    let e = s.run_limit(bad, 10, &mut |_| {}).unwrap_err();
    assert!(e.at.is_some(), "{e:?}");
    assert!(!e.lost);
    // Cancel from another thread.
    let c = s.canceller();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(700));
        c();
    });
    let t0 = Instant::now();
    let r = s.run_limit(slow, 10, &mut |_| {});
    assert!(t0.elapsed() < Duration::from_secs(8), "{:?}", t0.elapsed());
    assert!(r.is_err(), "{r:?}");
    assert!(s.alive());
    assert!(s.run_limit("select 2", 10, &mut |_| {}).is_ok());
    let root = s.children(&[]).unwrap();
    assert!(!root.is_empty());
}

#[test]
fn postgres() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) else { return };
    let mut s = open(&sp, &pw).unwrap();
    assert!(s.version().starts_with("PostgreSQL"));
    common(&mut *s, "select g from generate_series(1, 100000) g", "select pg_sleep(30)", "select * from customers where idd = 1");
    let mut notes = Vec::new();
    rows(s.run_limit("select vip(1)", 10, &mut |n| notes.push(n)).unwrap());
    let r = s.run_limit("do $$ begin raise notice 'hello %', 42; end $$", 10, &mut |n| notes.push(n)).unwrap();
    assert!(matches!(r, Outcome::Done(_)));
    assert!(notes.iter().any(|n| n.contains("hello 42")), "{notes:?}");
    let t = rows(s.run_limit("select id, name, total from big_orders limit 3", 10, &mut |_| {}).unwrap());
    assert_eq!(t.cols[2].ty, "numeric");
    assert!(matches!(s.run_limit("update customers set active = true where id = 1", 10, &mut |_| {}).unwrap(), Outcome::Done(Some(1))));
    let schemas = s.children(&[]).unwrap();
    assert_eq!(schemas[0].name, "public");
    let p = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let tables = s.children(&p(&["public", "tables"])).unwrap();
    assert!(tables.iter().any(|t| t.name == "orders"));
    let fns = s.children(&p(&["public", "functions"])).unwrap();
    assert!(fns.iter().any(|f| f.name == "vip(p_id integer)"), "{fns:?}");
    assert!(s.children(&p(&["public", "procedures"])).unwrap().iter().any(|f| f.name.starts_with("touch_customer")));
    assert!(s.children(&p(&["public", "tables", "orders", "indexes"])).unwrap().iter().any(|i| i.name == "orders_customer"));
    assert_eq!(s.children(&p(&["public", "views", "big_orders"])).unwrap().len(), 6);
    let ddl = s.source(&p(&["public", "tables", "orders"]), ObjKind::Table).unwrap();
    assert!(ddl.contains("CREATE TABLE public.orders") && ddl.contains("FOREIGN KEY") && ddl.contains("CREATE INDEX orders_customer"), "{ddl}");
    assert!(s.source(&p(&["public", "functions", "vip(p_id integer)"]), ObjKind::Function).unwrap().contains("raise notice"));
    assert!(s.source(&p(&["public", "views", "big_orders"]), ObjKind::View).unwrap().contains("CREATE OR REPLACE VIEW"));
    assert!(s.source(&p(&["public", "types", "order_state"]), ObjKind::Type).unwrap().contains("ENUM ('new'"));
    assert!(s.source(&p(&["public", "sequences", "invoice_no"]), ObjKind::Sequence).unwrap().contains("START WITH 1000"));
    let rels = s.relations(&[]).unwrap();
    assert!(rels.iter().any(|r| r.name == "customers" && r.cols.iter().any(|c| c.0 == "email")));
    // Wrong password: an error, quickly, not a hang.
    let e = open(&sp, "nope").err().unwrap();
    assert!(e.message.contains("28P01") || e.message.to_lowercase().contains("password"), "{}", e.message);
}

#[test]
fn clickhouse() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) else { return };
    let mut s = open(&sp, &pw).unwrap();
    assert!(s.version().starts_with("ClickHouse"));
    common(&mut *s, "select number from numbers(100000000)", "select sleepEachRow(1) from numbers(30) settings max_block_size = 1", "select * from events where kindd = 1");
    let t = rows(s.run_limit("select kind, count() c from events group by kind order by kind", 10, &mut |_| {}).unwrap());
    assert_eq!(t.rows.len(), 3);
    assert_eq!(t.cols[1].ty, "UInt64");
    // A session: SET and temporary tables live on.
    s.run_limit("create temporary table tmp (x UInt8)", 10, &mut |_| {}).unwrap();
    s.run_limit("insert into tmp values (1), (2)", 10, &mut |_| {}).unwrap();
    assert_eq!(rows(s.run_limit("select sum(x) from tmp", 10, &mut |_| {}).unwrap()).rows[0][0].as_deref(), Some("3"));
    let p = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(s.children(&p(&["default", "tables"])).unwrap().iter().any(|t| t.name == "events"));
    assert!(s.children(&p(&["default", "views"])).unwrap().iter().any(|t| t.name == "buys"));
    assert!(s.source(&p(&["default", "tables", "events"]), ObjKind::Table).unwrap().contains("MergeTree"));
    assert!(s.relations(&[]).unwrap().iter().any(|r| r.name == "events"));
    // Own FORMAT: text as it came.
    let t = rows(s.run_limit("select 1 format TSV", 10, &mut |_| {}).unwrap());
    assert_eq!(t.rows[0][0].as_deref(), Some("1"));
    let e = open(&sp, "nope").err().unwrap();
    assert!(e.message.contains("516") || e.message.contains("Authentication"), "{}", e.message);
}

#[test]
fn mysql() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_MY", Kind::MySql) else { return };
    let mut s = open(&sp, &pw).unwrap();
    assert!(s.version().starts_with("MySQL") || s.version().starts_with("MariaDB"), "{}", s.version());
    common(&mut *s, "select a.n * 1000 + b.n from nums a, nums b", "select sleep(30)", "select * from customers where idd = 1");
    let t = rows(s.run_limit("select o.id, c.name, o.total, o.state, o.uid, o.note, c.active from orders o join customers c on c.id = o.customer_id order by o.id", 10, &mut |_| {}).unwrap());
    assert_eq!(t.cols[2].ty, "decimal");
    assert!(t.cols[2].numeric && t.cols[0].numeric && !t.cols[1].numeric);
    assert_eq!(t.cols[3].ty, "enum");
    assert_eq!(t.rows[0][1].as_deref(), Some("Анна"));
    assert_eq!(t.rows[0][4].as_deref(), Some("0x00112233445566778899AABBCCDDEEFF"));
    assert_eq!(t.rows[1][4], None);
    assert_eq!(t.rows[2][5].as_deref(), Some("it's"));
    // Warnings come as notes.
    let mut notes = Vec::new();
    rows(s.run_limit("select cast('12abc' as unsigned) x", 10, &mut |n| notes.push(n)).unwrap());
    assert!(notes.iter().any(|n| n.contains("1292")), "{notes:?}");
    // A function, a procedure with OUT through a user variable.
    let t = rows(s.run_limit("select vip(1), vip(3)", 10, &mut |_| {}).unwrap());
    assert_eq!((t.rows[0][0].as_deref(), t.rows[0][1].as_deref()), (Some("1"), Some("0")));
    s.run_limit("update customers set active = 0 where id = 1", 10, &mut |_| {}).unwrap();
    s.run_limit("call touch_customer(1, @n)", 10, &mut |_| {}).unwrap();
    assert_eq!(rows(s.run_limit("select @n", 10, &mut |_| {}).unwrap()).rows[0][0].as_deref(), Some("1"));
    // A routine's body with its ";"s goes as one statement.
    let src = "drop procedure if exists zz_p;\ncreate procedure zz_p() begin declare i int default 2; while i > 0 do set i = i - 1; end while; select i; end;\ncall zz_p();";
    for r in crate::sql::split(src, crate::sql::Dialect::MySql, true) {
        s.run_limit(&crate::sql::runnable(&src[r], crate::sql::Dialect::MySql), 10, &mut |_| {}).unwrap();
    }
    s.run_limit("drop procedure zz_p", 10, &mut |_| {}).unwrap();
    // Changes: counted; by hand, kept till commit.
    assert!(matches!(s.run_limit("update customers set active = 1 - active where id in (1, 2)", 10, &mut |_| {}).unwrap(), Outcome::Done(Some(2))));
    s.set_auto(false);
    s.run_limit("update customers set name = 'Zed' where id = 3", 10, &mut |_| {}).unwrap();
    s.tx_after("update customers set name = 'Zed' where id = 3", true);
    assert!(s.pending());
    s.finish(false).unwrap();
    assert!(!s.pending());
    assert_eq!(rows(s.run_limit("select name from customers where id = 3", 10, &mut |_| {}).unwrap()).rows[0][0].as_deref(), Some("Карл"));
    s.set_auto(true);
    let p = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let dbs = s.children(&[]).unwrap();
    assert_eq!(dbs[0].name, "shop", "{dbs:?}");
    assert!(dbs.iter().any(|d| d.name == "other"));
    let tables = s.children(&p(&["shop", "tables"])).unwrap();
    assert!(tables.iter().any(|t| t.name == "customers" && t.note == "Покупатели"), "{tables:?}");
    assert!(s.children(&p(&["shop", "views"])).unwrap().iter().any(|t| t.name == "big_orders"));
    assert!(s.children(&p(&["shop", "functions"])).unwrap().iter().any(|t| t.name == "vip"));
    assert!(s.children(&p(&["shop", "procedures"])).unwrap().iter().any(|t| t.name == "touch_customer"));
    assert!(s.children(&p(&["shop", "triggers"])).unwrap().iter().any(|t| t.name == "orders_note"));
    assert!(s.children(&p(&["shop", "events"])).unwrap().iter().any(|t| t.name == "nightly"));
    assert!(s.children(&p(&["shop", "tables", "orders", "indexes"])).unwrap().iter().any(|i| i.name == "orders_customer"));
    assert!(s.children(&p(&["shop", "tables", "orders", "keys"])).unwrap().iter().any(|k| k.note.contains("FOREIGN KEY")));
    assert_eq!(s.children(&p(&["shop", "views", "big_orders"])).unwrap().len(), 3);
    let ddl = s.source(&p(&["shop", "tables", "orders"]), ObjKind::Table).unwrap();
    assert!(ddl.contains("CREATE TABLE `orders`") && ddl.contains("FOREIGN KEY"), "{ddl}");
    assert!(s.source(&p(&["shop", "functions", "vip"]), ObjKind::Function).unwrap().contains("RETURN IF"));
    assert!(s.source(&p(&["shop", "procedures", "touch_customer"]), ObjKind::Procedure).unwrap().contains("ROW_COUNT"));
    assert!(s.source(&p(&["shop", "views", "big_orders"]), ObjKind::View).unwrap().contains("VIEW `big_orders`"));
    assert!(s.source(&p(&["shop", "triggers", "orders_note"]), ObjKind::Trigger).unwrap().contains("BEFORE INSERT"));
    assert!(s.source(&p(&["shop", "events", "nightly"]), ObjKind::Job).unwrap().contains("EVERY 1 DAY"));
    assert!(s.source(&p(&["shop", "tables", "orders", "indexes", "orders_customer"]), ObjKind::Index).unwrap().starts_with("CREATE INDEX `orders_customer`"));
    let rels = s.relations(&[]).unwrap();
    assert!(rels.iter().any(|r| r.name == "customers" && !r.qualify && r.cols.iter().any(|c| c.0 == "email")));
    let r = s.routines().unwrap();
    let t = r.iter().find(|r| r.name == "touch_customer").unwrap();
    assert_eq!(t.args.iter().map(|a| (a.name.as_str(), a.mode.as_str())).collect::<Vec<_>>(), [("p_id", "IN"), ("p_n", "OUT")]);
    assert_eq!(s.locate(None, "big_orders", false).unwrap().unwrap().1, ObjKind::View);
    assert_eq!(s.locate(None, "vip", true).unwrap().unwrap().0, p(&["shop", "functions", "vip"]));
    assert!(s.find_objects("cust", &Default::default()).unwrap().iter().any(|f| f.name == "customers"));
    assert!(s.search_code("row_count").unwrap().iter().any(|f| f.name == "touch_customer" && !f.lines.is_empty()));
    // The errors: in plain words, at their place.
    let sql = "select o.totl from orders o";
    let e = s.run_limit(sql, 10, &mut |_| {}).unwrap_err();
    assert_eq!(e.at, Some(9), "{e:?}");
    let sql = "select id\nfrom orders\nwhere id = 1 an total > 2";
    let e = s.run_limit(sql, 10, &mut |_| {}).unwrap_err();
    assert!(e.message.starts_with("ERROR 1064"), "{}", e.message);
    assert_eq!(e.at, sql.find(" an ").map(|i| i + 1), "{e:?}");
    let e = s.run_limit("select * from ordrs", 10, &mut |_| {}).unwrap_err();
    let (pl, r) = crate::db::errors::understand(&e.message, e.at, "select * from ordrs", &rels, &[], crate::sql::Dialect::MySql);
    assert!(pl.text.contains("ordrs") && pl.meant.contains(&"orders".to_string()), "{pl:?}");
    assert_eq!(r, Some(14..19));
    let e = s.run_limit("insert into customers (id, name) values (1, 'x')", 10, &mut |_| {}).unwrap_err();
    assert!(crate::db::errors::explain(&e.message, crate::sql::Dialect::MySql).code.as_deref() == Some("ERROR 1062"), "{}", e.message);
    // Cancel then a hung session ended from another one.
    let id = s.server_id().unwrap();
    let mut other = open(&sp, &pw).unwrap();
    other.kill(&id).unwrap();
    let e = s.run_limit("select 1", 10, &mut |_| {}).unwrap_err();
    assert!(e.lost, "{e:?}");
    let e = open(&sp, "nope").err().unwrap();
    assert!(e.message.contains("1045"), "{}", e.message);
}

#[cfg(feature = "oracle")]
#[test]
fn oracle() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) else { return };
    let mut s = open(&sp, &pw).unwrap();
    common(&mut *s, "select level from dual connect by level <= 100000", "select count(*) from all_objects a, all_objects b, all_objects c", "select dummyy from dual");
    s.run_limit("begin execute immediate 'drop table people'; exception when others then null; end;", 10, &mut |_| {}).unwrap();
    s.run_limit("create table people (id number primary key, name varchar2(100))", 10, &mut |_| {}).unwrap();
    assert!(matches!(s.run_limit("insert into people select level, 'p' || level from dual connect by level <= 5", 10, &mut |_| {}).unwrap(), Outcome::Done(Some(5))));
    let mut notes = Vec::new();
    s.run_limit("begin dbms_output.put_line('hi from plsql'); end;", 10, &mut |n| notes.push(n)).unwrap();
    assert_eq!(notes, vec!["hi from plsql"]);
    let e = s.run_limit("create or replace procedure broken is begin nul; end;", 10, &mut |_| {}).unwrap_err();
    assert!(e.message.contains("PLS-") || e.message.contains("errors"), "{}", e.message);
    s.run_limit("create or replace procedure fine(p number) is begin null; end;", 10, &mut |_| {}).unwrap();
    let user = sp.user.to_uppercase();
    let p = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert!(s.children(&p(&[&user, "tables"])).unwrap().iter().any(|t| t.name == "PEOPLE"));
    assert!(s.children(&p(&[&user, "procedures"])).unwrap().iter().any(|t| t.name == "FINE"));
    assert!(s.source(&p(&[&user, "tables", "PEOPLE"]), ObjKind::Table).unwrap().contains("CREATE TABLE"));
    assert!(s.source(&p(&[&user, "procedures", "FINE"]), ObjKind::Procedure).unwrap().contains("PROCEDURE"));
    assert!(s.relations(&[]).unwrap().iter().any(|r| r.name == "PEOPLE"));
}

#[test]
fn sqlite() {
    let dir = std::env::temp_dir().join(format!("zapros-test-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sp = Spec { kind: Kind::Sqlite, database: dir.join("t.db").to_string_lossy().into_owned(), ..Default::default() };
    let mut s = open(&sp, "").unwrap();
    s.run_limit("create table t (id integer primary key, name text, v real)", 10, &mut |_| {}).unwrap();
    s.run_limit("create view tv as select * from t", 10, &mut |_| {}).unwrap();
    assert!(matches!(s.run_limit("insert into t (name, v) values ('a', 1.5), ('b', null)", 10, &mut |_| {}).unwrap(), Outcome::Done(Some(2))));
    let t = rows(s.run_limit("select * from t", 1, &mut |_| {}).unwrap());
    assert!(t.more && t.rows.len() == 1 && t.cols[2].numeric);
    let big = "with recursive c(x) as (select 1 union all select x + 1 from c) select x from c";
    common(&mut *s, big, "with recursive c(x) as (select 1 union all select x + 1 from c) select count(*) from c", "select idd from t");
    assert_eq!(s.children(&["tables".into(), "t".into()]).unwrap().len(), 3);
    let src = s.source(&["views".into(), "tv".into()], ObjKind::View).unwrap();
    assert!(src.to_lowercase().contains("create view tv"), "{src:?}");
    std::fs::remove_dir_all(dir).ok();
}

/// One statement as the worker runs it by hand (before / run / after).
fn step(s: &mut dyn Session, sql: &str) -> Res<Outcome> {
    let r = s.tx_before(sql).and_then(|_| s.run_limit(sql, 100, &mut |_| {}));
    s.tx_after(sql, r.is_ok());
    r
}

fn count(s: &mut dyn Session, sql: &str) -> String {
    rows(s.run_limit(sql, 10, &mut |_| {}).unwrap()).rows[0][0].clone().unwrap_or_default()
}

/// Manual mode: changes wait for commit, roll back on request, a failed
/// statement doesn't spoil the rest; another session sees only commits.
fn by_hand(sp: &Spec, pw: &str, table: &str, create: &str, drop: &str) {
    let mut s = open(sp, pw).unwrap();
    let mut other = open(sp, pw).unwrap();
    s.run_limit(drop, 10, &mut |_| {}).ok();
    s.run_limit(create, 10, &mut |_| {}).unwrap();
    s.set_auto(false);
    assert!(!s.pending());
    step(&mut *s, &format!("insert into {table} values (1)")).unwrap();
    assert!(s.pending());
    assert_eq!(count(&mut *other, &format!("select count(*) from {table}")), "0");
    s.finish(false).unwrap();
    assert!(!s.pending());
    assert_eq!(count(&mut *s, &format!("select count(*) from {table}")), "0");
    step(&mut *s, &format!("insert into {table} values (2)")).unwrap();
    assert!(step(&mut *s, &format!("insert into {table} values ('not a number')")).is_err());
    step(&mut *s, &format!("insert into {table} values (3)")).unwrap();
    assert!(s.pending());
    s.finish(true).unwrap();
    assert!(!s.pending());
    assert_eq!(count(&mut *other, &format!("select count(*) from {table}")), "2");
    // Back to auto: each statement is seen at once.
    s.set_auto(true);
    s.run_limit(&format!("insert into {table} values (4)"), 10, &mut |_| {}).unwrap();
    assert_eq!(count(&mut *other, &format!("select count(*) from {table}")), "3");
    s.run_limit(drop, 10, &mut |_| {}).ok();
}

#[test]
fn postgres_transactions() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) else { return };
    by_hand(&sp, &pw, "zapros_tx", "create table zapros_tx (n int)", "drop table if exists zapros_tx");
}

#[test]
fn oracle_transactions() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) else { return };
    by_hand(&sp, &pw, "zapros_tx", "create table zapros_tx (n number)", "drop table zapros_tx");
}

#[test]
fn sqlite_transactions() {
    let d = std::env::temp_dir().join(format!("zapros-tx-{}.db", std::process::id()));
    let _ = std::fs::remove_file(&d);
    let sp = Spec { kind: Kind::Sqlite, database: d.to_string_lossy().into_owned(), ..Default::default() };
    // (SQLite takes 'not a number' into an int column: its own check.)
    by_hand(&sp, "", "zapros_tx", "create table zapros_tx (n int check (typeof(n) = 'integer'))", "drop table if exists zapros_tx");
    let _ = std::fs::remove_file(&d);
}

/// Every connection saved in the user's config opens with its saved
/// password and shows its tree: cargo test saved_connections -- --ignored
#[test]
#[ignore]
fn saved_connections() {
    let list: crate::config::Connections = crate::config::load(&crate::config::config_dir().join("connections.json"));
    assert!(!list.list.is_empty());
    for sp in &list.list {
        let pw = crate::secrets::get(&sp.id).unwrap_or_default();
        let mut s = open(sp, &pw).unwrap_or_else(|e| panic!("{}: {}", sp.title(), e.message));
        let root: Vec<String> = s.children(&[]).unwrap().into_iter().map(|o| o.name).collect();
        let rels = s.relations(&[]).unwrap().len();
        eprintln!("{} — {} — {root:?}, {rels} tables in hints", sp.title(), s.version());
    }
}

/// Waits for an event the test wants (others pass by).
fn wait_for<T>(rx: &Receiver<Event>, mut want: impl FnMut(What) -> Option<T>) -> T {
    let until = Instant::now() + Duration::from_secs(60);
    loop {
        let ev = rx.recv_timeout(until.saturating_duration_since(Instant::now())).expect("an event in time");
        if let What::ConnectFailed(m) = &ev.what {
            panic!("{m}");
        }
        if let Some(t) = want(ev.what) {
            return t;
        }
    }
}

/// A result comes a batch at a time: the first, then more on demand, then
/// all the rest; anything else asked closes the cursor first.
fn batches(sp: Spec, pw: &str, sql: &str) {
    let (tx, rx) = crossbeam_channel::unbounded();
    let w = Worker::spawn(sp, pw.into(), tx, egui::Context::default());
    let stmt = |s: &str| vec![Stmt { sql: s.into(), at: 0 }];
    let page = |rx: &Receiver<Event>| wait_for(rx, |w| if let What::Page { table, .. } = w { Some(table) } else { None });
    let rows = |rx: &Receiver<Event>| wait_for(rx, |w| if let What::Rows { rows, more, open, error, .. } = w { Some((rows.len(), more, open, error)) } else { None });
    w.send(Req::Run { run: 1, stmts: stmt(sql), limit: 500, go_on: false });
    let first = page(&rx);
    assert_eq!(first.rows.len(), 500);
    assert!(first.more);
    wait_for(&rx, |w| matches!(w, What::Finished { run: 1, .. }).then_some(()));
    w.send(Req::More { run: 1, n: 500, all: false });
    assert_eq!(rows(&rx), (500, true, true, None));
    w.send(Req::More { run: 1, n: 500, all: true });
    let mut got = 0;
    loop {
        let (n, more, open, err) = rows(&rx);
        assert!(err.is_none(), "{err:?}");
        got += n;
        if !open {
            assert!(!more);
            break;
        }
    }
    assert_eq!(got, 200);
    // Stopped: the cursor closes, the rest is left.
    w.send(Req::Run { run: 2, stmts: stmt(sql), limit: 500, go_on: false });
    page(&rx);
    w.send(Req::StopFetch);
    assert_eq!(rows(&rx), (0, true, false, None));
    // Another run while a cursor's open: it closes, the run goes on.
    w.send(Req::Run { run: 3, stmts: stmt(sql), limit: 500, go_on: false });
    page(&rx);
    w.send(Req::Run { run: 4, stmts: stmt("select 7"), limit: 500, go_on: false });
    assert_eq!(rows(&rx), (0, true, false, None));
    let t = wait_for(&rx, |w| if let What::Result { run: 4, outcome, .. } = w { Some(outcome) } else { None });
    assert_eq!(super::tests::rows(t.unwrap()).rows[0][0].as_deref(), Some("7"));
}

#[test]
fn sqlite_batches() {
    let dir = std::env::temp_dir().join(format!("zapros-test-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sp = Spec { kind: Kind::Sqlite, database: dir.join("t.db").to_string_lossy().into_owned(), ..Default::default() };
    batches(sp, "", "with recursive c(x) as (select 1 union all select x + 1 from c where x < 1200) select x from c");
    std::fs::remove_dir_all(dir).ok();
}

#[test]
fn postgres_batches() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) else { return };
    batches(sp, &pw, "select x from generate_series(1, 1200) x");
}

#[test]
fn clickhouse_batches() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) else { return };
    batches(sp, &pw, "select number from numbers(1200)");
}

#[cfg(feature = "oracle")]
#[test]
fn oracle_batches() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) else { return };
    batches(sp, &pw, "select level from dual connect by level <= 1200");
}

/// The designer's view of a table, and a change made and undone through it.
fn designer_round_trip(s: &mut dyn Session, kind: Kind, path: &[&str], first_col: &str) {
    use crate::design::{ObjDef, edits_of, table_changes};
    let path: Vec<String> = path.iter().map(|x| x.to_string()).collect();
    let ObjDef::Table(t) = s.describe(&path, ObjKind::Table).unwrap() else { panic!() };
    assert_eq!(t.cols[0].name, first_col, "{t:?}");
    let mut rows = edits_of(&t);
    let k = rows.len() - 1;
    rows[k].col.comment = "через конструктор".into();
    rows.push(crate::design::ColEdit { from: None, col: crate::design::Column { name: "zz_added".into(), ty: if kind == Kind::ClickHouse { "Nullable(String)".into() } else if kind == Kind::Oracle { "VARCHAR2(10)".into() } else { "text".into() }, nullable: true, ..Default::default() }, dropped: false });
    for sql in table_changes(kind, &t, &rows, &t.comment, &[]) {
        s.run(&sql, &mut Fetch::limit(0), &mut |_| {}).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    let ObjDef::Table(t2) = s.describe(&path, ObjKind::Table).unwrap() else { panic!() };
    assert_eq!(t2.cols.len(), t.cols.len() + 1);
    assert_eq!(t2.cols[k].comment, "через конструктор");
    // Back as it was.
    let mut rows = edits_of(&t2);
    rows[k].col.comment = t.cols[k].comment.clone();
    rows.last_mut().unwrap().dropped = true;
    for sql in table_changes(kind, &t2, &rows, &t2.comment, &[]) {
        s.run(&sql, &mut Fetch::limit(0), &mut |_| {}).unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    }
    let ObjDef::Table(t3) = s.describe(&path, ObjKind::Table).unwrap() else { panic!() };
    assert_eq!(t3, t);
}

#[test]
fn designer_on_real_servers() {
    // (A table of its own: the shared ones change under other tests.)
    if let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        let mut s = open(&sp, &pw).unwrap();
        s.run_limit("drop table if exists zz_designer", 0, &mut |_| {}).unwrap();
        s.run_limit("create table zz_designer (id integer primary key, name text not null default 'x', total numeric(10, 2))", 0, &mut |_| {}).unwrap();
        s.run_limit("comment on column zz_designer.total is 'сумма'", 0, &mut |_| {}).unwrap();
        s.finish(true).ok();
        designer_round_trip(s.as_mut(), Kind::Postgres, &["public", "tables", "zz_designer"], "id");
        s.run_limit("drop table zz_designer", 0, &mut |_| {}).unwrap();
        s.finish(true).ok();
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) {
        let mut s = open(&sp, &pw).unwrap();
        s.run_limit("drop table if exists zz_designer", 0, &mut |_| {}).unwrap();
        s.run_limit("create table zz_designer (id UInt64, name String default 'x', total Nullable(Float64) comment 'сумма') engine = MergeTree order by id", 0, &mut |_| {}).unwrap();
        designer_round_trip(s.as_mut(), Kind::ClickHouse, &["default", "tables", "zz_designer"], "id");
        s.run_limit("drop table zz_designer", 0, &mut |_| {}).unwrap();
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        let owner = sp.user.to_uppercase();
        let _ = s.run_limit("drop table zz_designer", 0, &mut |_| {});
        s.run_limit("create table zz_designer (id number(10) primary key, name varchar2(40) default 'x' not null, total number(10, 2))", 0, &mut |_| {}).unwrap();
        s.run_limit("comment on column zz_designer.total is 'сумма'", 0, &mut |_| {}).unwrap();
        designer_round_trip(s.as_mut(), Kind::Oracle, &[&owner, "tables", "ZZ_DESIGNER"], "ID");
        s.run_limit("drop table zz_designer", 0, &mut |_| {}).unwrap();
    }
}

#[test]
fn searches_on_real_servers() {
    if let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        let mut s = open(&sp, &pw).unwrap();
        let f = s.find_objects("ORDER", &Default::default()).unwrap();
        assert!(f.iter().any(|x| x.name == "orders" && x.kind == ObjKind::Table && x.path == ["public", "tables", "orders"]), "{f:?}");
        let c = s.search_code("orders").unwrap();
        assert!(c.iter().any(|x| x.kind == ObjKind::Function && !x.lines.is_empty()), "{c:?}");
        println!("pg code: {:?}", c.iter().map(|x| (&x.name, x.kind)).collect::<Vec<_>>());
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) {
        let mut s = open(&sp, &pw).unwrap();
        let f = s.find_objects("even", &Default::default()).unwrap();
        assert!(f.iter().any(|x| x.name == "events"), "{f:?}");
        let c = s.search_code("events").unwrap();
        println!("ch code: {:?}", c.iter().map(|x| (&x.name, x.kind, &x.lines)).collect::<Vec<_>>());
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        // A package of the test user's own (it sees no other schema's).
        s.run("CREATE OR REPLACE PACKAGE zapros_search_pkg AS\n  -- counts the orders\n  FUNCTION n RETURN NUMBER;\nEND zapros_search_pkg;", &mut Fetch::limit(0), &mut |_| {}).unwrap();
        let f = s.find_objects("search_pkg", &Default::default()).unwrap();
        assert!(f.iter().any(|x| x.kind == ObjKind::Package && x.path[1] == "packages" && x.name == "ZAPROS_SEARCH_PKG"), "{f:?}");
        let c = s.search_code("counts the ORDERS").unwrap();
        assert!(c.iter().any(|x| x.kind == ObjKind::Package && x.lines.first().is_some_and(|l| l.0 == 2 && l.1.contains("counts the orders"))), "{c:?}");
        s.run("DROP PACKAGE zapros_search_pkg", &mut Fetch::limit(0), &mut |_| {}).unwrap();
        // A unit's code: no "/" at its end.
        s.run("CREATE OR REPLACE FUNCTION zapros_slash_fn RETURN NUMBER IS BEGIN RETURN 1; END;", &mut Fetch::limit(0), &mut |_| {}).unwrap();
        let owner = sp.user.to_uppercase();
        let src = s.source(&[owner, "functions".into(), "ZAPROS_SLASH_FN".into()], ObjKind::Function).unwrap();
        assert!(!src.trim_end().ends_with('/') && src.contains("RETURN 1"), "{src}");
        s.run("DROP FUNCTION zapros_slash_fn", &mut Fetch::limit(0), &mut |_| {}).unwrap();
    }
}


/// Real servers' errors in plain words, each with the place it's about.
#[test]
fn plain_errors_on_real_servers() {
    use crate::db::errors::{explain, place};
    use crate::sql::Dialect;
    crate::i18n::set_ru(true);
    // (statement, plain text, underlined, guess)
    let cases: &[(&str, Kind, Dialect, &[&str], &[(&str, &str, &str, Option<&str>)])] = &[
        ("ZAPROS_TEST_PG", Kind::Postgres, Dialect::Postgres, &["create temp table zz(id int primary key, total int not null, name text)", "insert into zz values (1,1,'a')"], &[
            ("select totl from zz", "Нет такого поля «totl»", "totl", Some("MEANT:total")),
            ("select z.totl from zz z", "Нет такого поля «z.totl»", "z.totl", Some("MEANT:total")),
            ("select * from zzz", "Нет такой таблицы «zzz»", "zzz", None),
            ("select lenght(name) from zz", "Нет такой функции «lenght» (или для таких типов аргументов)", "lenght", None),
            ("select from where", "Синтаксическая ошибка у «where»", "where", None),
            ("select * from zz where", "Запрос оборвался: после этого места чего-то не хватает", "where", None),
            ("select id from zz a join zz b on true", "Неоднозначное поле «id»: оно есть в нескольких таблицах", "id", None),
            ("insert into zz values (1,1,'a')", "Такое значение уже есть (должно быть уникальным): id = 1", "", None),
            ("select 'abc'::int", "Значение «abc» не подходит по типу (integer)", "'abc'", None),
            ("select total, count(*) from zz", "Поле «total» должно быть в GROUP BY или внутри агрегатной функции", "total", None),
        ]),
        ("ZAPROS_TEST_CH", Kind::ClickHouse, Dialect::ClickHouse, &["create table if not exists zz(id UInt32, total UInt32, name String) engine=Memory"], &[
            ("select totl from zz", "Нет такого поля «totl»", "totl", Some("MEANT:total")),
            ("select z.totl from zz z", "Нет такого поля «z.totl»", "z.totl", Some("MEANT:z.total")),
            ("select * from zzz", "Нет такой таблицы «zzz»", "zzz", Some("MEANT:default.zz")),
            ("select lenght(name) from zz", "Нет такой функции «lenght»", "lenght", Some("MEANT:length")),
            ("select from where", "Запрос оборвался: после этого места чего-то не хватает", "where", None),
            ("select total, count() from zz", "Поле «total» не в GROUP BY и не внутри агрегатной функции", "total", None),
            ("select * from nodb.t", "Нет такой базы данных «nodb»", "nodb", None),
            ("select plus(1)", "Не то число аргументов у функции «plus»", "plus", Some("передано 1, нужно 2")),
        ]),
        ("ZAPROS_TEST_ORA", Kind::Oracle, Dialect::Oracle, &[], &[
            ("select totl from dual", "Нет такого поля «TOTL»", "totl", None),
            ("select z.totl from dual z", "Нет такого поля «TOTL»", "totl", None),
            ("select * from zzz", "Нет таблицы или представления «ZZZ»", "zzz", None),
            ("select from where", "Не хватает выражения (поля, значения…) в этом месте", "from", None),
            ("select to_number('abc') from dual", "Строку «abc» не перевести в число", "'abc'", None),
            ("select 1/0 from dual", "Деление на ноль", "/", None),
            ("begin nosuch(1); end;", "Не объявлено: «NOSUCH»", "nosuch", None),
            ("select (1 from dual", "Не хватает закрывающей скобки", "from", None),
        ]),
    ];
    for (var, kind, d, setup, list) in cases {
        let Some((sp, pw)) = spec(var, *kind) else { continue };
        let mut s = open(&sp, &pw).unwrap();
        for q in *setup {
            s.run_limit(q, 10, &mut |_| {}).unwrap();
        }
        eprintln!("plain errors: {kind:?}, {} cases", list.len());
        for (q, text, under, hint) in *list {
            let f = s.run_limit(q, 10, &mut |_| {}).unwrap_err();
            let p = explain(&f.message, *d);
            assert_eq!(p.text, *text, "{kind:?} {q}: {}", f.message);
            if let Some(h) = hint {
                match h.strip_prefix("MEANT:") {
                    Some(m) => assert_eq!(p.meant.join(", "), m, "{kind:?} {q}: {}", f.message),
                    None => assert_eq!(p.hint.as_deref(), Some(*h), "{kind:?} {q}: {}", f.message),
                }
            }
            assert!(p.code.is_some(), "{kind:?} {q}");
            let got = place(q, f.at, &p, *d).map(|r| &q[r]);
            if under.is_empty() {
                continue;
            }
            assert_eq!(got, Some(*under), "{kind:?} {q}: at {:?}", f.at);
        }
        if *kind == Kind::ClickHouse {
            let _ = s.run_limit("drop table zz", 10, &mut |_| {});
        }
    }
}

/// Real servers' unknown names read in their context: a wrong alias, a
/// column not of the alias' table, a typo, a call, a table.
#[test]
fn names_in_context_on_real_servers() {
    use crate::db::errors::understand;
    use crate::sql::Dialect;
    crate::i18n::set_ru(true);
    let two = "select x.total, c.name from zz_orders o join zz_customers c on c.id = o.customer_id";
    let cases: &[(&str, Kind, Dialect, &str, &[&str], &[&str])] = &[
        ("ZAPROS_TEST_PG", Kind::Postgres, Dialect::Postgres, "zzerr", &["drop schema if exists zzerr cascade", "create schema zzerr", "set search_path = zzerr, public", "create table zz_orders(id int, customer_id int, total int, note text)", "create table zz_customers(id int, name text)"], &["drop schema zzerr cascade"]),
        ("ZAPROS_TEST_CH", Kind::ClickHouse, Dialect::ClickHouse, "default", &["drop table if exists zz_orders", "drop table if exists zz_customers", "create table zz_orders(id UInt32, customer_id UInt32, total UInt32, note String) engine=Memory", "create table zz_customers(id UInt32, name String) engine=Memory"], &["drop table zz_orders", "drop table zz_customers"]),
        ("ZAPROS_TEST_ORA", Kind::Oracle, Dialect::Oracle, "ZAPROS", &["begin execute immediate 'drop table zz_orders'; exception when others then null; end;", "begin execute immediate 'drop table zz_customers'; exception when others then null; end;", "create table zz_orders(id number, customer_id number, total number, note varchar2(100))", "create table zz_customers(id number, name varchar2(100))"], &["drop table zz_orders", "drop table zz_customers"]),
    ];
    for (var, kind, d, schema, setup, down) in cases {
        let Some((sp, pw)) = spec(var, *kind) else { continue };
        let mut s = open(&sp, &pw).unwrap();
        for q in *setup {
            s.run_limit(q, 10, &mut |_| {}).unwrap_or_else(|e| panic!("{q}: {}", e.message));
            if *kind == Kind::Oracle {
                let _ = s.run_limit("commit", 10, &mut |_| {});
            }
        }
        let rels = s.relations(&[schema.to_string()]).unwrap();
        assert!(rels.iter().any(|r| r.name.eq_ignore_ascii_case("zz_orders")), "{kind:?}: {:?}", rels.iter().map(|r| &r.name).collect::<Vec<_>>());
        let list: &[(&str, &str, &str)] = &[
            (two, "В запросе нет таблицы или алиаса «x» — может быть, «o.total»?", "x"),
            ("select x.* from zz_orders o", "В запросе нет таблицы или алиаса «x»", "x"),
            ("select o.totl from zz_orders o", "У таблицы «zz_orders» (o) нет поля «totl» — может быть, «o.total»?", "totl"),
            ("select o.name from zz_orders o join zz_customers c on c.id = o.customer_id", "У таблицы «zz_orders» (o) нет поля «name»", "name"),
            ("select totl from zz_orders", "Нет такого поля «totl» — может быть, «total»?", "totl"),
            ("select customer from zz_orders", "Нет такого поля «customer» — может быть, «customer_id»?", "customer"),
            ("select lenght(note) from zz_orders", "Нет такой функции «lenght» — может быть, «length»?", "lenght"),
            ("select * from zz_ordrs", "Нет такой таблицы «zz_ordrs» — может быть, «zz_orders»?", "zz_ordrs"),
        ];
        for (q, sentence, under) in list {
            let f = s.run_limit(q, 10, &mut |_| {}).unwrap_err();
            let (p, r) = understand(&f.message, f.at, q, &rels, &[], *d);
            eprintln!("{kind:?} {q}\n  {}\n  {}\n  {:?} → {:?}", f.message.lines().next().unwrap_or(""), p.sentence(), p.hint, r.clone().map(|r| &q[r]));
            assert_eq!(p.sentence(), *sentence, "{kind:?} {q}: {}", f.message);
            assert_eq!(r.map(|r| &q[r]), Some(*under), "{kind:?} {q}: {}", f.message);
        }
        for q in *down {
            let _ = s.run_limit(q, 10, &mut |_| {});
        }
    }
}


/// Ctrl+click's lookup: a table by its bare name, with its schema, a
/// package's member, and nothing for a name that isn't there.
#[test]
fn locate_on_real_servers() {
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        let _ = s.run_limit("drop table zz_loc", 0, &mut |_| {});
        s.run_limit("create table zz_loc (id number)", 0, &mut |_| {}).unwrap();
        let user = sp.user.to_uppercase();
        let (path, kind) = s.locate(None, "ZZ_LOC", false).unwrap().expect("bare name");
        assert_eq!((path, kind), (vec![user.clone(), "tables".into(), "ZZ_LOC".into()], ObjKind::Table));
        assert!(s.locate(Some(&user), "ZZ_LOC", false).unwrap().is_some(), "schema.table");
        assert!(s.locate(None, "ZZ_NOT_THERE", false).unwrap().is_none());
        s.run_limit("drop table zz_loc", 0, &mut |_| {}).unwrap();
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        let mut s = open(&sp, &pw).unwrap();
        assert!(s.locate(None, "customers", false).unwrap().is_some());
    }
}

/// A session's id as the server knows it, and ending it from another.
#[test]
fn server_sessions_ended_from_outside() {
    for (var, kind) in [("ZAPROS_TEST_PG", Kind::Postgres), ("ZAPROS_TEST_ORA", Kind::Oracle)] {
        let Some((sp, pw)) = spec(var, kind) else { continue };
        let mut a = open(&sp, &pw).unwrap();
        let mut b = open(&sp, &pw).unwrap();
        let id = a.server_id().expect("server id");
        match b.kill(&id) {
            Ok(()) => assert!(!a.alive() || a.run_limit("select 1 from dual", 1, &mut |_| {}).is_err() || kind == Kind::Postgres && a.run_limit("select 1", 1, &mut |_| {}).is_err(), "{var}: still alive"),
            // (Oracle: ALTER SYSTEM takes a privilege the user may lack.)
            Err(e) => assert!(kind == Kind::Oracle && e.message.contains("ORA-01031"), "{var}: {e:?}"),
        }
    }
}

/// Another schema's objects, seen through their own grants only (no
/// SELECT_CATALOG_ROLE): their code still shows (ORA-31603 otherwise).
/// ZAPROS_TEST_ORA_OTHER=user:password of a second schema.
#[test]
fn oracle_other_schema_code() {
    let (Some((sp, pw)), Ok(other)) = (spec("ZAPROS_TEST_ORA", Kind::Oracle), std::env::var("ZAPROS_TEST_ORA_OTHER")) else { return };
    let (ou, op) = other.split_once(':').unwrap();
    let mut o = open(&Spec { user: ou.into(), ..sp.clone() }, op).unwrap();
    let me = sp.user.to_uppercase();
    for sql in [
        "create or replace package zz_pkg as function two return number; end zz_pkg;",
        "create or replace package body zz_pkg as function two return number is begin return 2; end; end zz_pkg;",
        "create or replace view zz_v as select 1 as one from dual",
        "begin execute immediate 'drop table zz_t'; exception when others then null; end;",
        "create table zz_t (id number(10) primary key, name varchar2(40) default 'x' not null)",
        "begin execute immediate 'drop sequence zz_s'; exception when others then null; end;",
        "create sequence zz_s start with 5",
    ] {
        o.run_limit(sql, 0, &mut |_| {}).unwrap();
    }
    for g in ["grant execute on zz_pkg to ", "grant select on zz_v to ", "grant select, update on zz_t to ", "grant select on zz_s to "] {
        o.run_limit(&format!("{g}{me}"), 0, &mut |_| {}).unwrap();
    }
    let owner = ou.to_uppercase();
    let mut s = open(&sp, &pw).unwrap();
    let src = |s: &mut Box<dyn Session>, folder: &str, name: &str, kind| s.source(&[owner.clone(), folder.into(), name.into()], kind);
    let pkg = src(&mut s, "packages", "ZZ_PKG", ObjKind::Package).unwrap();
    assert!(pkg.contains(&format!("CREATE OR REPLACE package \"{owner}\".zz_pkg as")) || pkg.contains(&format!("\"{owner}\".\"ZZ_PKG\"")), "{pkg}");
    assert!(pkg.contains("function two return number"), "{pkg}");
    let v = src(&mut s, "views", "ZZ_V", ObjKind::View).unwrap();
    assert!(v.contains("select 1 as one from dual"), "{v}");
    let t = src(&mut s, "tables", "ZZ_T", ObjKind::Table).unwrap();
    assert!(t.contains("NUMBER(10)") && t.contains("NOT NULL") && t.contains("PRIMARY KEY"), "{t}");
    let q = src(&mut s, "sequences", "ZZ_S", ObjKind::Sequence).unwrap();
    assert!(q.contains("SEQUENCE") && q.contains("ZZ_S"), "{q}");
    eprintln!("{pkg}\n{v}\n{t}\n{q}");
}

/// The table designer's indexes: read, then renamed, remade, dropped and
/// added by its statements, and read again — on every database at hand.
#[test]
fn index_designer_on_real_servers() {
    use crate::design::{IndexDef, IndexEdit, edits_of, index_edits_of, table_changes};
    let dir = std::env::temp_dir().join(format!("zapros-ix-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("ix.db").to_string_lossy().into_owned(), ..Default::default() };
    let mut cases: Vec<(Spec, String)> = vec![(lite, String::new())];
    for (v, k) in [("ZAPROS_TEST_PG", Kind::Postgres), ("ZAPROS_TEST_ORA", Kind::Oracle), ("ZAPROS_TEST_CH", Kind::ClickHouse), ("ZAPROS_TEST_MY", Kind::MySql)] {
        if let Some(c) = spec(v, k) {
            cases.push(c);
        }
    }
    for (sp, pw) in cases {
        let kind = sp.kind;
        let mut s = open(&sp, &pw).unwrap();
        let run = |s: &mut Box<dyn Session>, sql: &str| s.run_limit(sql, 0, &mut |_| {}).map(|_| ()).map_err(|e| format!("{kind:?} {sql}: {}", e.message));
        let (schema, table, path): (String, String, Vec<String>) = match kind {
            Kind::Postgres => ("public".into(), "zz_ix".into(), vec!["public".into(), "tables".into(), "zz_ix".into()]),
            Kind::Oracle => (sp.user.to_uppercase(), "ZZ_IX".into(), vec![sp.user.to_uppercase(), "tables".into(), "ZZ_IX".into()]),
            Kind::ClickHouse => ("default".into(), "zz_ix".into(), vec!["default".into(), "tables".into(), "zz_ix".into()]),
            Kind::Sqlite => (String::new(), "zz_ix".into(), vec!["tables".into(), "zz_ix".into()]),
            Kind::MySql => (sp.database.clone(), "zz_ix".into(), vec![sp.database.clone(), "tables".into(), "zz_ix".into()]),
        };
        let _ = run(&mut s, "drop table zz_ix");
        match kind {
            Kind::ClickHouse => {
                run(&mut s, "create table zz_ix (id UInt64, a Int32, b String, INDEX ix_a a TYPE minmax GRANULARITY 2) engine = MergeTree order by id").unwrap();
            }
            _ => {
                run(&mut s, "create table zz_ix (id integer primary key, a integer, b varchar(20))").unwrap();
                run(&mut s, "create index zz_ix_a on zz_ix (a)").unwrap();
            }
        }
        let def = match s.describe(&path, ObjKind::Table).unwrap() {
            crate::design::ObjDef::Table(t) => t,
            o => panic!("{o:?}"),
        };
        let a_name = if kind == Kind::ClickHouse { "ix_a" } else if kind == Kind::Oracle { "ZZ_IX_A" } else { "zz_ix_a" };
        let a = def.indexes.iter().find(|x| x.name == a_name).unwrap_or_else(|| panic!("{kind:?}: {:?}", def.indexes));
        assert!(a.cols.to_lowercase().contains('a') && !a.constraint, "{kind:?}: {a:?}");
        // (SQLite's INTEGER PRIMARY KEY is the rowid: no index of its own.)
        if !matches!(kind, Kind::ClickHouse | Kind::Sqlite) {
            assert!(def.indexes.iter().any(|x| x.constraint && x.unique), "{kind:?}: the primary key's: {:?}", def.indexes);
        }
        // Renamed; a new one on b (descending, and partial where it can be).
        let mut rows = index_edits_of(&def);
        let i = rows.iter().position(|r| r.idx.name == a_name).unwrap();
        rows[i].idx.name = if kind == Kind::Oracle { "ZZ_IX_A2".into() } else { "zz_ix_a2".into() };
        let b = match kind {
            Kind::ClickHouse => IndexDef { name: "ix_b".into(), cols: "b".into(), method: "bloom_filter(0.01)".into(), granularity: "1".into(), ..Default::default() },
            Kind::Postgres | Kind::Sqlite => IndexDef { name: "zz_ix_b".into(), cols: "b DESC".into(), unique: true, filter: "b IS NOT NULL".into(), ..Default::default() },
            Kind::Oracle => IndexDef { name: "zz_ix_b".into(), cols: "b DESC".into(), method: "NORMAL".into(), ..Default::default() },
            Kind::MySql => IndexDef { name: "zz_ix_b".into(), cols: "b DESC".into(), unique: true, method: "BTREE".into(), ..Default::default() },
        };
        rows.push(IndexEdit { from: None, idx: b, dropped: false });
        let stmts = table_changes(kind, &def, &edits_of(&def), &def.comment, &rows);
        for st in &stmts {
            run(&mut s, st).unwrap();
        }
        let def2 = match s.describe(&path, ObjKind::Table).unwrap() {
            crate::design::ObjDef::Table(t) => t,
            o => panic!("{o:?}"),
        };
        let names: Vec<String> = def2.indexes.iter().map(|x| x.name.to_lowercase()).collect();
        assert!(names.contains(&"zz_ix_a2".to_string()) || names.contains(&"ix_a".to_string()) == false && names.iter().any(|n| n == "zz_ix_a2"), "{kind:?}: {names:?} after {stmts:?}");
        let b_name = if kind == Kind::ClickHouse { "ix_b" } else { "zz_ix_b" };
        let b = def2.indexes.iter().find(|x| x.name.to_lowercase() == b_name).unwrap_or_else(|| panic!("{kind:?}: {names:?} after {stmts:?}"));
        match kind {
            Kind::Postgres | Kind::Sqlite => assert!(b.unique && b.cols.to_lowercase().contains("desc") && b.filter.to_lowercase().contains("not null"), "{kind:?}: {b:?}"),
            Kind::Oracle | Kind::MySql => assert!(b.cols.to_uppercase().contains("DESC"), "{b:?}"),
            Kind::ClickHouse => assert!(b.method.starts_with("bloom_filter"), "{b:?}"),
        }
        // Nothing changed: no statements; then the renamed one dropped.
        assert!(table_changes(kind, &def2, &edits_of(&def2), &def2.comment, &index_edits_of(&def2)).is_empty(), "{kind:?}");
        let mut rows = index_edits_of(&def2);
        for r in rows.iter_mut().filter(|r| r.idx.name.to_lowercase() == "zz_ix_a2") {
            r.dropped = true;
        }
        for st in table_changes(kind, &def2, &edits_of(&def2), &def2.comment, &rows) {
            run(&mut s, &st).unwrap();
        }
        let def3 = match s.describe(&path, ObjKind::Table).unwrap() {
            crate::design::ObjDef::Table(t) => t,
            o => panic!("{o:?}"),
        };
        assert!(!def3.indexes.iter().any(|x| x.name.to_lowercase() == "zz_ix_a2"), "{kind:?}: {:?}", def3.indexes);
        run(&mut s, "drop table zz_ix").unwrap();
        let _ = (schema, table);
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// An object's DDL with its needless quotes taken off still runs.
#[test]
fn bare_names_ddl_still_runs() {
    use crate::sql::complete::bare_names;
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        for t in ["ZZ_BARE", "ZZ_BARE2"] {
            let _ = s.run_limit(&format!("drop table {t}"), 0, &mut |_| {});
        }
        s.run_limit("create table zz_bare (id number primary key, \"lower\" varchar2(5), \"DATE\" date, \"TWO WORDS\" int, v$x number, \"LEVEL\" int)", 0, &mut |_| {}).unwrap();
        let me = sp.user.to_uppercase();
        let ddl = s.source(&[me.clone(), "tables".into(), "ZZ_BARE".into()], ObjKind::Table).unwrap();
        let bare = bare_names(&ddl, crate::sql::Dialect::Oracle);
        assert!(bare.contains(&format!("{me}.ZZ_BARE")) && bare.contains("\"lower\"") && bare.contains("\"DATE\"") && bare.contains("\"LEVEL\"") && bare.contains("V$X"), "{bare}");
        let again = bare.replace("ZZ_BARE", "ZZ_BARE2");
        let first = crate::sql::split(&again, crate::sql::Dialect::Oracle, false).into_iter().next().unwrap();
        s.run_limit(again[first].trim().trim_end_matches(';'), 0, &mut |_| {}).unwrap_or_else(|e| panic!("{}\n{again}", e.message));
        for t in ["ZZ_BARE", "ZZ_BARE2"] {
            s.run_limit(&format!("drop table {t}"), 0, &mut |_| {}).unwrap();
        }
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) {
        let mut s = open(&sp, &pw).unwrap();
        for t in ["zz_bare", "zz_bare2"] {
            let _ = s.run_limit(&format!("drop table if exists {t}"), 0, &mut |_| {});
        }
        s.run_limit("create table zz_bare (id UInt64, `my col` String, `default` Int8, total Float64) engine = MergeTree order by id", 0, &mut |_| {}).unwrap();
        let ddl = s.source(&["default".into(), "tables".into(), "zz_bare".into()], ObjKind::Table).unwrap();
        let bare = bare_names(&ddl, crate::sql::Dialect::ClickHouse);
        assert!(bare.contains("`my col`") && bare.contains("`default`") && !bare.contains("`total`"), "{bare}");
        s.run_limit(bare.replace("zz_bare", "zz_bare2").trim().trim_end_matches(';'), 0, &mut |_| {}).unwrap_or_else(|e| panic!("{}\n{bare}", e.message));
        for t in ["zz_bare", "zz_bare2"] {
            s.run_limit(&format!("drop table {t}"), 0, &mut |_| {}).unwrap();
        }
    }
}

/// A table made from a file: its CREATE (key, an index), its rows in
/// batches with every kind of value, then read back — on every database
/// at hand.
#[test]
fn import_on_real_servers() {
    use crate::import::{self, ReadOpts};
    let dir = std::env::temp_dir().join(format!("zapros-imp-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut csv = String::from("Код;Имя клиента;Сумма;Оплачен;Дата;Когда\n");
    for i in 1..=1203 {
        let name = if i % 7 == 0 { String::new() } else { format!("Клиент \"{i}\"'s") };
        csv += &format!("{i};{name};{},{};{};{:02}.03.2024;2024-03-{:02} 10:{:02}:05\n", i * 3, i % 10, if i % 2 == 0 { "true" } else { "false" }, i % 28 + 1, i % 28 + 1, i % 60);
    }
    let file = dir.join("клиенты.csv");
    std::fs::write(&file, csv).unwrap();
    let data = import::read(&file, &ReadOpts::default()).unwrap();
    assert_eq!(data.rows.len(), 1203);
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("imp.db").to_string_lossy().into_owned(), ..Default::default() };
    let mut cases: Vec<(Spec, String)> = vec![(lite, String::new())];
    for (v, k) in [("ZAPROS_TEST_PG", Kind::Postgres), ("ZAPROS_TEST_ORA", Kind::Oracle), ("ZAPROS_TEST_CH", Kind::ClickHouse), ("ZAPROS_TEST_MY", Kind::MySql)] {
        if let Some(c) = spec(v, k) {
            cases.push(c);
        }
    }
    for (sp, pw) in cases {
        let kind = sp.kind;
        let mut s = open(&sp, &pw).unwrap();
        let schema = match kind {
            Kind::Postgres => "public".to_string(),
            Kind::Oracle => sp.user.to_uppercase(),
            Kind::ClickHouse => "default".to_string(),
            Kind::Sqlite => String::new(),
            Kind::MySql => sp.database.clone(),
        };
        let mut cols = import::columns(kind, &data);
        let types: Vec<String> = cols.iter().map(|c| c.ty.clone()).collect();
        cols[0].pk = true;
        let table = if kind == Kind::Oracle { "ZZ_IMPORT" } else { "zz_import" };
        let name_col = cols[1].name.clone();
        let idx = vec![crate::design::IndexDef { name: if kind == Kind::Oracle { "ZZ_IMPORT_IX1".into() } else { "zz_import_ix1".into() }, cols: crate::sql::complete::quote(&name_col, kind.dialect()), ..Default::default() }];
        let t = crate::design::TableDef { schema: schema.clone(), name: table.into(), ..Default::default() };
        let tn = crate::design::table_name(kind, &t);
        let _ = s.run_limit(&format!("drop table {tn}"), 0, &mut |_| {});
        for sql in import::ddl(kind, &schema, table, &cols, &idx, import::Quotes::default()).iter().chain(import::inserts(kind, &schema, table, &cols, &data.rows, import::batch(kind), import::Quotes::default()).iter()) {
            s.run_limit(sql, 0, &mut |_| {}).unwrap_or_else(|e| panic!("{kind:?} {types:?}: {}\n{}", e.message, crate::app::head(sql, 600)));
        }
        if kind.transactions() {
            s.finish(true).ok();
        }
        let q = |s: &mut Box<dyn Session>, sql: &str| rows(s.run_limit(sql, 10, &mut |_| {}).unwrap_or_else(|e| panic!("{kind:?} {sql}: {}", e.message))).rows;
        let d = kind.dialect();
        let c = |k: usize| crate::sql::complete::quote(&cols[k].name, d);
        let n = q(&mut s, &format!("select count(*), count({}), sum({}) from {tn}", c(1), c(2)));
        assert_eq!(n[0][0].as_deref(), Some("1203"), "{kind:?}");
        assert_eq!(n[0][1].as_deref(), Some((1203 - 1203 / 7).to_string().as_str()), "{kind:?}: empty names as NULL");
        let sum: f64 = n[0][2].as_deref().unwrap().parse().unwrap();
        let want: f64 = (1..=1203).map(|i| (i * 3) as f64 + (i % 10) as f64 / 10.0).sum();
        assert!((sum - want).abs() < 0.01, "{kind:?}: {sum} vs {want}");
        let r = q(&mut s, &format!("select {}, {}, {} from {tn} where {} = 14", c(1), c(4), c(5), c(0)));
        assert_eq!(r[0][0], None, "{kind:?}");
        assert!(r[0][1].as_deref().unwrap().starts_with("2024-03-15") || r[0][1].as_deref().unwrap().contains("15"), "{kind:?}: {:?}", r[0]);
        let r = q(&mut s, &format!("select {} from {tn} where {} = 13", c(1), c(0)));
        assert_eq!(r[0][0].as_deref(), Some("Клиент \"13\"'s"), "{kind:?}");
        // The key and the index are there.
        let path: Vec<String> = if schema.is_empty() { vec!["tables".into(), table.into()] } else { vec![schema.clone(), "tables".into(), table.into()] };
        let crate::design::ObjDef::Table(def) = s.describe(&path, ObjKind::Table).unwrap() else { panic!() };
        assert!(def.indexes.iter().any(|x| x.name.eq_ignore_ascii_case(&idx[0].name)), "{kind:?}: {:?}", def.indexes);
        assert!(!def.cols[0].nullable, "{kind:?}: the key's column");
        s.run_limit(&format!("drop table {tn}"), 0, &mut |_| {}).unwrap();
        if kind.transactions() {
            s.finish(true).ok();
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Functions and procedures with their parameters, for the hints in a
/// call: a function with a default and an OUT, a package's procedure.
#[test]
fn routines_on_real_servers() {
    if let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        let mut s = open(&sp, &pw).unwrap();
        s.run_limit("create or replace function zz_add(p_user integer, p_total numeric default 0, out p_id bigint) as $$ select 1::bigint $$ language sql", 0, &mut |_| {}).unwrap();
        s.finish(true).ok();
        let r = s.routines().unwrap();
        let f = r.iter().find(|r| r.name == "zz_add").expect("zz_add");
        assert_eq!(f.args.iter().map(|a| (a.name.as_str(), a.ty.as_str(), a.mode.as_str(), a.default)).collect::<Vec<_>>(), [("p_user", "integer", "", false), ("p_total", "numeric", "", true), ("p_id", "bigint", "OUT", false)]);
        s.run_limit("drop function zz_add", 0, &mut |_| {}).unwrap();
        s.finish(true).ok();
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        s.run_limit("create or replace package zz_pkg as procedure add_order(p_user in number, p_note in varchar2 default null, p_id out number); end;", 0, &mut |_| {}).unwrap();
        let r = s.routines().unwrap();
        let p = r.iter().find(|r| r.package == "ZZ_PKG" && r.name == "ADD_ORDER").expect("ZZ_PKG.ADD_ORDER");
        assert_eq!(p.args.iter().map(|a| (a.name.as_str(), a.mode.as_str(), a.default)).collect::<Vec<_>>(), [("P_USER", "IN", false), ("P_NOTE", "IN", true), ("P_ID", "OUT", false)]);
        let hits = crate::sql::complete::routines_named(&r, Some("zz_pkg"), "add_order");
        assert_eq!(hits.len(), 1);
        s.run_limit("drop package zz_pkg", 0, &mut |_| {}).unwrap();
    }
}

/// Partitions for hints: Oracle's (with subpartitions, the newest first)
/// and MySQL's, of a table named as hints resolve it.
#[test]
fn partitions_on_real_servers() {
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        s.run_limit("begin execute immediate 'drop table zz_parts purge'; exception when others then null; end;", 0, &mut |_| {}).ok();
        s.run_limit(
            "create table zz_parts (id number, d date) partition by range (d) subpartition by hash (id) subpartitions 2
               (partition p_20261101 values less than (date '2026-12-01'), partition p_20261201 values less than (date '2027-01-01'))",
            0,
            &mut |_| {},
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let p = s.partitions(None, "ZZ_PARTS").unwrap();
        let names: Vec<&str> = p.iter().filter(|x| !x.sub).map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["P_20261201", "P_20261101"]);
        assert_eq!(p[0].bound, "< 2027-01-01");
        assert_eq!(p.iter().filter(|x| x.sub).count(), 4);
        let me = rows(s.run_limit("select user from dual", 1, &mut |_| {}).unwrap()).rows[0][0].clone().unwrap();
        assert_eq!(s.partitions(Some(&me), "ZZ_PARTS").unwrap().len(), 6);
        // The query with one named and an alias after it runs.
        s.run_limit("select z.id from zz_parts partition (p_20261101) z", 1, &mut |_| {}).unwrap_or_else(|e| panic!("{}", e.message));
        s.run_limit("drop table zz_parts purge", 0, &mut |_| {}).unwrap();
        assert!(s.partitions(None, "ZZ_PARTS").unwrap().is_empty());
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_MY", Kind::MySql) {
        let mut s = open(&sp, &pw).unwrap();
        s.run_limit("drop table if exists zz_parts", 0, &mut |_| {}).unwrap();
        s.run_limit("create table zz_parts (id int, d date) partition by range (to_days(d)) (partition p_20261101 values less than (to_days('2026-12-01')), partition p_20261201 values less than (to_days('2027-01-01')))", 0, &mut |_| {})
            .unwrap_or_else(|e| panic!("{}", e.message));
        let p = s.partitions(None, "zz_parts").unwrap();
        assert_eq!(p.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["p_20261201", "p_20261101"]);
        assert!(!p[0].bound.is_empty());
        s.run_limit("select z.id from zz_parts partition (p_20261101, p_20261201) z", 1, &mut |_| {}).unwrap_or_else(|e| panic!("{}", e.message));
        s.run_limit("drop table zz_parts", 0, &mut |_| {}).unwrap();
    }
}

/// Cyrillic through Oracle whatever NLS_LANG says (run this one with
/// NLS_LANG set to a single-byte charset too): code compiled with it in
/// comments, strings, a quoted name and an error message; read back from
/// ALL_SOURCE, from the code's own output, from the error raised and from
/// the DDL the tree shows.
#[test]
fn oracle_keeps_cyrillic() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) else { return };
    let mut s = open(&sp, &pw).unwrap();
    let cs = rows(s.run_limit("select value from nls_database_parameters where parameter = 'NLS_CHARACTERSET'", 1, &mut |_| {}).unwrap()).rows;
    eprintln!("database charset: {:?}; NLS_LANG={:?}", cs[0][0], std::env::var("NLS_LANG").ok());
    let text = "Привет, мир — ёлка «Ё» №1";
    let spec_sql = "create or replace package zz_кирилл as\n  -- Комментарий: проверка «кириллицы» и ё\n  function привет return varchar2;\n  procedure ошибка;\nend;";
    let body_sql = format!("create or replace package body zz_кирилл as\n  function привет return varchar2 is\n  begin\n    return '{text}'; -- строка с ё\n  end;\n  procedure ошибка is\n  begin\n    raise_application_error(-20001, 'Нет такого заказа: №5');\n  end;\nend;");
    for sql in [spec_sql.to_string(), body_sql] {
        s.run_limit(&sql, 0, &mut |_| {}).unwrap_or_else(|e| panic!("{}", e.message));
    }
    // Compiled clean.
    let errs = rows(s.run_limit("select count(*) from user_errors where name = 'ZZ_КИРИЛЛ'", 1, &mut |_| {}).unwrap()).rows;
    assert_eq!(errs[0][0].as_deref(), Some("0"), "compiled without errors");
    // Its output.
    let got = rows(s.run_limit("select zz_кирилл.привет from dual", 1, &mut |_| {}).unwrap()).rows;
    assert_eq!(got[0][0].as_deref(), Some(text));
    // Its code as kept.
    let src = rows(s.run_limit("select text from user_source where name = 'ZZ_КИРИЛЛ' and type = 'PACKAGE' and line = 2", 1, &mut |_| {}).unwrap()).rows;
    assert_eq!(src[0][0].as_deref().map(str::trim_end), Some("  -- Комментарий: проверка «кириллицы» и ё"));
    // Its error's message.
    let e = s.run_limit("begin zz_кирилл.ошибка; end;", 0, &mut |_| {}).err().expect("an error");
    assert!(e.message.contains("Нет такого заказа: №5"), "{}", e.message);
    // The DDL the tree opens.
    let ddl = s.source(&[sp.user.to_uppercase(), "packages".into(), "ZZ_КИРИЛЛ".into()], ObjKind::Package).unwrap();
    assert!(ddl.contains("Комментарий: проверка «кириллицы» и ё") && ddl.contains(text), "{ddl}");
    // A table and data with it.
    let _ = s.run_limit("drop table \"Заказы_тест\"", 0, &mut |_| {});
    s.run_limit("create table \"Заказы_тест\" (\"Имя\" varchar2(50 char), примечание nvarchar2(50))", 0, &mut |_| {}).unwrap();
    s.run_limit("insert into \"Заказы_тест\" values ('Ёжик', N'Щука')", 0, &mut |_| {}).unwrap();
    let r = rows(s.run_limit("select \"Имя\", примечание from \"Заказы_тест\"", 1, &mut |_| {}).unwrap()).rows;
    assert_eq!((r[0][0].as_deref(), r[0][1].as_deref()), (Some("Ёжик"), Some("Щука")));
    s.run_limit("drop table \"Заказы_тест\"", 0, &mut |_| {}).unwrap();
    s.run_limit("drop package zz_кирилл", 0, &mut |_| {}).unwrap();
}

/// A connection's own NLS_LANG: its language and territory set for the
/// session, the text still whole; a wrong one said plainly.
#[test]
fn oracle_nls_lang_of_a_connection() {
    assert_eq!(super::Nls::parse("AMERICAN_AMERICA.AL32UTF8"), Some(super::Nls { language: "AMERICAN".into(), territory: "AMERICA".into(), charset: "AL32UTF8".into() }));
    assert_eq!(super::Nls::parse("english_united kingdom.we8mswin1252").map(|n| (n.territory.clone(), n.utf8())), Some(("UNITED KINGDOM".into(), false)));
    assert_eq!(super::Nls::parse(".AL32UTF8").map(|n| n.session().len()), Some(0));
    assert!(super::Nls::parse("").is_none() && super::Nls::parse("RU'; drop").is_none());
    let Some((mut sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) else { return };
    let param = |s: &mut Box<dyn Session>, p: &str| rows(s.run_limit(&format!("select value from nls_session_parameters where parameter = '{p}'"), 1, &mut |_| {}).unwrap()).rows[0][0].clone().unwrap();
    for (nls, lang, terr, dec) in [("AMERICAN_AMERICA.AL32UTF8", "AMERICAN", "AMERICA", ".,"), ("RUSSIAN_RUSSIA.CL8MSWIN1251", "RUSSIAN", "RUSSIA", ", "), ("GERMAN_GERMANY", "GERMAN", "GERMANY", ",.")] {
        sp.nls_lang = nls.into();
        let mut s = open(&sp, &pw).unwrap_or_else(|e| panic!("{nls}: {}", e.message));
        assert_eq!((param(&mut s, "NLS_LANGUAGE"), param(&mut s, "NLS_TERRITORY")), (lang.to_string(), terr.to_string()), "{nls}");
        assert_eq!(param(&mut s, "NLS_NUMERIC_CHARACTERS").replace('\u{a0}', " "), dec, "{nls}");
        let r = rows(s.run_limit("select 'Ёжик — №1' from dual", 1, &mut |_| {}).unwrap()).rows;
        assert_eq!(r[0][0].as_deref(), Some("Ёжик — №1"), "{nls}");
    }
    sp.nls_lang = "KLINGON_QONOS.AL32UTF8".into();
    let e = open(&sp, &pw).err().expect("a language Oracle doesn't know");
    assert!(e.message.starts_with("NLS_LANG «KLINGON_QONOS.AL32UTF8»") && e.message.contains("ORA-"), "{}", e.message);
}

/// Several tabs share a session: a stop is for one run. One waiting its
/// turn is skipped, the one running goes on; and what waited survives the
/// session being made anew.
#[test]
fn stop_is_for_one_run() {
    let dir = std::env::temp_dir().join(format!("zapros-test-{}", new_id()));
    std::fs::create_dir_all(&dir).unwrap();
    let sp = Spec { kind: Kind::Sqlite, database: dir.join("t.db").to_string_lossy().into_owned(), ..Default::default() };
    let slow = "with recursive c(x) as (select 1 union all select x + 1 from c where x < 2000000000) select count(*) from c";
    let stmt = |s: &str| vec![Stmt { sql: s.into(), at: 0 }];
    let (tx, rx) = crossbeam_channel::unbounded();
    let w = Worker::spawn(sp.clone(), String::new(), tx.clone(), egui::Context::default());
    w.send(Req::Run { run: 1, stmts: stmt(slow), limit: 500, go_on: false });
    wait_for(&rx, |w| matches!(w, What::Started { run: 1, .. }).then_some(()));
    w.send(Req::Run { run: 2, stmts: stmt("select 2"), limit: 500, go_on: false });
    w.send(Req::Run { run: 3, stmts: stmt("select 3"), limit: 500, go_on: false });
    // The second waits its turn: skipped, the first not touched.
    assert!(!w.cancel_run(2));
    assert_eq!(w.current(), 1);
    std::thread::sleep(Duration::from_millis(500));
    let early: Vec<What> = rx.try_iter().map(|e| e.what).collect();
    assert!(!early.iter().any(|w| matches!(w, What::Finished { run: 1, .. })), "{early:?}");
    // The first stopped: the third goes on, the second never starts.
    assert!(w.cancel_run(1));
    let mut seen = Vec::new();
    let three = wait_for(&rx, |w| {
        let r = if let What::Result { run: 3, outcome, .. } = &w { Some(rows(outcome.clone().unwrap()).rows[0][0].clone()) } else { None };
        seen.push(w);
        r
    });
    assert_eq!(three.as_deref(), Some("3"));
    assert!(seen.iter().any(|w| matches!(w, What::Finished { run: 1, cancelled: true })), "{seen:?}");
    assert!(!seen.iter().any(|w| matches!(w, What::Started { run: 2, .. } | What::Finished { run: 2, .. })), "{seen:?}");
    // Ended by force: what waited goes on in the new one (bar what was stopped).
    w.send(Req::Run { run: 4, stmts: stmt(slow), limit: 500, go_on: false });
    wait_for(&rx, |w| matches!(w, What::Started { run: 4, .. }).then_some(()));
    w.send(Req::Run { run: 6, stmts: stmt("select 6"), limit: 500, go_on: false });
    w.send(Req::Run { run: 5, stmts: stmt("select 5"), limit: 500, go_on: false });
    assert!(!w.cancel_run(5));
    // (Well into its statement, so that it does stop.)
    std::thread::sleep(Duration::from_millis(300));
    w.abandon();
    // (The old one, let go by then, must leave the queue alone.)
    std::thread::sleep(Duration::from_millis(300));
    let fresh = Worker::spawn(sp, String::new(), tx, egui::Context::default());
    fresh.take_over(&w);
    let six = wait_for(&rx, |w| match w {
        What::Started { run: 5, .. } => panic!("a stopped run started"),
        What::Result { run: 6, outcome, .. } => Some(rows(outcome.unwrap()).rows[0][0].clone()),
        _ => None,
    });
    assert_eq!(six.as_deref(), Some("6"));
    drop((w, fresh));
    std::fs::remove_dir_all(dir).ok();
}

/// A TCP relay whose links so far can be frozen: nothing more passes,
/// nothing is closed (a link a firewall dropped without a word).
fn freezing_relay(to: String) -> (u16, Arc<Mutex<Vec<Arc<std::sync::atomic::AtomicBool>>>>) {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let links: Arc<Mutex<Vec<Arc<std::sync::atomic::AtomicBool>>>> = Arc::default();
    let list = links.clone();
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let Ok(up) = std::net::TcpStream::connect(&to) else { continue };
            let frozen: Arc<std::sync::atomic::AtomicBool> = Arc::default();
            list.lock().unwrap().push(frozen.clone());
            for (mut a, mut b) in [(c.try_clone().unwrap(), up.try_clone().unwrap()), (up, c)] {
                let frozen = frozen.clone();
                std::thread::spawn(move || {
                    let mut buf = [0u8; 16384];
                    loop {
                        let n = match a.read(&mut buf) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => n,
                        };
                        while frozen.load(Ordering::Relaxed) {
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        if b.write_all(&buf[..n]).is_err() {
                            return;
                        }
                    }
                });
            }
        }
    });
    (port, links)
}

/// ClickHouse over a link that dies silently under a running query: the
/// wait doesn't hang forever, and how the query ended there is told.
/// (Not on Windows: a socket shut from aside there doesn't wake the read
/// waiting on it; Stop → force still abandons the session.)
#[cfg(not(windows))]
#[test]
fn clickhouse_dead_link_told() {
    let Some((mut sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) else { return };
    let (port, links) = freezing_relay(format!("{}:{}", sp.host, sp.port));
    (sp.host, sp.port) = ("127.0.0.1".into(), port);
    let mut s = open(&sp, &pw).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        for f in links.lock().unwrap().iter() {
            f.store(true, Ordering::Relaxed);
        }
    });
    let t0 = Instant::now();
    let e = s.run_limit("select sleepEachRow(0.5) from numbers(8) settings max_block_size = 1", 100, &mut |_| {}).unwrap_err();
    assert!(e.lost, "{e:?}");
    assert!(e.message.contains("оборвалась") || e.message.contains("broke"), "{e:?}");
    assert!(e.message.contains("успешно") || e.message.contains("fine"), "{e:?}");
    assert!(t0.elapsed() < Duration::from_secs(40), "{:?}", t0.elapsed());
    eprintln!("told: {} (after {:?})", e.message, t0.elapsed());
}

/// A session dropped silently while idle: the next run doesn't hang on it,
/// the session's made anew.
fn idle_drop(var: &str, kind: Kind) {
    let Some((mut sp, pw)) = spec(var, kind) else { return };
    let (port, links) = freezing_relay(format!("{}:{}", sp.host, sp.port));
    (sp.host, sp.port) = ("127.0.0.1".into(), port);
    let stmt = |s: &str| vec![Stmt { sql: s.into(), at: 0 }];
    let one = if kind == Kind::Oracle { "select 1 from dual" } else { "select 1" };
    let (tx, rx) = crossbeam_channel::unbounded();
    let w = Worker::spawn(sp, pw, tx, egui::Context::default());
    w.send(Req::Run { run: 1, stmts: stmt(one), limit: 500, go_on: false });
    wait_for(&rx, |w| matches!(w, What::Finished { run: 1, .. }).then_some(()));
    for f in links.lock().unwrap().iter() {
        f.store(true, Ordering::Relaxed);
    }
    std::thread::sleep(IDLE_CHECK + Duration::from_millis(500));
    let t0 = Instant::now();
    w.send(Req::Run { run: 2, stmts: stmt(one), limit: 500, go_on: false });
    let mut connecting = false;
    let r = wait_for(&rx, |w| match w {
        What::Connecting => {
            connecting = true;
            None
        }
        What::Result { run: 2, outcome, .. } => Some(outcome),
        _ => None,
    });
    assert!(r.is_ok(), "{r:?}");
    assert!(connecting, "made anew");
    assert!(t0.elapsed() < Duration::from_secs(20), "{:?}", t0.elapsed());
}

#[test]
fn postgres_idle_drop() {
    idle_drop("ZAPROS_TEST_PG", Kind::Postgres);
}

#[cfg(feature = "oracle")]
#[test]
fn oracle_idle_drop() {
    idle_drop("ZAPROS_TEST_ORA", Kind::Oracle);
}

/// A script with directives on a real server: tables made in a loop,
/// values from queries, a loop over system tables, a while asking the
/// server, dates both ways.
#[test]
fn clickhouse_script() {
    let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) else { return };
    let (tx, rx) = crossbeam_channel::unbounded();
    let w = Worker::spawn(sp, pw.into(), tx, egui::Context::default());
    let src = "-- @for i in 0 .. 2\n\
        drop table if exists zs_ev_&i;\n\
        create table zs_ev_&i (n UInt32) engine = MergeTree order by n;\n\
        insert into zs_ev_&i select number from numbers(:{(i + 1) * 10});\n\
        -- @end for\n\
        -- @set total = 0\n\
        -- @for t in (select name from system.tables where database = currentDatabase() and name like 'zs_ev_%' order by name)\n\
        -- @total += (select count() from &t)\n\
        -- @end for\n\
        -- @print('total ', total)\n\
        -- @set k = 0\n\
        -- @while (select count() from zs_ev_0 where n >= :k) > 5\n\
        -- @k += 3\n\
        -- @end while\n\
        -- @set d = 20261101 | date yyyymmdd\n\
        -- @print('k ', k, ', next day ', (select toDate(:d) + 1), ', ', d | date dd.mm.yyyy)\n\
        -- @for i in 0 .. 2\n\
        drop table zs_ev_&i;\n\
        -- @end for\n";
    let prog = crate::script::parse(src, 0, src, crate::sql::Dialect::ClickHouse, false).unwrap();
    w.send(Req::Script { run: 1, prog: Box::new(prog), vars: Box::default(), scope: None, limit: 500, go_on: false });
    let mut printed = Vec::new();
    let mut failed = Vec::new();
    wait_for(&rx, |w| match w {
        What::Note { text, .. } => {
            printed.push(text);
            None
        }
        What::ScriptError { line, msg, .. } => {
            failed.push(format!("{line}: {msg}"));
            None
        }
        What::Result { outcome: Err(f), sql, .. } => {
            failed.push(format!("{sql}: {}", f.message));
            None
        }
        What::Finished { run: 1, cancelled } => Some(cancelled),
        _ => None,
    });
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(printed, ["total 60", "k 6, next day 2026-11-02, 01.11.2026"]);
}

/// `@var x = query … @end query` and `&{x | sql}` (its text, its rows as
/// literals) on each server.
#[test]
fn query_blocks_on_real_servers() {
    for (var, kind) in [("ZAPROS_TEST_PG", Kind::Postgres), ("ZAPROS_TEST_CH", Kind::ClickHouse), ("ZAPROS_TEST_ORA", Kind::Oracle)] {
        let Some((sp, pw)) = spec(var, kind) else { continue };
        let dual = if kind == Kind::Oracle { " from dual" } else { "" };
        let day = match kind {
            Kind::ClickHouse => "toDate('2026-01-02')",
            _ => "date '2026-01-02'",
        };
        let src = format!(
            "-- @var q = query\nselect 1 as n, 'a''b' as s, {day} as d{dual}\nunion all\nselect 2, null, {day}{dual}\n-- @end query\n\
             -- @set before = (select count(*) from (&{{q | sql}}) x)\n\
             -- @print(len(q))\n\
             -- @set rows = (select count(*) from (&{{q | sql}}) x)\n\
             -- @set text = (select count(*) from (&{{q | sql text}}) x)\n\
             -- @set none = (select count(*) from (&{{q | filter it.n > 5 | sql}}) x)\n\
             -- @print(before, ' ', rows, ' ', text, ' ', none)\n"
        );
        let d = kind.dialect();
        let prog = crate::script::parse(&src, 0, &src, d, false).unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let w = Worker::spawn(sp, pw.into(), tx, egui::Context::default());
        w.send(Req::Script { run: 1, prog: Box::new(prog), vars: Box::default(), scope: None, limit: 500, go_on: false });
        let mut printed = Vec::new();
        let mut failed = Vec::new();
        wait_for(&rx, |w| match w {
            What::Note { text, .. } => {
                printed.push(text);
                None
            }
            What::ScriptError { line, msg, .. } => {
                failed.push(format!("{line}: {msg}"));
                None
            }
            What::Finished { run: 1, .. } => Some(()),
            _ => None,
        });
        assert!(failed.is_empty(), "{kind:?}: {failed:?}");
        assert_eq!(printed, ["2", "2 2 2 0"], "{kind:?}");
    }
}

/// Each database's own plan (as Ctrl+E asks it) read into steps.
#[test]
fn plans_from_real_servers() {
    let dir = std::env::temp_dir().join(format!("zapros-plans-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("p.db").to_string_lossy().into_owned(), ..Default::default() };
    let mut cases: Vec<(Spec, String, &str, Vec<&str>)> = vec![(lite, String::new(), "select * from t a join t b on b.id = a.id where a.n > 1", vec!["create table if not exists t (id integer primary key, n int)"])];
    for (v, k, q, prep) in [
        ("ZAPROS_TEST_PG", Kind::Postgres, "select c.name, count(*) from customers c join orders o on o.customer_id = c.id group by c.name", vec![]),
        ("ZAPROS_TEST_MY", Kind::MySql, "select c.name, count(*) from customers c join orders o on o.customer_id = c.id group by c.name", vec![]),
        ("ZAPROS_TEST_CH", Kind::ClickHouse, "select number % 3, count() from numbers(1000) group by 1", vec![]),
        ("ZAPROS_TEST_ORA", Kind::Oracle, "select a.dummy from dual a join dual b on b.dummy = a.dummy", vec![]),
    ] {
        if let Some((sp, pw)) = spec(v, k) {
            cases.push((sp, pw, q, prep));
        }
    }
    for (sp, pw, q, prep) in cases {
        let kind = sp.kind;
        let mut s = open(&sp, &pw).unwrap();
        for p in prep {
            s.run_limit(p, 0, &mut |_| {}).unwrap();
        }
        let stmts = crate::app::explain_stmts(vec![Stmt { sql: q.into(), at: 0 }], kind.dialect());
        let mut last = None;
        for st in &stmts {
            last = Some(s.run_limit(&st.sql, 1000, &mut |_| {}).unwrap_or_else(|e| panic!("{kind:?} {}: {}", st.sql, e.message)));
        }
        let t = rows(last.unwrap());
        let p = crate::plan::parse(&t).unwrap_or_else(|| panic!("{kind:?}: not read: {t:?}"));
        assert!(p.nodes.len() >= 2, "{kind:?}: {p:?}");
        assert!(p.nodes.iter().all(|n| !n.op.is_empty()), "{kind:?}: {p:?}");
        let joins_or_groups = p.nodes.iter().any(|n| matches!(crate::plan::kind(&n.op), crate::plan::Kind::Join | crate::plan::Kind::Sort));
        assert!(joins_or_groups || kind == Kind::Sqlite, "{kind:?}: {:?}", p.nodes.iter().map(|n| &n.op).collect::<Vec<_>>());
        eprintln!("{kind:?}: {:?}", p.nodes.iter().map(|n| format!("{}{} {}", "  ".repeat(n.depth), n.op, n.object)).collect::<Vec<_>>());
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Primary and foreign keys, as each server declares them.
#[test]
fn keys_from_real_servers() {
    let dir = std::env::temp_dir().join(format!("zapros-keys-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("k.db").to_string_lossy().into_owned(), ..Default::default() };
    let mut s = open(&lite, "").unwrap();
    for q in ["create table p (pid integer primary key, n text)", "create table c (id integer primary key, p_ref int references p, x int)"] {
        s.run_limit(q, 0, &mut |_| {}).unwrap();
    }
    let k = s.keys().unwrap();
    let fk = k.iter().find(|c| c.is_fk()).expect("sqlite fk");
    assert_eq!((fk.table.as_str(), fk.cols.clone(), fk.ref_table.as_str(), fk.ref_cols.clone()), ("c", vec!["p_ref".to_string()], "p", vec!["pid".to_string()]), "{k:?}");
    assert!(k.iter().any(|c| !c.is_fk() && c.table == "p" && c.cols == ["pid"]), "{k:?}");
    drop(s);
    std::fs::remove_dir_all(&dir).ok();
    for (v, kind) in [("ZAPROS_TEST_PG", Kind::Postgres), ("ZAPROS_TEST_MY", Kind::MySql)] {
        let Some((sp, pw)) = spec(v, kind) else { continue };
        let k = open(&sp, &pw).unwrap().keys().unwrap();
        let fk = k.iter().find(|c| c.is_fk() && c.table == "orders" && c.ref_table == "customers").unwrap_or_else(|| panic!("{kind:?}: {k:?}"));
        assert_eq!((fk.cols.clone(), fk.ref_cols.clone()), (vec!["customer_id".to_string()], vec!["id".to_string()]), "{kind:?}");
        assert!(k.iter().any(|c| !c.is_fk() && c.table == "customers" && c.cols == ["id"]), "{kind:?}: {k:?}");
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        for q in ["drop table zk_c", "drop table zk_p"] {
            s.run_limit(q, 0, &mut |_| {}).ok();
        }
        for q in ["create table zk_p (pid number primary key)", "create table zk_c (id number primary key, p_ref number references zk_p)"] {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        let k = s.keys();
        for q in ["drop table zk_c", "drop table zk_p"] {
            s.run_limit(q, 0, &mut |_| {}).ok();
        }
        let k = k.unwrap();
        let fk = k.iter().find(|c| c.is_fk() && c.table == "ZK_C").unwrap_or_else(|| panic!("{k:?}"));
        assert_eq!((fk.cols.clone(), fk.ref_table.as_str(), fk.ref_cols.clone()), (vec!["P_REF".to_string()], "ZK_P", vec!["PID".to_string()]));
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) {
        let k = open(&sp, &pw).unwrap().keys().unwrap();
        eprintln!("clickhouse: {:?}", k.iter().take(4).collect::<Vec<_>>());
        assert!(k.iter().all(|c| !c.is_fk() && !c.cols.is_empty()), "{k:?}");
    }
}

/// Errors made plain with what the code and the schema say, on real
/// servers (each made to happen); one not made plain passed on as it is.
#[test]
fn plain_hints_on_real_servers() {
    use crate::db::errors::understand;
    use crate::sql::Dialect;
    crate::i18n::set_ru(true);
    let dir = std::env::temp_dir().join(format!("zapros-hints-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("h.db").to_string_lossy().into_owned(), ..Default::default() };
    // (setup, [(statement, words the hint (or, "=" first, the whole text) must hold)])
    type Case<'a> = (&'a str, &'a [&'a str]);
    // (… and the statements putting it all away after: other tests see
    // the same schemas.)
    let away: [(Kind, &[&str]); 4] = [
        (Kind::Postgres, &["drop table if exists zh_c, zh_p, zh_d"]),
        (Kind::Oracle, &["begin for t in (select table_name from user_tables where table_name in ('ZH_C', 'ZH_P', 'ZH_D')) loop execute immediate 'drop table ' || t.table_name || ' cascade constraints'; end loop; for s in (select sequence_name from user_sequences where sequence_name = 'ZH_S') loop execute immediate 'drop sequence zh_s'; end loop; end;"]),
        (Kind::MySql, &["set foreign_key_checks = 0", "drop table if exists zh_c, zh_p, zh_d", "set foreign_key_checks = 1"]),
        (Kind::ClickHouse, &["drop table if exists zh_d", "drop table if exists zh_e"]),
    ];
    let all: Vec<(Option<(Spec, String)>, Dialect, Vec<&str>, Vec<Case>)> = vec![
        (
            spec("ZAPROS_TEST_PG", Kind::Postgres),
            Dialect::Postgres,
            vec!["drop table if exists zh_c, zh_p, zh_d", "create table zh_p(id int primary key)", "create table zh_c(id int primary key, p_id int constraint zh_c_fk references zh_p(id), name text not null, code varchar(3))", "create table zh_d(a int, b int, c int)"],
            vec![
                ("select a, b, count(*) from zh_d group by a", &["Не в GROUP BY", "b"]),
                ("select id from zh_c c join zh_p p on p.id = c.p_id", &["«c» (zh_c)", "«p» (zh_p)"]),
                ("insert into zh_d (a, b) select 1, 2, 3", &["В списке колонок 2", "значений 3"]),
                ("insert into zh_c (id, p_id) values (1, null)", &["«name» нет в списке INSERT"]),
                ("insert into zh_c (id, name, code) values (2, 'x', 'abcd')", &["вмещает 3"]),
                ("create table zh_d(x int)", &["IF NOT EXISTS"]),
                ("set statement_timeout = 'abc'", &["=22023"]),
            ],
        ),
        (
            spec("ZAPROS_TEST_ORA", Kind::Oracle),
            Dialect::Oracle,
            vec![
                "begin for t in (select table_name from user_tables where table_name in ('ZH_C', 'ZH_P', 'ZH_D')) loop execute immediate 'drop table ' || t.table_name || ' cascade constraints'; end loop; end;",
                "create table zh_p(id number primary key)",
                "create table zh_c(id number primary key, p_id number, name varchar2(10) not null, code varchar2(3), constraint zh_c_fk foreign key (p_id) references zh_p(id))",
                "create table zh_d(a number, b number, c number)",
            ],
            vec![
                ("select a, b, count(*) from zh_d group by a", &["Не в GROUP BY", "b"]),
                ("select id from zh_c c join zh_p p on p.id = c.p_id", &["«c» (zh_c)", "«p» (zh_p)"]),
                ("insert into zh_d select 1, 2 from dual", &["3", "2", "Не хватает: C"]),
                ("insert into zh_c (id, p_id, name) values (1, 99, 'x')", &["ZH_C.P_ID → ZH_P.ID", "нет строки"]),
                ("insert into zh_c (id, p_id) values (2, null)", &["«NAME» нет в списке INSERT"]),
                ("insert into zh_c (id, name, code) values (3, 'x', 'abcd')", &["Длина значения 4", "вмещает 3"]),
                ("create table zh_d(x number)", &["CREATE OR REPLACE"]),
                ("create sequence zh_s increment by 0", &["=ORA-04002"]),
            ],
        ),
        (
            spec("ZAPROS_TEST_MY", Kind::MySql),
            Dialect::MySql,
            vec!["set foreign_key_checks = 0", "drop table if exists zh_c, zh_p, zh_d", "set foreign_key_checks = 1", "create table zh_p(id int primary key)", "create table zh_c(id int primary key, p_id int, name varchar(10) not null, code varchar(3), constraint zh_c_fk foreign key (p_id) references zh_p(id))", "create table zh_d(a int, b int, c int)", "set session sql_mode = 'ONLY_FULL_GROUP_BY,STRICT_ALL_TABLES'"],
            vec![
                ("select a, b, count(*) from zh_d group by a", &["Не в GROUP BY", "b"]),
                ("select id from zh_c c join zh_p p on p.id = c.p_id", &["«c» (zh_c)", "«p» (zh_p)"]),
                ("insert into zh_d select 1, 2", &["3", "2", "Не хватает: c"]),
                ("insert into zh_c (id, p_id) values (1, null)", &["«name» нет в списке INSERT"]),
                ("create table zh_d(x int)", &["IF NOT EXISTS"]),
            ],
        ),
        (
            spec("ZAPROS_TEST_CH", Kind::ClickHouse),
            Dialect::ClickHouse,
            vec!["drop table if exists zh_d", "drop table if exists zh_e", "create table zh_d(a UInt32, b UInt32, c UInt32) engine = Memory", "create table zh_e(a UInt32, name String) engine = Memory"],
            vec![
                ("select a, name, count() from zh_e group by a", &["name"]),
                ("insert into zh_d select 1, 2", &["3", "2", "Не хватает: c"]),
            ],
        ),
        (
            Some((lite, String::new())),
            Dialect::Sqlite,
            vec!["pragma foreign_keys = on", "create table zh_p(id integer primary key)", "create table zh_c(id integer primary key, p_id int references zh_p(id), name text not null)", "create table zh_d(a int, b int, c int)"],
            vec![
                ("select id from zh_c c join zh_p p on p.id = c.p_id", &["«c» (zh_c)", "«p» (zh_p)"]),
                ("insert into zh_d values (1, 2)", &["3", "2"]),
                ("insert into zh_c (id, p_id, name) values (1, 99, 'x')", &["zh_c.p_id → zh_p.id"]),
                ("insert into zh_c (id, p_id) values (2, null)", &["«name» нет в списке INSERT"]),
                ("create table zh_d(x int)", &["IF NOT EXISTS"]),
            ],
        ),
    ];
    for (sp, d, setup, cases) in all {
        let Some((sp, pw)) = sp else { continue };
        let kind = sp.kind;
        let mut s = open(&sp, &pw).unwrap();
        for q in &setup {
            s.run_limit(q, 10, &mut |_| {}).unwrap_or_else(|e| panic!("{kind:?} {q}: {e:?}"));
        }
        let rels = s.relations(&[]).unwrap();
        let keys = s.keys().unwrap_or_default();
        let clean = |s: &mut Box<dyn Session>| {
            for (k, qs) in &away {
                if *k == kind {
                    for q in qs.iter() {
                        let _ = s.run_limit(q, 10, &mut |_| {});
                    }
                }
            }
        };
        let mut failed = None;
        for (q, want) in &cases {
            let f = match s.run_limit(q, 10, &mut |_| {}) {
                Err(f) => f,
                Ok(o) => {
                    failed = Some(format!("{kind:?} {q}: no error ({o:?})"));
                    break;
                }
            };
            let (p, _) = understand(&f.message, f.at, q, &rels, &keys, d);
            for w in want.iter() {
                let ok = match w.strip_prefix('=') {
                    // Not made plain: the server's own first line.
                    Some(start) => !p.known && p.text.contains(start) && p.hint.is_none(),
                    None => p.known && p.hint.as_deref().is_some_and(|h| h.contains(w)),
                };
                if !ok {
                    failed = Some(format!("{kind:?} {q}: wanted «{w}» in {p:?}\n{}", f.message));
                }
            }
            if failed.is_some() {
                break;
            }
        }
        clean(&mut s);
        if let Some(f) = failed {
            panic!("{f}");
        }
        eprintln!("plain hints: {kind:?}, {} cases", cases.len());
    }
}

/// A table's card from each server: columns with NULL, default, comment;
/// rows, size, partitions; a view's a view.
#[test]
fn about_from_real_servers() {
    let dir = std::env::temp_dir().join(format!("zapros-about-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("a.db").to_string_lossy().into_owned(), ..Default::default() };
    type Case<'a> = (Option<(Spec, String)>, &'a [&'a str], &'a [&'a str], usize);
    let cases: [Case; 5] = [
        (Some((lite, String::new())), &["drop view if exists zab_v", "drop table if exists zab"], &["create table zab (id int not null, kind text default 'a')", "insert into zab values (1, 'a'), (2, 'b'), (3, 'c')", "create view zab_v as select * from zab"], 0),
        (
            spec("ZAPROS_TEST_PG", Kind::Postgres),
            &["drop view if exists zab_v", "drop table if exists zab"],
            &[
                "create table zab (id int not null, kind text default 'a') partition by range (id)",
                "create table zab_1 partition of zab for values from (0) to (10)",
                "create table zab_2 partition of zab for values from (10) to (20)",
                "insert into zab values (1, 'a'), (2, 'b'), (13, 'c')",
                "comment on table zab is 'the table'",
                "comment on column zab.kind is 'the kind'",
                "create view zab_v as select * from zab",
                "analyze zab_1",
                "analyze zab_2",
            ],
            2,
        ),
        (
            spec("ZAPROS_TEST_MY", Kind::MySql),
            &["drop view if exists zab_v", "drop table if exists zab"],
            &[
                "create table zab (id int not null, kind varchar(10) default 'a' comment 'the kind') comment 'the table' partition by hash (id) partitions 2",
                "insert into zab values (1, 'a'), (2, 'b'), (3, 'c')",
                "create view zab_v as select * from zab",
                "analyze table zab",
            ],
            2,
        ),
        (
            spec("ZAPROS_TEST_CH", Kind::ClickHouse),
            &["drop table if exists zab_v", "drop table if exists zab"],
            &[
                "create table zab (id Int32, kind Nullable(String) default 'a' comment 'the kind') engine = MergeTree order by id partition by id % 2 comment 'the table'",
                "insert into zab values (1, 'a'), (2, 'b'), (3, 'c')",
                "create view zab_v as select * from zab",
            ],
            2,
        ),
        (
            spec("ZAPROS_TEST_ORA", Kind::Oracle),
            &["begin execute immediate 'drop view zab_v'; exception when others then null; end;", "begin execute immediate 'drop table zab purge'; exception when others then null; end;"],
            &[
                "create table zab (id number not null, kind varchar2(10) default 'a') partition by range (id) (partition p1 values less than (10), partition p2 values less than (20))",
                "insert into zab select level, 'a' from dual connect by level <= 3",
                "comment on table zab is 'the table'",
                "comment on column zab.kind is 'the kind'",
                "create view zab_v as select * from zab",
                "begin dbms_stats.gather_table_stats(user, 'ZAB'); end;",
            ],
            2,
        ),
    ];
    for (sp, away, make, parts) in cases {
        let Some((sp, pw)) = sp else { continue };
        let kind = sp.kind;
        let mut s = open(&sp, &pw).unwrap();
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).unwrap_or_else(|e| panic!("{kind:?} {q}: {}", e.message));
        }
        let made: Vec<_> = make.iter().map(|q| s.run_limit(q, 0, &mut |_| {}).err().map(|e| format!("{kind:?} {q}: {}", e.message))).collect();
        // (The schema and names as the hints have them.)
        let rels = s.relations(&[]);
        let of = |s: &mut Box<dyn Session>, n: &str| {
            let r = rels.as_ref().ok()?.iter().find(|r| r.name.eq_ignore_ascii_case(n))?;
            Some(s.about(&r.schema, &r.name))
        };
        let (t, v) = (of(&mut s, "zab"), of(&mut s, "zab_v"));
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).ok();
        }
        assert!(made.iter().all(Option::is_none), "{made:?}");
        let (t, v) = (t.unwrap().unwrap_or_else(|e| panic!("{kind:?}: {}", e.message)), v.unwrap().unwrap_or_else(|e| panic!("{kind:?} view: {}", e.message)));
        eprintln!("{kind:?}: {t:?}");
        assert!(!t.view && v.view, "{kind:?}");
        assert_eq!((t.rows, t.parts, t.cols.len(), v.cols.len()), (Some(3), parts, 2, 2), "{kind:?}");
        assert!(!t.cols[0].nullable && t.cols[1].nullable, "{kind:?}: {t:?}");
        assert!(t.cols[1].default.contains('a'), "{kind:?}: {t:?}");
        if kind != Kind::Sqlite {
            assert_eq!((t.comment.as_str(), t.cols[1].comment.as_str()), ("the table", "the kind"), "{kind:?}");
            assert!(t.bytes.is_some_and(|b| b > 0), "{kind:?}: {t:?}");
        }
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Someone who may only read and add: told so when the lock's asked off.
/// (`admin`: who can make that user; gone afterwards.)
fn rights_told(admin: &Spec, pw: &str, make: &[&str], table: (&str, &str), undo: &[&str]) {
    let Ok(mut a) = open(admin, pw) else { return };
    for q in undo {
        a.run_limit(q, 0, &mut |_| {}).ok();
    }
    for q in make {
        a.run_limit(q, 0, &mut |_| {}).unwrap_or_else(|e| panic!("{q}: {e:?}"));
    }
    let t = open(&Spec { user: "zap_reader".into(), ..admin.clone() }, "zap_reader").unwrap().edit_target(Some(table.0), table.1);
    for q in undo {
        a.run_limit(q, 0, &mut |_| {}).unwrap();
    }
    let t = t.unwrap();
    assert!(t.insert && !t.update && !t.delete, "{:?}: {t:?}", admin.kind);
}

/// A result's rows changed: the lock's question, the statements, the
/// commit; nothing left of one that fails.
#[allow(clippy::too_many_lines)]
fn changes_rows(kind: Kind, sp: &Spec, pw: &str, make: &[&str], table: &str, values: [&str; 4]) {
    use crate::edit::{self, New};
    let quiet = |s: &mut dyn Session, q: &str| s.run_limit(q, 100, &mut |_| {}).unwrap_or_else(|e| panic!("{kind:?} {q}: {e:?}"));
    let mut s = open(sp, pw).unwrap();
    s.set_auto(true);
    let drop = format!("drop table {table}");
    s.run_limit(&drop, 0, &mut |_| {}).ok();
    for q in make {
        quiet(&mut *s, q);
    }
    let sql = format!("select * from {table} order by 1");
    let d = kind.dialect();
    let stop = std::sync::atomic::AtomicBool::new(false);
    let plain = edit::plain(&sql, d).unwrap();
    let target = s.edit_target(plain.schema.as_deref(), &plain.table).unwrap_or_else(|e| panic!("{kind:?}: {e:?}"));
    let shown = rows(quiet(&mut *s, &sql));
    let fit = edit::fit(kind, &plain, &shown.cols, target).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
    assert!(fit.insert && fit.update && fit.delete, "{kind:?}: {:?}", fit.notes);
    let first = (plain.schema.clone(), plain.table.clone(), fit.target.schema.clone());
    let mut e = edit::Edit::new(1, "c".into(), String::new());
    e.fit = Some(fit);
    // Row 1: every other column changed; row 2 deleted; one row added with
    // all of them, one with what it must have.
    for c in 1..5 {
        e.set_old(0, c, &shown.rows[0][c], Some(values[c - 1].to_string()));
    }
    e.drafts.gone.insert(1);
    let k = e.add_row(shown.cols.len());
    e.put_new(k, 1, &[0, 1, 2, 3, 4], &[values.iter().map(|v| Some(v.to_string())).collect()], true);
    let auto = e.col(0).unwrap().auto;
    if !auto {
        e.drafts.new[k][0] = New::Text("50".into());
    }
    let k = e.add_row(shown.cols.len());
    e.drafts.new[k][1] = New::Text("only".into());
    if !auto {
        e.drafts.new[k][0] = New::Text("51".into());
    }
    assert!(e.check().is_none(), "{kind:?}: {:?}", e.check());
    let ops = |e: &edit::Edit, shown: &Table| e.fit.as_ref().unwrap().ops(&shown.rows, &e.drafts).into_iter().map(|o| o.1).collect::<Vec<_>>();
    let o = ops(&e, &shown);
    let back = apply_edit(&mut *s, &o, &first, kind, true, &stop).unwrap_or_else(|(k, f)| panic!("{kind:?}: {} {:?}", f.message, k.map(|k| &o[k].sql)));
    assert_eq!(back.len(), 4);
    let now = rows(quiet(&mut *s, &sql));
    assert_eq!(now.rows.len(), 4, "{kind:?}: {:?}", now.rows);
    let same = |got: &Vec<Option<String>>| {
        assert_eq!(got[1].as_deref(), Some(values[0]), "{kind:?}");
        assert!(got[2].as_deref().unwrap().starts_with(values[1]), "{kind:?}: {got:?}");
        assert!(got[3].as_deref().unwrap().starts_with(values[2]), "{kind:?}: {got:?}");
        assert!(got[4].as_deref().unwrap().starts_with(&values[3][..19]), "{kind:?}: {got:?}");
    };
    same(&now.rows[0]);
    let added = now.rows.iter().find(|r| r[0] != now.rows[0][0] && r[1].as_deref() == Some(values[0])).expect("added");
    same(added);
    if kind != Kind::ClickHouse {
        // What's given back is what's there.
        assert_eq!(back[1].as_ref(), Some(&now.rows[0]), "{kind:?}");
        assert_eq!(back[2].as_ref(), Some(added), "{kind:?}");
        assert!(now.rows.contains(back[3].as_ref().unwrap()), "{kind:?}");
    }
    // The old rows are gone from the table: nothing's written, the good
    // change before it neither.
    let mut e2 = edit::Edit::new(2, "c".into(), String::new());
    e2.fit = e.fit.clone();
    e2.set_old(1, 1, &shown.rows[1][1], Some("ghost".into()));
    let mut o = vec![ops(&{
        let mut x = edit::Edit::new(3, "c".into(), String::new());
        x.fit = e.fit.clone();
        x.set_old(0, 1, &now.rows[0][1], Some("half".into()));
        x
    }, &now).remove(0)];
    o.extend(ops(&e2, &shown));
    let (k, f) = apply_edit(&mut *s, &o, &first, kind, true, &stop).unwrap_err();
    assert_eq!(k, Some(1), "{kind:?}: {}", f.message);
    assert_eq!(rows(quiet(&mut *s, &sql)).rows, now.rows, "{kind:?}");
    if kind.transactions() {
        // By hand: a change of the user's own stays through a failure.
        s.set_auto(false);
        let own = format!("update {table} set {} = 'mine' where {} = {}", edit::ident(kind, &now.cols[1].name), edit::ident(kind, &now.cols[0].name), now.rows[3][0].as_deref().unwrap());
        s.tx_before(&own).unwrap();
        let r = s.run_limit(&own, 0, &mut |_| {});
        s.tx_after(&own, r.is_ok());
        r.unwrap();
        assert!(s.pending());
        apply_edit(&mut *s, &o, &first, kind, false, &stop).unwrap_err();
        assert!(s.pending(), "{kind:?}");
        let got = rows(quiet(&mut *s, &sql));
        assert_eq!(got.rows[3][1].as_deref(), Some("mine"), "{kind:?}");
        assert_eq!(got.rows[0], now.rows[0], "{kind:?}");
        // The commit that goes through takes it along.
        apply_edit(&mut *s, &o[..1], &first, kind, false, &stop).unwrap();
        assert!(!s.pending(), "{kind:?}");
        s.set_auto(true);
        let got = rows(quiet(&mut *open(sp, pw).unwrap(), &sql));
        assert_eq!((got.rows[3][1].as_deref(), got.rows[0][1].as_deref()), (Some("mine"), Some("half")), "{kind:?}");
    }
    quiet(&mut *s, &drop);
}

#[test]
fn result_rows_changed_on_servers() {
    let dir = std::env::temp_dir().join(format!("zapros-edit-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("e.db").to_string_lossy().into_owned(), ..Default::default() };
    let vals = ["it's \\ «ё»", "12.5", "2024-03-01", "2024-03-01 10:20:30"];
    changes_rows(Kind::Sqlite, &lite, "", &["create table zap_edit (id integer primary key, name text not null, qty numeric, day date, at text default 'x')", "insert into zap_edit values (1, 'a', 1, '2020-01-01', null), (2, 'b', null, null, null), (3, 'c', 3.5, null, 'z')"], "zap_edit", vals);
    let ro = open(&Spec { read_only: true, ..lite.clone() }, "").unwrap().run_limit("select 1", 1, &mut |_| {});
    assert!(ro.is_ok());
    std::fs::remove_dir_all(&dir).ok();
    if let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        changes_rows(
            Kind::Postgres,
            &sp,
            &pw,
            &["create table \"Zap Edit\" (id int generated always as identity primary key, \"Order\" text not null, qty numeric(10,2), day date, at timestamptz default now(), twice numeric generated always as (qty * 2) stored, j json)", "insert into \"Zap Edit\" (\"Order\", qty, day) values ('a', 1, '2020-01-01'), ('b', null, null), ('c', 3.5, null)"],
            "\"Zap Edit\"",
            vals,
        );
        // No key: by every column, a row with a twin refused.
        let mut s = open(&sp, &pw).unwrap();
        s.run_limit("create table zap_twins (a int, b json)", 0, &mut |_| {}).unwrap();
        s.run_limit("insert into zap_twins values (1, '{}'), (1, '{}'), (2, null)", 0, &mut |_| {}).unwrap();
        let t = s.edit_target(None, "zap_twins").unwrap();
        assert!(t.key.is_empty());
        let shown = rows(s.run_limit("select * from zap_twins order by a", 10, &mut |_| {}).unwrap());
        let f = crate::edit::fit(Kind::Postgres, &crate::edit::plain("select * from zap_twins", Kind::Postgres.dialect()).unwrap(), &shown.cols, t).unwrap();
        let stop = std::sync::atomic::AtomicBool::new(false);
        let first = (None, "zap_twins".to_string(), f.target.schema.clone());
        let del = |r: usize| f.ops(&shown.rows, &crate::edit::Drafts { gone: [r].into(), ..Default::default() }).into_iter().map(|o| o.1).collect::<Vec<_>>();
        let (_, m) = apply_edit(&mut *s, &del(0), &first, Kind::Postgres, true, &stop).unwrap_err();
        assert!(m.message.contains("(2)"), "{m:?}");
        apply_edit(&mut *s, &del(2), &first, Kind::Postgres, true, &stop).unwrap();
        // The name leads elsewhere now: not written there.
        let (_, m) = apply_edit(&mut *s, &del(0), &(None, "zap_twins".into(), "other".into()), Kind::Postgres, true, &stop).unwrap_err();
        assert!(m.message.contains("other"));
        let n = rows(s.run_limit("select count(*) from zap_twins", 1, &mut |_| {}).unwrap());
        assert_eq!(n.rows[0][0].as_deref(), Some("2"));
        // Rights: another role sees, changes one column, no more.
        for q in ["drop role if exists zap_reader", "create role zap_reader", "grant select, update (a) on zap_twins to zap_reader", "set role zap_reader"] {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        let t = s.edit_target(None, "zap_twins").unwrap();
        assert!(!t.insert && t.update && !t.delete && t.cols[0].upd && !t.cols[1].upd, "{t:?}");
        for q in ["reset role", "drop owned by zap_reader", "drop role zap_reader", "drop table zap_twins", "set default_transaction_read_only = on"] {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        assert!(s.edit_target(None, "orders").is_err(), "a read-only session");
        assert!(open(&sp, &pw).unwrap().edit_target(Some("pg_catalog"), "pg_class").is_ok_and(|t| !t.insert && !t.update && !t.delete));
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_MY", Kind::MySql) {
        changes_rows(Kind::MySql, &sp, &pw, &["create table zap_edit (id int auto_increment primary key, name varchar(50) not null, qty decimal(10,2), day date, `at` datetime default current_timestamp, twice decimal(10,2) as (qty * 2))", "insert into zap_edit (name, qty, day) values ('a', 1, '2020-01-01'), ('b', null, null), ('c', 3.5, null)"], "zap_edit", vals);
        let root = Spec { user: "root".into(), ..sp };
        rights_told(&root, &pw, &["create table shop.zap_rights (id int primary key)", "create user zap_reader identified by 'zap_reader'", "grant select, insert on shop.zap_rights to zap_reader"], ("shop", "zap_rights"), &["drop user if exists zap_reader", "drop table if exists shop.zap_rights"]);
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) {
        changes_rows(Kind::ClickHouse, &sp, &pw, &["create table zap_edit (id UInt32, name String, qty Nullable(Float32), day Nullable(Date), at DateTime('UTC') default now()) engine = MergeTree order by id", "insert into zap_edit (id, name, qty, day) values (1, 'a', 1.1, '2020-01-01'), (2, 'b', null, null), (3, 'c', 3.5, null)"], "zap_edit", vals);
        rights_told(&sp, &pw, &["create table default.zap_rights (id Int32) engine = MergeTree order by id", "create user zap_reader identified by 'zap_reader'", "grant select, insert on default.zap_rights to zap_reader"], ("default", "zap_rights"), &["drop user if exists zap_reader", "drop table if exists default.zap_rights"]);
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        changes_rows(Kind::Oracle, &sp, &pw, &["create table zap_edit (id number(9) generated always as identity primary key, name varchar2(50) not null, qty number(10,2), day date, at timestamp with time zone default systimestamp, txt clob)", "insert into zap_edit (name, qty, day) select column_value, 1, date '2020-01-01' from table(sys.odcivarchar2list('a', 'b', 'c'))"], "zap_edit", ["it's \\ «ё»", "12.5", "2024-03-01", "2024-03-01 10:20:30 +03:00"]);
        // A long text (past what a literal holds); a table by its synonym.
        let mut s = open(&sp, &pw).unwrap();
        for q in ["create table zap_long (id number primary key, txt clob)", "insert into zap_long values (1, null)", "create synonym zap_syn for zap_long"] {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        let long = "ж'".repeat(6000);
        let t = s.edit_target(None, "ZAP_SYN").unwrap();
        assert_eq!((t.table.as_str(), t.key.clone()), ("ZAP_LONG", vec!["ID".to_string()]));
        let shown = rows(s.run_limit("select * from zap_syn", 10, &mut |_| {}).unwrap());
        let f = crate::edit::fit(Kind::Oracle, &crate::edit::plain("select * from zap_syn", Kind::Oracle.dialect()).unwrap(), &shown.cols, t).unwrap();
        let o: Vec<_> = f.ops(&shown.rows, &crate::edit::Drafts { cells: [((0, 1), Some(long.clone()))].into(), ..Default::default() }).into_iter().map(|o| o.1).collect();
        let back = apply_edit(&mut *s, &o, &(None, "ZAP_SYN".into(), f.target.schema.clone()), Kind::Oracle, true, &std::sync::atomic::AtomicBool::new(false)).unwrap();
        assert_eq!(back[0].as_ref().unwrap()[1].as_deref(), Some(long.as_str()));
        for q in ["drop synonym zap_syn", "drop table zap_long purge"] {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        // Another's table: what's granted.
        if std::env::var("ZAPROS_TEST_ORA_OTHER").is_ok() {
            let r = s.run_limit("select owner, table_name from all_tables where owner = 'SHOP' and rownum = 1", 1, &mut |_| {}).map(rows).unwrap();
            if let Some(r) = r.rows.first() {
                let t = s.edit_target(r[0].as_deref(), r[1].as_deref().unwrap());
                let has = rows(s.run_limit(&format!("select count(*) from all_tab_privs where table_schema = 'SHOP' and table_name = '{}' and privilege = 'DELETE'", r[1].as_deref().unwrap()), 1, &mut |_| {}).unwrap());
                println!("{r:?}: {:?}, DELETE granted {:?}", t.as_ref().map(|t| (t.insert, t.update, t.delete)), has.rows[0][0]);
                assert!(t.is_ok());
            }
        }
    }
}

/// A password's term told and the password changed, as a plain user
/// `zap_pw` made for it (and gone afterwards).
#[test]
fn passwords_run_out_and_change() {
    use crate::pw::{Info, Term, expired};
    const DAY: i64 = 86400;
    let run = |sp: &Spec, pw: &str, qs: &[&str]| {
        let mut s = open(sp, pw).unwrap_or_else(|e| panic!("{:?}: {e:?}", sp.kind));
        s.set_auto(true);
        for q in qs {
            s.run_limit(q, 0, &mut |_| {}).unwrap_or_else(|e| panic!("{:?} {q}: {e:?}", sp.kind));
        }
    };
    let quiet = |sp: &Spec, pw: &str, q: &str| open(sp, pw).unwrap().run_limit(q, 0, &mut |_| {}).map(|_| ()).ok();
    let info = |sp: &Spec, pw: &str| open(sp, pw).unwrap_or_else(|e| panic!("{:?}: {e:?}", sp.kind)).password().unwrap();
    let near = |i: Info, days: i64| assert!(i.known && i.left.is_some_and(|l| (l - days * DAY).abs() < 2 * 3600), "{days}: {i:?}");
    // (Quotes, a backslash, letters of another alphabet.)
    const ODD: &str = "N'ew\\ 1_Ж";
    // (Every sign a made-up one may have: taken, and good for a login.)
    let signs = format!("Aa1{}", std::str::from_utf8(crate::pw::SIGNS).unwrap());
    let all_signs = |sp: &Spec, old: &str| {
        renew(sp, old, &signs, Term::Keep).unwrap_or_else(|e| panic!("{:?}: {e:?}", sp.kind));
        open(sp, &signs).unwrap_or_else(|e| panic!("{:?}: {e:?}", sp.kind));
    };
    if let Some((admin, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        let me = Spec { user: "zap_pw".into(), read_only: true, ..admin.clone() };
        quiet(&admin, &pw, "drop role if exists zap_pw");
        run(&admin, &pw, &["create role zap_pw login password 'old' valid until 'infinity'"]);
        let i = info(&me, "old");
        assert!(i.known && i.left.is_none() && !i.term, "{i:?}");
        run(&admin, &pw, &["do $$ begin execute format('alter role zap_pw valid until %L', now() + interval '5 days'); end $$"]);
        near(info(&me, "old"), 5);
        renew(&me, "old", ODD, Term::Keep).unwrap();
        near(info(&me, ODD), 5);
        // (Where the server asks for it at all: trust takes any.)
        assert!(open(&me, "old").is_err(), "the old one's gone");
        assert!(renew(&me, "old", "x", Term::Keep).is_err());
        // The term: an administrator's.
        assert!(renew(&me, ODD, "x", Term::Days(90)).is_err());
        run(&admin, &pw, &["alter role zap_pw superuser"]);
        assert!(info(&me, ODD).term);
        renew(&me, ODD, "new2", Term::Days(90)).unwrap();
        near(info(&me, "new2"), 90);
        renew(&me, "new2", "new3", Term::Never).unwrap();
        assert!(info(&me, "new3").left.is_none());
        all_signs(&me, "new3");
        run(&admin, &pw, &["drop role zap_pw"]);
    }
    if let Some((app, pw)) = spec("ZAPROS_TEST_MY", Kind::MySql) {
        let admin = Spec { user: "root".into(), ..app };
        let me = Spec { user: "zap_pw".into(), database: String::new(), ..admin.clone() };
        quiet(&admin, &pw, "drop user if exists zap_pw");
        run(&admin, &pw, &["create user zap_pw identified by 'old' password expire interval 5 day"]);
        assert!(!info(&me, "old").known, "a plain user isn't told");
        run(&admin, &pw, &["grant select on mysql.* to zap_pw"]);
        near(info(&me, "old"), 5);
        renew(&me, "old", ODD, Term::Keep).unwrap();
        assert!(open(&me, "old").is_err());
        run(&admin, &pw, &["alter user zap_pw password require current"]);
        renew(&me, ODD, "new2", Term::Keep).unwrap();
        run(&admin, &pw, &["alter user zap_pw password expire"]);
        let e = open(&me, "new2").err().unwrap();
        assert!(expired(&e.message), "{e:?}");
        let e = renew(&me, "wrong", "new3", Term::Keep).unwrap_err();
        assert!(!expired(&e.message), "{e:?}");
        renew(&me, "new2", "new3", Term::Keep).unwrap();
        run(&admin, &pw, &["revoke select on mysql.* from zap_pw", "alter user zap_pw password expire never"]);
        let i = info(&me, "new3");
        assert!(i.known && i.left.is_none(), "{i:?}");
        all_signs(&me, "new3");
        run(&admin, &pw, &["drop user zap_pw"]);
    }
    if let Some((admin, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) {
        let me = Spec { user: "zap_pw".into(), ..admin.clone() };
        run(&admin, &pw, &["drop user if exists zap_pw", "create user zap_pw identified by 'old'"]);
        assert!(!info(&me, "old").known, "a plain user isn't told");
        let e = renew(&me, "old", "x", Term::Keep).unwrap_err();
        assert!(e.message.contains("ALTER USER"), "{e:?}");
        run(&admin, &pw, &["grant show users, alter user on *.* to zap_pw"]);
        let i = info(&me, "old");
        assert!(i.known && i.left.is_none() && i.term, "{i:?}");
        renew(&me, "old", ODD, Term::Days(5)).unwrap();
        near(info(&me, ODD), 5);
        // Its term stays when the password changes.
        renew(&me, ODD, "new2", Term::Keep).unwrap();
        near(info(&me, "new2"), 5);
        assert!(open(&me, ODD).is_err());
        renew(&me, "new2", "new3", Term::Never).unwrap();
        assert!(info(&me, "new3").left.is_none());
        all_signs(&me, "new3");
        // What its headers would spoil.
        renew(&me, &signs, " a:b=?c ", Term::Keep).unwrap();
        assert!(open(&me, " a:b=?c ").unwrap().ping());
        run(&admin, &pw, &["drop user zap_pw"]);
    }
    if let Some((app, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let admin = Spec { user: "system".into(), ..app };
        let me = Spec { user: "zap_pw".into(), ..admin.clone() };
        if open(&admin, &pw).is_err() {
            return;
        }
        quiet(&admin, &pw, "drop user zap_pw cascade");
        quiet(&admin, &pw, "drop profile zap_pw cascade");
        run(&admin, &pw, &["create profile zap_pw limit password_life_time 10 password_grace_time 3", "create user zap_pw identified by \"old\" profile zap_pw", "grant create session to zap_pw"]);
        near(info(&me, "old"), 10);
        renew(&me, "old", ODD, Term::Keep).unwrap();
        assert!(open(&me, "old").is_err());
        near(info(&me, ODD), 10);
        run(&admin, &pw, &["alter user zap_pw password expire"]);
        let e = open(&me, ODD).err().unwrap();
        assert!(expired(&e.message), "{e:?}");
        let e = renew(&me, "wrong", "new2", Term::Keep).unwrap_err();
        assert!(!expired(&e.message), "{e:?}");
        renew(&me, ODD, "new2", Term::Keep).unwrap();
        near(info(&me, "new2"), 10);
        run(&admin, &pw, &["alter profile zap_pw limit password_life_time unlimited"]);
        let i = info(&me, "new2");
        assert!(i.known && i.left.is_none(), "{i:?}");
        all_signs(&me, "new2");
        run(&admin, &pw, &["drop user zap_pw cascade", "drop profile zap_pw cascade"]);
    }
}

/// Bytes from every database: the value a cell gets reads back as them.
#[test]
fn blobs_read_back_on_real_servers() {
    let want = b"\x89PNG\r\n\x1a\n\x00\xff".to_vec();
    let hex = crate::blob::hex(&want);
    let dir = std::env::temp_dir().join(format!("zapros-blob-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("b.db").to_string_lossy().into_owned(), ..Default::default() };
    let mut cases: Vec<(Spec, String)> = vec![(lite, String::new())];
    for (v, k) in [("ZAPROS_TEST_PG", Kind::Postgres), ("ZAPROS_TEST_ORA", Kind::Oracle), ("ZAPROS_TEST_MY", Kind::MySql)] {
        if let Some(c) = spec(v, k) {
            cases.push(c);
        }
    }
    for (sp, pw) in cases {
        let kind = sp.kind;
        let sql = match kind {
            Kind::Postgres => format!("select '\\x{hex}'::bytea as b"),
            Kind::Oracle => format!("select to_blob(hextoraw('{hex}')) b from dual"),
            Kind::MySql => format!("select cast(X'{hex}' as binary) b"),
            _ => format!("select X'{hex}' b"),
        };
        let mut s = open(&sp, &pw).unwrap();
        let t = rows(s.run_limit(&sql, 0, &mut |_| {}).unwrap());
        let val = t.rows[0][0].clone().unwrap();
        let got = crate::blob::bytes(&val, &t.cols[0].ty).unwrap_or_else(|| panic!("{kind:?}: {val} ({})", t.cols[0].ty));
        assert_eq!(got, (want.clone(), want.len()), "{kind:?}");
        assert_eq!(crate::blob::kind(&got.0), crate::blob::Kind::Png, "{kind:?}");
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Bytes and long texts put in cells (the contents' window) written on
/// each server, a big Oracle BLOB put together in a block.
#[test]
fn bytes_written_on_real_servers() {
    use crate::edit::{self, New};
    let small = b"\x89PNG\r\n\x1a\n\x00\xff".to_vec();
    let big: Vec<u8> = (0..40_000u32).map(|i| (i * 7 % 251) as u8).collect();
    let text = "{\"a\": 1}\n".repeat(900);
    let dir = std::env::temp_dir().join(format!("zapros-bytes-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("b.db").to_string_lossy().into_owned(), ..Default::default() };
    let mut cases: Vec<(Spec, String)> = vec![(lite, String::new())];
    for (v, k) in [("ZAPROS_TEST_PG", Kind::Postgres), ("ZAPROS_TEST_ORA", Kind::Oracle), ("ZAPROS_TEST_MY", Kind::MySql)] {
        if let Some(c) = spec(v, k) {
            cases.push(c);
        }
    }
    let stop = std::sync::atomic::AtomicBool::new(false);
    for (sp, pw) in cases {
        let kind = sp.kind;
        let make = match kind {
            Kind::Postgres => "create table zap_bytes (id int primary key, b bytea, c text)",
            Kind::Oracle => "create table zap_bytes (id number primary key, b blob, c clob)",
            Kind::MySql => "create table zap_bytes (id int primary key, b longblob, c longtext)",
            _ => "create table zap_bytes (id integer primary key, b blob, c text)",
        };
        let mut s = open(&sp, &pw).unwrap();
        s.set_auto(true);
        s.run_limit("drop table zap_bytes", 0, &mut |_| {}).ok();
        s.run_limit(make, 0, &mut |_| {}).unwrap();
        s.run_limit("insert into zap_bytes (id, c) values (1, 'x')", 0, &mut |_| {}).unwrap();
        s.run_limit("insert into zap_bytes (id, c) values (2, 'y')", 0, &mut |_| {}).unwrap();
        let sql = "select id, b, c from zap_bytes order by id";
        let plain = edit::plain(sql, kind.dialect()).unwrap();
        let target = s.edit_target(plain.schema.as_deref(), &plain.table).unwrap();
        let shown = rows(s.run_limit(sql, 100, &mut |_| {}).unwrap());
        let fit = edit::fit(kind, &plain, &shown.cols, target).unwrap_or_else(|e| panic!("{kind:?}: {e}"));
        let first = (plain.schema.clone(), plain.table.clone(), fit.target.schema.clone());
        let mut e = edit::Edit::new(1, "c".into(), String::new());
        e.fit = Some(fit);
        assert!(e.can(1, false) && e.can(1, true), "{kind:?}: the bytes can be changed: {:?} {:?} {} {}", e.col(1), e.fit.as_ref().unwrap().notes, e.fit.as_ref().unwrap().update, e.fit.as_ref().unwrap().insert);
        e.set_old(0, 1, &shown.rows[0][1], Some(crate::blob::cell_hex(kind, &small)));
        e.set_old(0, 2, &shown.rows[0][2], Some(text.clone()));
        e.set_old(1, 1, &shown.rows[1][1], Some(crate::blob::cell_hex(kind, &big)));
        let k = e.add_row(3);
        e.drafts.new[k][0] = New::Text("3".into());
        e.drafts.new[k][1] = New::Text(crate::blob::cell_hex(kind, &big));
        let ops: Vec<_> = e.fit.as_ref().unwrap().ops(&shown.rows, &e.drafts).into_iter().map(|o| o.1).collect();
        apply_edit(&mut *s, &ops, &first, kind, true, &stop).unwrap_or_else(|(k, f)| panic!("{kind:?}: {} {:?}", f.message, k.map(|k| &ops[k].sql[..200.min(ops[k].sql.len())])));
        let now = rows(s.run_limit(sql, 100, &mut |_| {}).unwrap());
        let got = |r: usize| crate::blob::bytes(now.rows[r][1].as_deref().unwrap(), &now.cols[1].ty).unwrap().0;
        assert_eq!(got(0), small, "{kind:?}");
        assert_eq!(got(1), big, "{kind:?}");
        assert_eq!(got(2), big, "{kind:?}");
        assert_eq!(now.rows[0][2].as_deref(), Some(text.as_str()), "{kind:?}");
        s.run_limit("drop table zap_bytes", 0, &mut |_| {}).unwrap();
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// A procedure compiled from a Windows-1251 file by a client set to UTF-8:
/// its source comes with "�", its bytes have the letters.
#[cfg(feature = "oracle")]
#[test]
fn oracle_letters_by_the_bytes() {
    use crate::sql::garble;
    let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) else { return };
    let mut s = open(&sp, &pw).unwrap();
    let long = "Длинный комментарий ".repeat(100);
    let code = format!("create or replace package body zz_lost is\n  -- Расчёт суммы заказа\n  procedure p is\n    v varchar2(100) := 'Привет, мир №5';\n  begin\n    null; -- Итог\n    -- {long}.\n  end;\nend;");
    let hex: Vec<String> = encoding_rs::WINDOWS_1251.encode(&code).0.iter().map(|b| format!("{b:02x}")).collect();
    s.run_limit("create or replace package zz_lost is procedure p; end;", 10, &mut |_| {}).unwrap();
    let made = s.run_limit(&format!("begin execute immediate utl_raw.cast_to_varchar2(hextoraw('{}')); end;", hex.concat()), 10, &mut |_| {});
    let path: Vec<String> = [sp.user.to_uppercase(), "packages".into(), "ZZ_LOST".into()].into();
    let (shown, whole) = (s.source(&path, ObjKind::Package), s.source_bytes(&path));
    s.run_limit("drop package zz_lost", 10, &mut |_| {}).unwrap();
    made.unwrap();
    let (shown, whole) = (shown.unwrap(), whole.unwrap());
    assert!(garble::lost(&shown) && !shown.contains("Привет"), "{shown}");
    assert!(whole[0].contains("procedure p;") && whole[1].contains(&long), "{whole:?}");
    assert!(shown.contains("';\n  begin") && shown.lines().count() == 3 + code.lines().count(), "the code by them whole: {shown}");
    let (fixed, n) = garble::fill(&shown, &whole.concat());
    assert!(n >= 5 && !garble::lost(&fixed), "{n}: {fixed}");
    for l in code.lines().skip(1) {
        assert!(fixed.contains(l), "{l}\n{fixed}");
    }
    assert!(s.source_bytes(&[sp.user.to_uppercase(), "packages".into(), "ZZ_NONE".into()]).is_err());
}

/// Every built-in snippet, its fields filled, runs on its server: split
/// into statements as the editor does it.
#[test]
fn built_in_snippets_run_on_real_servers() {
    use crate::snippets::{lay, Vars, BUILTINS};
    use crate::sql::Dialect::{self, *};
    // (id, the pick, the fields in order with $0 last ("-": as it came),
    //  code round it: "{}" is the snippet)
    type Case = (&'static str, &'static str, &'static [&'static str], &'static str);
    const COMMON: &[Case] = &[
        ("ins", "", &["zsn_t", "id, col", "1, 5"], "{}"),
        ("sel", "", &["zsn_t", "-", "-"], "{}"),
        ("selc", "", &["zsn_t", "-"], "{}"),
        ("selw", "", &["zsn_t", "-", "-", "-"], "{}"),
        ("case", "", &["id = 1", "2", "3", "-"], "select {} from zsn_t"),
        ("cte", "select id from zsn_t", &["-", "-", "-"], "{}"),
        ("lj", "", &["zsn_t", "x", "id", "c.id"], "select c.id from zsn_t c\n{}"),
        ("grp", "", &["zsn_t", "col", "-"], "{}"),
        ("dup", "", &["zsn_t", "col", "-"], "{}"),
        ("upd", "", &["zsn_t", "val", "7", "id = 1"], "{}"),
        ("del", "", &["zsn_t", "id = 99", "-"], "{}"),
    ];
    let run = |kind: Kind, d: Dialect, own: &[Case], make: &[&str], away: &[&str], after: &dyn Fn(&mut dyn Session) -> Vec<String>, sp: &Spec, pw: &str| {
        let mut s = open(sp, pw).unwrap();
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).ok();
        }
        let mut bad = Vec::new();
        for q in make {
            if let Err(e) = s.run_limit(q, 0, &mut |_| {}) {
                bad.push(format!("{q}: {e:?}"));
            }
        }
        let mut seen = Vec::new();
        for (id, pick, vals, round) in COMMON.iter().chain(own) {
            let b = BUILTINS.iter().find(|b| b.id == *id).unwrap_or_else(|| panic!("no {id}"));
            if !b.fits(d) {
                continue;
            }
            seen.push(b.id);
            let l = lay(b.body, &Vars { selection: pick, user: "u", indent: "", case: None });
            let mut text = l.text.clone();
            let mut places: Vec<(std::ops::Range<usize>, &str)> = Vec::new();
            for (k, stop) in l.stops.iter().enumerate() {
                let v = vals.get(k).copied().unwrap_or("-");
                if v != "-" {
                    places.extend(stop.iter().map(|r| (r.clone(), v)));
                }
            }
            places.sort_by_key(|(r, _)| std::cmp::Reverse((r.start, r.end)));
            for (r, v) in places {
                text.replace_range(r, v);
            }
            let text = round.replace("{}", &text);
            for r in crate::sql::split(&text, d, false) {
                if let Err(e) = s.run_limit(&text[r.clone()], 100, &mut |_| {}) {
                    bad.push(format!("{id}: {e:?}\n{}", &text[r]));
                    break;
                }
            }
        }
        bad.extend(after(&mut *s));
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).ok();
        }
        let missed: Vec<_> = BUILTINS.iter().filter(|b| b.fits(d) && !seen.contains(&b.id)).map(|b| b.id).collect();
        eprintln!("{kind:?}: {} snippets run", seen.len());
        assert!(missed.is_empty(), "{kind:?}, not tried: {missed:?}");
        assert!(bad.is_empty(), "{kind:?}:\n{}", bad.join("\n\n"));
    };
    let nothing = |_: &mut dyn Session| Vec::new();
    let mut wrong = Vec::new();
    let mut tried = |what: &str, f: &dyn Fn()| {
        if let Err(e) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)) {
            wrong.push(format!("{what}: {}", e.downcast_ref::<String>().cloned().unwrap_or_default()));
        }
    };

    let dir = std::env::temp_dir().join(format!("zapros-snip-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let lite = Spec { kind: Kind::Sqlite, database: dir.join("s.db").to_string_lossy().into_owned(), ..Default::default() };
    tried("sqlite", &|| {
        run(Kind::Sqlite, Sqlite, &[("lite-upsert", "", &["zsn_t", "id", "col", "1, 6"], "{}"), ("lite-cols", "", &["zsn_t"], "{}")], &["create table zsn_t (id integer primary key, col int, val int)"], &[], &nothing, &lite, "")
    });
    std::fs::remove_dir_all(&dir).ok();

    if let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        let own: &[Case] = &[
            ("pg-do", "perform 1;", &[], "{}"),
            ("pg-func", "", &["zsn_f", "-", "-", "-"], "{}"),
            ("pg-proc", "", &["zsn_p", "-", "-"], "{}"),
            ("pg-upsert", "", &["zsn_t", "id", "col", "1, 6"], "{}"),
            ("pg-forr", "", &["r", "zsn_t", "-", "perform r.id;"], "do $$ declare r record; begin\n{}\nend $$;"),
            ("pg-ret", "", &["zsn_t", "id, col", "id", "2, 5"], "{}"),
            ("pg-notice", "1", &[], "do $$ begin\n{}\nend $$;"),
        ];
        let away = ["drop function if exists zsn_f(integer)", "drop procedure if exists zsn_p(integer)", "drop table if exists zsn_t"];
        tried("postgres", &|| run(Kind::Postgres, Postgres, own, &["create table zsn_t (id int primary key, col int, val int)"], &away, &nothing, &sp, &pw));
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_MY", Kind::MySql) {
        let own: &[Case] = &[
            ("my-upsert", "", &["zsn_t", "id", "col", "1, 6"], "{}"),
            ("my-proc", "", &["zsn_p", "-", "-"], "{}"),
            ("my-func", "", &["zsn_f", "-", "-", "p_id + 1"], "{}"),
            ("my-trg", "", &["zsn_g", "-", "zsn_t", "SET NEW.val = 1;"], "{}"),
        ];
        let away = ["drop procedure if exists zsn_p", "drop function if exists zsn_f", "drop table if exists zsn_t"];
        tried("mysql", &|| run(Kind::MySql, MySql, own, &["create table zsn_t (id int primary key, col int, val int)"], &away, &nothing, &sp, &pw));
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_CH", Kind::ClickHouse) {
        let own: &[Case] = &[
            ("ch-upd", "", &["zsn_t", "val", "7", "id = 1"], "{}"),
            ("ch-mt", "", &["zsn_a", "-", "col Int32"], "{}"),
            ("ch-rmt", "", &["zsn_b", "-", "-", "col Int32"], "{}"),
            ("ch-mv", "", &["zsn_v", "zsn_a", "zsn_t", "id, col", "-"], "{}"),
            ("ch-parts", "", &["zsn_t", "-"], "{}"),
        ];
        let away = ["drop table if exists zsn_v", "drop table if exists zsn_a", "drop table if exists zsn_b", "drop table if exists zsn_t"];
        tried("clickhouse", &|| run(Kind::ClickHouse, ClickHouse, own, &["create table zsn_t (id UInt64, col Int32, val Int32) engine = MergeTree order by id"], &away, &nothing, &sp, &pw));
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let own: &[Case] = &[
            ("ora-blk", "NULL;", &[], "{}"),
            ("ora-decl", "v_n := 1;", &[], "{}"),
            ("ora-forc", "", &["r", "zsn_t", "-", "NULL;"], "BEGIN\n{}\nEND;\n/"),
            ("ora-merge", "", &["zsn_t", "zsn_s", "id", "col", "-"], "{}"),
            ("ora-proc", "", &["zsn_p", "-", "-"], "{}"),
            ("ora-func", "", &["zsn_f", "-", "-", "-"], "{}"),
            ("ora-pkg", "", &["zsn_k", "-", "-"], "{}"),
            ("ora-trg", "", &["zsn_g", "-", "zsn_t", "-"], "{}"),
            ("ora-put", "'x'", &[], "BEGIN\n{}\nEND;\n/"),
            ("ora-top", "", &["zsn_t", "-", "-", "-"], "{}"),
        ];
        let away = ["drop package zsn_k", "drop function zsn_f", "drop procedure zsn_p", "drop table zsn_t purge", "drop table zsn_s purge"];
        // (Oracle makes a broken one too, and keeps its errors aside.)
        let errors = |s: &mut dyn Session| rows(s.run_limit("select name || ' ' || line || ': ' || text from user_errors where name like 'ZSN%'", 100, &mut |_| {}).unwrap()).rows.iter().map(|r| r[0].clone().unwrap_or_default()).collect::<Vec<_>>();
        tried("oracle", &|| run(Kind::Oracle, Oracle, own, &["create table zsn_t (id number primary key, col number, val number)", "create table zsn_s (id number primary key, col number)"], &away, &errors, &sp, &pw));
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
}

/// The search by name looks in the schemas shown (its limit doesn't fill up
/// with the others'), the likeliest first; a session dropped by the server
/// is made anew under it.
#[test]
fn tree_search_by_schemas_and_over_a_drop() {
    use crate::config::SchemaFilter;
    let only = |n: &str| SchemaFilter { only: true, names: vec![n.into()] };
    let but = |n: &str| SchemaFilter { only: false, names: vec![n.into()] };
    let names = |v: &[Found]| v.iter().map(|f| f.name.to_lowercase()).collect::<Vec<_>>();
    let ask = |w: &Worker, rx: &Receiver<Event>, q: &str, shown: SchemaFilter| {
        w.send(Req::Search { q: q.into(), code: false, shown });
        wait_for(rx, |w| match w {
            What::Searched { found, .. } => Some(found),
            _ => None,
        })
    };
    if let Some((sp, pw)) = spec("ZAPROS_TEST_PG", Kind::Postgres) {
        let mut s = open(&sp, &pw).unwrap();
        let away = "drop schema if exists zts_a cascade; drop schema if exists zts_z cascade";
        let run = |s: &mut dyn Session, q: &str| q.split("; ").for_each(|q| drop(s.run_limit(q, 0, &mut |_| {}).unwrap()));
        run(&mut *s, away);
        run(&mut *s, "create schema zts_a; create schema zts_z; create view zts_z.a_ztsname as select 1; create view zts_z.ztsname as select 1");
        s.run_limit("do $$ begin for i in 1..620 loop execute 'create view zts_a.b_ztsname_' || i || ' as select 1'; end loop; end $$", 0, &mut |_| {}).unwrap();
        let (tx, rx) = crossbeam_channel::unbounded();
        let w = Worker::spawn(sp.clone(), pw.clone(), tx, egui::Context::default());
        let all = ask(&w, &rx, "ztsname", Default::default());
        let one = ask(&w, &rx, "ZTSNAME", only("zts_z"));
        let none = ask(&w, &rx, "ztsname", SchemaFilter { only: true, names: Vec::new() });
        let rest = ask(&w, &rx, "ztsname", but("zts_a"));
        // Its session ended by the server: the next search comes all the same.
        let ended = count(&mut *s, "select count(pg_terminate_backend(pid)) from pg_stat_activity where pid <> pg_backend_pid() and query like '%''zts_a''%'");
        assert_eq!(ended, "1", "the worker's session ended");
        let after = ask(&w, &rx, "ztsname", only("zts_z"));
        run(&mut *s, away);
        let all = all.unwrap();
        assert_eq!((all.len(), all[0].name.as_str()), (FIND_MAX + 1, "ztsname"), "the name itself first");
        assert_eq!(names(&one.unwrap()), ["ztsname", "a_ztsname"]);
        assert_eq!(names(&rest.unwrap()), ["ztsname", "a_ztsname"]);
        assert!(none.unwrap().is_empty());
        assert_eq!(names(&after.unwrap()), ["ztsname", "a_ztsname"], "after the drop");
    }
    if let Some((sp, pw)) = spec("ZAPROS_TEST_ORA", Kind::Oracle) {
        let mut s = open(&sp, &pw).unwrap();
        let own = sp.user.to_uppercase();
        let away = ["drop view a_ztsname", "drop view ztsname"];
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).ok();
        }
        for q in ["create view a_ztsname as select 1 x from dual", "create view ztsname as select 1 x from dual"] {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        let got: Vec<_> = [Default::default(), only(&own), but("O'NE"), but(&own)].iter().map(|f| s.find_objects("ztsName", f)).collect();
        let many = SchemaFilter { only: true, names: (0..1500).map(|k| format!("S{k}")).chain([own.clone()]).collect() };
        let long = s.find_objects("ztsname", &many);
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).ok();
        }
        for (k, f) in got.into_iter().enumerate() {
            assert_eq!(names(&f.unwrap()), if k == 3 { vec![] } else { vec!["ztsname", "a_ztsname"] }, "{k}");
        }
        assert_eq!(names(&long.unwrap()), ["ztsname", "a_ztsname"]);
    }
    for (var, kind) in [("ZAPROS_TEST_MY", Kind::MySql), ("ZAPROS_TEST_CH", Kind::ClickHouse)] {
        let Some((sp, pw)) = spec(var, kind) else { continue };
        let mut s = open(&sp, &pw).unwrap();
        let away = ["drop view if exists a_ztsname", "drop view if exists ztsname"];
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        for q in ["create view a_ztsname as select 1 as x", "create view ztsname as select 1 as x"] {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        let got: Vec<_> = [Default::default(), only(&sp.database), but("o'ne"), but(&sp.database)].iter().map(|f| s.find_objects("ztsName", f)).collect();
        let odd = s.find_objects("zts?'\\", &only(&sp.database));
        for q in away {
            s.run_limit(q, 0, &mut |_| {}).unwrap();
        }
        for (k, f) in got.into_iter().enumerate() {
            assert_eq!(names(&f.unwrap()), if k == 3 { vec![] } else { vec!["ztsname", "a_ztsname"] }, "{kind:?} {k}");
        }
        assert!(odd.unwrap().is_empty());
    }
}
