//! The model's index (optional): what the app knows (the databases' tables
//! and functions, the tabs' and notebooks' code, the model's notes) and
//! files put to it, cut in pieces and kept with their embeddings in an
//! SQLite file; looked up by meaning (`search_knowledge`).
//!
//! Its keys say where a piece is from, so a whole part goes at once:
//! `db/<conn>/<schema>/<name>`, `tab/<id>#<n>`, `file/<name>#<n>`,
//! `note/<key>`. All of it on a thread of its own.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use crossbeam_channel::{Receiver, Sender};
use serde_json::{Value, json};

use super::{Api, Provider, agent, failure};

/// A piece to be found: where from (its key), what it's called, its text.
#[derive(Clone, Debug, PartialEq)]
pub struct Piece {
    pub key: String,
    pub title: String,
    pub text: String,
}

/// The embedding model: on which provider, which.
#[derive(Clone, Debug, PartialEq)]
pub struct Embedder {
    pub provider: Provider,
    pub key: Option<String>,
    pub model: String,
}

/// How it stands (for the settings and the menu).
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// Pieces to embed still, of all.
    pub left: usize,
    pub total: usize,
    pub error: Option<String>,
    /// Pieces kept, by their part (key prefix: "db/<conn>/",
    /// "db/<conn>/<schema>/", "tab/<id>", "file/<name>", "note/").
    pub parts: BTreeMap<String, usize>,
    /// Pieces whose embedding is of another model than the one set.
    pub stale: usize,
}

enum Job {
    /// What the app knows now: the pieces not kept by hand are made to match.
    Sync(Vec<Piece>, Embedder),
    /// A file's text (kept until taken away).
    File { name: String, text: String, embedder: Embedder },
    /// All under the prefix taken away.
    Remove(String),
    Search { text: String, k: usize, embedder: Embedder, reply: Sender<String> },
}

struct Rag {
    tx: Sender<Job>,
    status: Arc<Mutex<Status>>,
}

fn rag() -> &'static Rag {
    static R: OnceLock<Rag> = OnceLock::new();
    R.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::unbounded();
        let status = Arc::new(Mutex::new(Status::default()));
        let st = status.clone();
        std::thread::Builder::new().name("ai-index".into()).spawn(move || worker(rx, st)).ok();
        Rag { tx, status }
    })
}

pub fn status() -> Status {
    rag().status.lock().map(|s| s.clone()).unwrap_or_default()
}

pub fn sync(pieces: Vec<Piece>, e: Embedder) {
    rag().tx.send(Job::Sync(pieces, e)).ok();
}

pub fn add_file(name: &str, text: &str, e: Embedder) {
    rag().tx.send(Job::File { name: name.to_string(), text: text.to_string(), embedder: e }).ok();
}

pub fn remove(prefix: &str) {
    rag().tx.send(Job::Remove(prefix.to_string())).ok();
}

/// The pieces nearest the text by meaning, as the model reads them; on
/// the reply channel when found.
pub fn search(text: &str, k: usize, e: Embedder) -> Receiver<String> {
    let (tx, rx) = crossbeam_channel::bounded(1);
    rag().tx.send(Job::Search { text: text.to_string(), k, embedder: e, reply: tx }).ok();
    rx
}

pub fn db_path() -> PathBuf {
    crate::config::data_dir().join("ai").join("index.db")
}

fn open() -> Result<rusqlite::Connection, String> {
    let p = db_path();
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let db = rusqlite::Connection::open(&p).map_err(|e| e.to_string())?;
    db.execute_batch(
        "create table if not exists piece(key text primary key, title text not null, text text not null, hash text not null, model text not null default '', vec blob, kept integer not null default 0);",
    )
    .map_err(|e| e.to_string())?;
    Ok(db)
}

fn worker(rx: Receiver<Job>, st: Arc<Mutex<Status>>) {
    let fail = |e: String| {
        if let Ok(mut s) = st.lock() {
            s.error = Some(e);
        }
    };
    let mut at = db_path();
    let mut db = match open() {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    let mut model = String::new();
    recount(&db, &st, &model);
    while let Ok(job) = rx.recv() {
        // (The data folder changed: tests each have their own.)
        if db_path() != at {
            at = db_path();
            match open() {
                Ok(d) => db = d,
                Err(e) => {
                    fail(e);
                    continue;
                }
            }
        }
        // (Of several syncs waiting, the last one only.)
        let job = match job {
            Job::Sync(p, e) => {
                let mut last = (p, e);
                let mut rest = Vec::new();
                while let Ok(j) = rx.try_recv() {
                    match j {
                        Job::Sync(p, e) => last = (p, e),
                        other => rest.push(other),
                    }
                }
                for j in rest {
                    run(&db, &st, &mut model, j);
                }
                Job::Sync(last.0, last.1)
            }
            j => j,
        };
        run(&db, &st, &mut model, job);
    }
}

fn run(db: &rusqlite::Connection, st: &Arc<Mutex<Status>>, model: &mut String, job: Job) {
    let res = match job {
        Job::Sync(pieces, e) => {
            *model = e.model.clone();
            synced(db, st, &pieces, &e)
        }
        Job::File { name, text, embedder } => {
            *model = embedder.model.clone();
            let pieces: Vec<Piece> = cut(&text, 1500).into_iter().enumerate().map(|(n, t)| Piece { key: format!("file/{name}#{n}"), title: name.clone(), text: t }).collect();
            db.execute("delete from piece where key like ?1 escape '\\'", [format!("{}%", like(&format!("file/{name}#")))]).ok();
            put(db, st, &pieces, &embedder, true)
        }
        Job::Remove(prefix) => db.execute("delete from piece where key like ?1 escape '\\'", [format!("{}%", like(&prefix))]).map(|_| ()).map_err(|e| e.to_string()),
        Job::Search { text, k, embedder, reply } => {
            let found = find(db, &text, k, &embedder);
            reply.send(found.unwrap_or_else(|e| format!("Error: {e}"))).ok();
            Ok(())
        }
    };
    if let Ok(mut s) = st.lock() {
        s.left = 0;
        if let Err(e) = res {
            s.error = Some(e);
        }
    }
    recount(db, st, model);
}

fn like(s: &str) -> String {
    s.replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_")
}

fn hash(s: &str) -> String {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    s.hash(&mut h);
    format!("{:016x}{}", h.finish(), s.len())
}

/// The pieces not kept by hand made to match `pieces`: gone ones out,
/// new and changed ones embedded.
fn synced(db: &rusqlite::Connection, st: &Arc<Mutex<Status>>, pieces: &[Piece], e: &Embedder) -> Result<(), String> {
    let mut had: HashMap<String, (String, String)> = HashMap::new();
    {
        let mut q = db.prepare("select key, hash, model from piece where kept = 0").map_err(|e| e.to_string())?;
        let rows = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?))).map_err(|e| e.to_string())?;
        for r in rows.flatten() {
            had.insert(r.0, (r.1, r.2));
        }
    }
    let now: HashSet<&str> = pieces.iter().map(|p| p.key.as_str()).collect();
    for k in had.keys().filter(|k| !now.contains(k.as_str())) {
        db.execute("delete from piece where key = ?1", [k]).ok();
    }
    let todo: Vec<Piece> = pieces.iter().filter(|p| had.get(&p.key).is_none_or(|(h, m)| *h != hash(&p.text) || *m != e.model)).cloned().collect();
    put(db, st, &todo, e, false)
}

/// Embedded and written, so many at a time.
fn put(db: &rusqlite::Connection, st: &Arc<Mutex<Status>>, pieces: &[Piece], e: &Embedder, kept: bool) -> Result<(), String> {
    if let Ok(mut s) = st.lock() {
        s.left = pieces.len();
        s.error = None;
    }
    for batch in pieces.chunks(16) {
        let texts: Vec<String> = batch.iter().map(|p| format!("{}\n{}", p.title, p.text)).collect();
        let vecs = embed(e, &texts)?;
        if vecs.len() != batch.len() {
            return Err(format!("the embedding model gave {} answers for {}", vecs.len(), batch.len()));
        }
        for (p, v) in batch.iter().zip(vecs) {
            let blob: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            db.execute(
                "insert into piece(key, title, text, hash, model, vec, kept) values (?1, ?2, ?3, ?4, ?5, ?6, ?7) on conflict(key) do update set title = ?2, text = ?3, hash = ?4, model = ?5, vec = ?6, kept = ?7",
                rusqlite::params![p.key, p.title, p.text, hash(&p.text), e.model, blob, kept as i64],
            )
            .map_err(|e| e.to_string())?;
        }
        if let Ok(mut s) = st.lock() {
            s.left = s.left.saturating_sub(batch.len());
        }
    }
    Ok(())
}

fn recount(db: &rusqlite::Connection, st: &Arc<Mutex<Status>>, model: &str) {
    let mut parts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total = 0;
    let mut stale = 0;
    if let Ok(mut q) = db.prepare("select key, model from piece") {
        if let Ok(rows) = q.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))) {
            for (k, m) in rows.flatten() {
                total += 1;
                if !model.is_empty() && m != model {
                    stale += 1;
                }
                for p in parts_of(&k) {
                    *parts.entry(p).or_default() += 1;
                }
            }
        }
    }
    if let Ok(mut s) = st.lock() {
        s.parts = parts;
        s.total = total;
        s.stale = stale;
    }
}

/// The parts a key is in: a database's piece in its connection and its
/// schema; a tab's or file's in it; a note in the notes.
pub fn parts_of(key: &str) -> Vec<String> {
    let mut seg = key.splitn(4, '/');
    match (seg.next(), seg.next(), seg.next()) {
        (Some("db"), Some(c), Some(s)) => vec![format!("db/{c}/"), format!("db/{c}/{s}/")],
        (Some("tab"), Some(rest), _) | (Some("file"), Some(rest), _) => {
            let kind = &key[..key.find('/').unwrap_or(0)];
            let name = rest.rsplit_once('#').map_or(rest, |(a, _)| a);
            vec![format!("{kind}/{name}")]
        }
        (Some("note"), _, _) => vec!["note/".into()],
        _ => Vec::new(),
    }
}

fn find(db: &rusqlite::Connection, text: &str, k: usize, e: &Embedder) -> Result<String, String> {
    let q = embed(e, &[text.to_string()])?.pop().ok_or("no embedding")?;
    let qn = norm(&q);
    let mut best: Vec<(f32, String, String, String)> = Vec::new();
    let mut stmt = db.prepare("select key, title, text, vec from piece where model = ?1 and vec is not null").map_err(|e| e.to_string())?;
    let rows = stmt.query_map([&e.model], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, Vec<u8>>(3)?))).map_err(|e| e.to_string())?;
    for (key, title, text, blob) in rows.flatten() {
        let v: Vec<f32> = blob.chunks_exact(4).map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])).collect();
        if v.len() != q.len() {
            continue;
        }
        let dot: f32 = v.iter().zip(&q).map(|(a, b)| a * b).sum();
        let s = dot / (norm(&v) * qn).max(1e-9);
        best.push((s, key, title, text));
        if best.len() > k * 8 {
            best.sort_by(|a, b| b.0.total_cmp(&a.0));
            best.truncate(k);
        }
    }
    best.sort_by(|a, b| b.0.total_cmp(&a.0));
    best.truncate(k);
    if best.is_empty() {
        return Ok("Nothing in the index yet (the user turns it on and fills it in the AI settings).".into());
    }
    Ok(best.iter().map(|(s, key, title, text)| format!("--- {title} [{key}] (match {:.2})\n{}", s, text.chars().take(2000).collect::<String>())).collect::<Vec<_>>().join("\n\n"))
}

fn norm(v: &[f32]) -> f32 {
    v.iter().map(|x| x * x).sum::<f32>().sqrt()
}

/// The texts' embeddings.
pub fn embed(e: &Embedder, texts: &[String]) -> Result<Vec<Vec<f32>>, String> {
    let p = &e.provider;
    let a = agent();
    let (url, body) = match p.api {
        Api::Ollama => (format!("{}/api/embed", p.base()), json!({"model": e.model, "input": texts})),
        Api::OpenAi => (format!("{}/embeddings", p.base()), json!({"model": e.model, "input": texts})),
        Api::Anthropic => return Err(crate::i18n::t("У Anthropic нет модели для индекса — выберите Ollama или OpenAI-совместимый сервис", "Anthropic has no embedding model: pick Ollama or an OpenAI-compatible service").into()),
    };
    let mut req = a.post(&url).header("content-type", "application/json");
    if let Some(k) = e.key.as_deref().filter(|_| p.api == Api::OpenAi) {
        req = req.header("authorization", &format!("Bearer {k}"));
    }
    let mut r = req.send(body.to_string()).map_err(|e| e.to_string())?;
    let status = r.status().as_u16();
    let text = r.body_mut().with_config().limit(256 << 20).read_to_string().map_err(|e| e.to_string())?;
    if status >= 400 {
        return Err(failure(status, &text));
    }
    let j: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let list: Vec<&Value> = match p.api {
        Api::Ollama => j["embeddings"].as_array().map(|a| a.iter().collect()).unwrap_or_default(),
        _ => j["data"].as_array().map(|a| a.iter().map(|d| &d["embedding"]).collect()).unwrap_or_default(),
    };
    Ok(list.iter().map(|v| v.as_array().into_iter().flatten().filter_map(Value::as_f64).map(|x| x as f32).collect()).collect())
}

/// A text in pieces of about `max` characters, cut at lines.
pub fn cut(text: &str, max: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if !cur.is_empty() && cur.len() + line.len() + 1 > max {
            out.push(std::mem::take(&mut cur));
        }
        // (A line longer than all of it: cut where it may be.)
        let mut l = line;
        while l.len() > max {
            let mut at = max;
            while !l.is_char_boundary(at) {
                at -= 1;
            }
            out.push(l[..at].to_string());
            l = &l[at..];
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(l);
    }
    if !cur.trim().is_empty() {
        out.push(cur);
    }
    out.retain(|s| !s.trim().is_empty());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pieces_and_parts() {
        let t = (0..100).map(|i| format!("line {i} of the text")).collect::<Vec<_>>().join("\n");
        let p = cut(&t, 200);
        assert!(p.len() > 5 && p.iter().all(|s| s.len() <= 200));
        assert_eq!(p.join("\n"), t);
        assert_eq!(cut(&"я".repeat(300), 100).concat(), "я".repeat(300));
        assert_eq!(parts_of("db/c1/public/orders"), vec!["db/c1/".to_string(), "db/c1/public/".into()]);
        assert_eq!(parts_of("tab/t1#3"), vec!["tab/t1".to_string()]);
        assert_eq!(parts_of("file/a#b.txt#0"), vec!["file/a#b.txt".to_string()]);
        assert_eq!(parts_of("note/x"), vec!["note/".to_string()]);
    }
}
