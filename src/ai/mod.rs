//! A language model to talk to about the code: Ollama on this computer, or
//! a service (any OpenAI-compatible one, Anthropic's). It sees the tabs,
//! boards, dashboards and the databases' schemas through tools; runs
//! queries only when the settings allow it.

pub mod attach;
pub mod docs;
pub mod rag;
pub mod tools;

use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// How a provider is talked to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Api {
    /// Ollama's own (`/api/chat`), local models.
    #[default]
    Ollama,
    /// `/chat/completions`: OpenAI, OpenRouter, LM Studio, vLLM, llama.cpp…
    OpenAi,
    /// Anthropic's Messages API.
    Anthropic,
}

impl Api {
    pub const ALL: [Api; 3] = [Api::Ollama, Api::OpenAi, Api::Anthropic];

    pub fn label(self) -> &'static str {
        match self {
            Api::Ollama => "Ollama",
            Api::OpenAi => "OpenAI-compatible",
            Api::Anthropic => "Anthropic",
        }
    }

    pub fn default_url(self) -> &'static str {
        match self {
            Api::Ollama => "http://localhost:11434",
            Api::OpenAi => "https://api.openai.com/v1",
            Api::Anthropic => "https://api.anthropic.com",
        }
    }

    /// Its key is needed (a local Ollama asks none).
    pub fn wants_key(self) -> bool {
        !matches!(self, Api::Ollama)
    }
}

/// A model's provider as set: where, which model; its key kept with the
/// passwords (`key_id`).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Provider {
    pub id: String,
    pub name: String,
    pub api: Api,
    pub url: String,
    pub model: String,
}

impl Provider {
    pub fn key_id(&self) -> String {
        format!("ai:{}", self.id)
    }

    pub fn key(&self) -> Option<String> {
        crate::secrets::get(&self.key_id()).filter(|k| !k.is_empty())
    }

    fn base(&self) -> String {
        let u = if self.url.trim().is_empty() { self.api.default_url() } else { self.url.trim() };
        u.trim_end_matches('/').to_string()
    }
}

/// Who says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    User,
    Assistant,
    /// A tool's answer (`call_id`'s).
    Tool,
}

/// A tool the model asks for: its name and arguments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Call {
    pub id: String,
    pub name: String,
    pub args: Value,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Msg {
    pub role: Role,
    pub text: String,
    /// The assistant's: the tools it asked for.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calls: Vec<Call>,
    /// A tool's answer: to which call, of which tool.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub call_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// The user's: pictures put to it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<Image>,
    /// The user's: documents put to it, as their text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub docs: Vec<Doc>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Doc {
    pub name: String,
    pub text: String,
    #[serde(default)]
    pub cut: bool,
}

impl Msg {
    /// What the model reads of it: the text, then the documents put to it.
    pub fn said(&self) -> String {
        if self.docs.is_empty() {
            return self.text.clone();
        }
        let mut s = self.text.clone();
        for d in &self.docs {
            s.push_str("\n\n");
            s.push_str(&attach::as_message(&d.name, &d.text, d.cut));
        }
        s
    }
}

/// A picture sent to the model: its file's bytes as they are, in base64.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Image {
    pub name: String,
    /// image/png, image/jpeg, image/webp, image/gif.
    pub mime: String,
    pub data: String,
}

impl Msg {
    pub fn user(text: impl Into<String>) -> Msg {
        Msg { role: Role::User, text: text.into(), calls: Vec::new(), call_id: String::new(), name: String::new(), images: Vec::new(), docs: Vec::new() }
    }

    pub fn tool(call: &Call, text: impl Into<String>) -> Msg {
        Msg { role: Role::Tool, text: text.into(), calls: Vec::new(), call_id: call.id.clone(), name: call.name.clone(), images: Vec::new(), docs: Vec::new() }
    }
}

/// A tool as the model is told of it.
#[derive(Clone, Debug)]
pub struct ToolDef {
    pub name: &'static str,
    pub about: &'static str,
    /// Its arguments: a JSON schema (an object).
    pub params: Value,
}

/// What the talk's thread tells the window.
#[derive(Debug)]
pub enum Ev {
    /// More of the answer's text as it comes.
    Delta(String),
    /// The answer whole: its text and the tools it asks for (run them and
    /// send their answers back; none: the turn is over).
    Said(Msg),
    Failed(String),
    /// What came so far isn't kept: asked again.
    Again,
    /// The turn is over.
    Done,
}

/// A turn: the conversation so far sent; the answers (and the tools'
/// round trips) come back on `tx`. Tools' answers are waited for on `back`.
pub struct Turn {
    pub provider: Provider,
    pub key: Option<String>,
    pub system: String,
    pub history: Vec<Msg>,
    pub tools: Vec<ToolDef>,
    /// Said after the user's last message each time it's sent (not kept):
    /// the language to answer in, as code and tools' answers in English
    /// turn small models to it.
    pub remind: String,
    /// The answer's wanted in Russian: one that came in English (out of its
    /// code) is translated by the same model.
    pub russian: bool,
}

/// Prose of an answer: its code (blocks and `spans`) and links left out.
fn prose(text: &str) -> String {
    text.split("```").step_by(2).collect::<Vec<_>>().join("\n").split('`').step_by(2).collect::<Vec<_>>().join(" ")
}

/// An answer wanted in Russian that has English in its prose: a paragraph
/// (or a line of a list) of English words without Russian, or mostly
/// English all told.
pub fn english_slip(text: &str) -> bool {
    let p = prose(text);
    let cyr = |c: char| ('\u{400}'..='\u{4ff}').contains(&c);
    let letters = p.chars().filter(|c| c.is_alphabetic()).count();
    let ru = p.chars().filter(|c| cyr(*c)).count();
    // (Mostly English, and in sentences: not names alone.)
    let small = p.split_whitespace().filter(|w| SMALL.contains(&w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase().as_str())).count();
    if letters >= 40 && (ru as f32) < letters as f32 * 0.6 && small >= 3 {
        return true;
    }
    p.lines().any(|l| {
        if l.chars().any(cyr) {
            return false;
        }
        // (A sentence, not names listed: English words, small ones among them.)
        let words: Vec<String> = l.split_whitespace().map(|w| w.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase()).filter(|w| w.len() >= 2 && w.chars().all(|c| c.is_ascii_alphabetic())).collect();
        let small = words.iter().filter(|w| SMALL.contains(&w.as_str())).count();
        words.len() >= 6 && small >= 2
    })
}

/// English's small words (a sentence has them; a list of names doesn't).
const SMALL: [&str; 24] = ["the", "and", "is", "of", "to", "in", "this", "that", "it", "for", "with", "from", "are", "will", "be", "by", "as", "on", "an", "or", "which", "if", "not", "then"];

const TRANSLATE: &str = "Переведи этот ответ на русский язык целиком. Код в блоках ``` и в `обратных кавычках`, имена таблиц, колонок, функций, файлов и команды оставь как есть, разметку Markdown сохрани. Если часть уже по-русски — оставь её. Выведи только перевод, без пояснений.";

/// The history as sent: the user's last message with the reminder after it.
fn reminded(history: &[Msg], remind: &str) -> Vec<Msg> {
    let mut h = history.to_vec();
    if !remind.is_empty() {
        if let Some(m) = h.iter_mut().rev().find(|m| m.role == Role::User) {
            m.text = format!("{}\n\n({remind})", m.text);
        }
    }
    h
}

/// The longest a turn goes back and forth with tools.
const ROUNDS: usize = 40;

pub fn start(turn: Turn, tx: Sender<Ev>, back: Receiver<Vec<Msg>>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    std::thread::Builder::new()
        .name("ai".into())
        .spawn(move || {
            let mut history = turn.history.clone();
            let mut asked_again = false;
            for _ in 0..ROUNDS {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let said = match ask(&turn, &history, &tx, &stop, &ctx) {
                    Ok(m) => m,
                    Err(e) => {
                        tx.send(Ev::Failed(e)).ok();
                        break;
                    }
                };
                let mut said = said;
                // (Small models write a tool's answer themselves, "file made",
                // having called nothing: asked once more, told so; then shown
                // without it.)
                if said.calls.is_empty() {
                    if let Some(clean) = made_up(&said.text) {
                        if !asked_again {
                            asked_again = true;
                            tx.send(Ev::Again).ok();
                            let mut h = history.clone();
                            h.push(Msg { text: clean, ..said.clone() });
                            h.push(Msg::user(NOT_CALLED));
                            match ask(&turn, &h, &tx, &stop, &ctx) {
                                Ok(m) if !m.calls.is_empty() || made_up(&m.text).is_none() => said = m,
                                Ok(_) => said.text = format!("{}\n\n_{}_", made_up(&said.text).unwrap_or_default(), crate::i18n::t("(модель написала, что сделала это, но ничего не вызывала — ничего не сделано)", "(the model wrote it had done so, but called nothing: nothing was done)")),
                                Err(e) => {
                                    tx.send(Ev::Failed(e)).ok();
                                    break;
                                }
                            }
                        } else {
                            said.text = clean;
                        }
                    }
                }
                // (In English though wanted in Russian: translated.)
                if said.calls.is_empty() && turn.russian && english_slip(&said.text) && !stop.load(Ordering::Relaxed) {
                    tx.send(Ev::Again).ok();
                    let t = Turn { provider: turn.provider.clone(), key: turn.key.clone(), system: TRANSLATE.into(), history: Vec::new(), tools: Vec::new(), remind: String::new(), russian: false };
                    match ask(&t, &[Msg::user(said.text.clone())], &tx, &stop, &ctx) {
                        Ok(m) if !m.text.trim().is_empty() => said.text = m.text,
                        _ => {}
                    }
                }
                let calls = !said.calls.is_empty();
                history.push(said.clone());
                tx.send(Ev::Said(said)).ok();
                ctx.request_repaint();
                if !calls {
                    break;
                }
                // The tools' answers, from the window.
                let got = loop {
                    if stop.load(Ordering::Relaxed) {
                        break None;
                    }
                    match back.recv_timeout(Duration::from_millis(200)) {
                        Ok(v) => break Some(v),
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
                        Err(_) => break None,
                    }
                };
                let Some(got) = got else { break };
                history.extend(got);
            }
            tx.send(Ev::Done).ok();
            ctx.request_repaint();
        })
        .ok();
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder().http_status_as_error(false).timeout_connect(Some(Duration::from_secs(15))).build().into()
}

/// The models the provider has (for the settings' list).
pub fn models(p: &Provider, key: Option<&str>) -> Result<Vec<String>, String> {
    let a = agent();
    let (url, v) = match p.api {
        Api::Ollama => (format!("{}/api/tags", p.base()), "models"),
        Api::OpenAi => (format!("{}/models", p.base()), "data"),
        Api::Anthropic => (format!("{}/v1/models?limit=100", p.base()), "data"),
    };
    let mut req = a.get(&url);
    match p.api {
        Api::Anthropic => {
            req = req.header("x-api-key", key.unwrap_or("")).header("anthropic-version", "2023-06-01");
        }
        Api::OpenAi if key.is_some() => {
            req = req.header("authorization", &format!("Bearer {}", key.unwrap_or("")));
        }
        _ => {}
    }
    let mut r = req.call().map_err(|e| e.to_string())?;
    let status = r.status().as_u16();
    let body = r.body_mut().read_to_string().map_err(|e| e.to_string())?;
    if status >= 400 {
        return Err(failure(status, &body));
    }
    let j: Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    let mut out: Vec<String> = j[v].as_array().into_iter().flatten().filter_map(|m| m["name"].as_str().or(m["id"].as_str()).map(str::to_string)).collect();
    out.sort();
    out.dedup();
    Ok(out)
}

/// A service's error in a line: its own message when it has one.
fn failure(status: u16, body: &str) -> String {
    let j: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let m = j["error"]["message"].as_str().or(j["error"].as_str()).or(j["message"].as_str()).map(str::to_string).unwrap_or_else(|| body.chars().take(300).collect());
    format!("HTTP {status}: {m}")
}

/// One request: the answer streamed (its text sent as it comes), whole at
/// the end.
fn ask(turn: &Turn, history: &[Msg], tx: &Sender<Ev>, stop: &AtomicBool, ctx: &egui::Context) -> Result<Msg, String> {
    let p = &turn.provider;
    if p.model.trim().is_empty() {
        return Err(crate::i18n::t("Не выбрана модель — выберите её в настройках ИИ", "No model chosen: pick one in the AI settings").into());
    }
    let history = &reminded(history, &turn.remind);
    let (url, body) = match p.api {
        Api::Ollama => (format!("{}/api/chat", p.base()), ollama_body(turn, history, &ollama_show(p))),
        Api::OpenAi => (format!("{}/chat/completions", p.base()), openai_body(turn, history)),
        Api::Anthropic => (format!("{}/v1/messages", p.base()), anthropic_body(turn, history)),
    };
    let mut req = agent().post(&url).header("content-type", "application/json");
    match p.api {
        Api::Anthropic => {
            req = req.header("x-api-key", turn.key.as_deref().unwrap_or("")).header("anthropic-version", "2023-06-01");
        }
        Api::OpenAi => {
            if let Some(k) = &turn.key {
                req = req.header("authorization", &format!("Bearer {k}"));
            }
        }
        Api::Ollama => {}
    }
    let mut r = req.send(body.to_string()).map_err(|e| match p.api {
        Api::Ollama => format!("{e} — {}", crate::i18n::t("запущен ли Ollama?", "is Ollama running?")),
        _ => e.to_string(),
    })?;
    let status = r.status().as_u16();
    if status >= 400 {
        let b = r.body_mut().read_to_string().unwrap_or_default();
        return Err(failure(status, &b));
    }
    let reader = BufReader::new(r.body_mut().as_reader());
    let mut acc = Acc::default();
    for line in reader.lines() {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let line = line.map_err(|e| e.to_string())?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let data = match p.api {
            Api::Ollama => line,
            _ => match line.strip_prefix("data:") {
                Some(d) => d.trim(),
                None => continue,
            },
        };
        if data == "[DONE]" {
            break;
        }
        let Ok(j) = serde_json::from_str::<Value>(data) else { continue };
        let delta = match p.api {
            Api::Ollama => acc.ollama(&j),
            Api::OpenAi => acc.openai(&j),
            Api::Anthropic => acc.anthropic(&j)?,
        };
        if !delta.is_empty() {
            tx.send(Ev::Delta(delta)).ok();
            ctx.request_repaint();
        }
        if acc.done {
            break;
        }
    }
    let mut m = acc.finish();
    // (Models that write their calls as text: taken from it.)
    if m.calls.is_empty() {
        let names: Vec<&str> = turn.tools.iter().map(|t| t.name).collect();
        if let Some((rest, mut calls)) = calls_in_text(&m.text, &names) {
            for c in &mut calls {
                if let Some(t) = turn.tools.iter().find(|t| t.name == c.name) {
                    typed(&mut c.args, &t.params);
                }
            }
            m.text = rest;
            m.calls = calls;
        }
    }
    Ok(m)
}

/// Arguments read from text set to the types the tool's schema says
/// (an id of digits stays text, "5" for a number is a number).
fn typed(args: &mut Value, schema: &Value) {
    let (Some(o), Some(props)) = (args.as_object_mut(), schema.get("properties").and_then(Value::as_object)) else { return };
    for (k, v) in o.iter_mut() {
        let want = props.get(k).and_then(|p| p.get("type")).and_then(Value::as_str).unwrap_or("");
        *v = match (want, &*v) {
            ("string", Value::Number(n)) => Value::String(n.to_string()),
            ("string", Value::Bool(b)) => Value::String(b.to_string()),
            ("integer" | "number", Value::String(s)) => serde_json::from_str::<serde_json::Number>(s.trim()).map(Value::Number).unwrap_or_else(|_| v.clone()),
            ("boolean", Value::String(s)) if matches!(s.trim(), "true" | "false") => Value::Bool(s.trim() == "true"),
            ("array" | "object", Value::String(s)) => serde_json::from_str(s.trim()).unwrap_or_else(|_| v.clone()),
            _ => v.clone(),
        };
    }
}

const NOT_CALLED: &str = "You wrote a tool's answer yourself, but called no tool: nothing was done. Call the tool now (through the API, not as text).";

/// An answer holding a tool's answer the model wrote itself
/// (`<tool_response>…</tool_response>`, or a `<tool_call>` not taken):
/// the text without them.
pub fn made_up(text: &str) -> Option<String> {
    let mut s = text.to_string();
    let mut found = false;
    for (a, b) in [("<tool_response>", "</tool_response>"), ("<tool_call>", "</tool_call>")] {
        while let Some(i) = s.find(a) {
            found = true;
            let e = s[i..].find(b).map_or(s.len(), |k| i + k + b.len());
            s.replace_range(i..e, "");
        }
    }
    found.then(|| s.trim().to_string())
}

/// Tools asked for in the text itself (some local models do so instead of
/// the API's own field): `<tool_call>{…}</tool_call>`, a ```json block, or
/// the whole answer (or a line of it) being `{"name": …, "arguments": {…}}`.
/// Only of tools there are. The text without them, and the calls.
pub fn calls_in_text(text: &str, names: &[&str]) -> Option<(String, Vec<Call>)> {
    fn as_calls(v: &Value, names: &[&str], out: &mut Vec<Call>) -> bool {
        match v {
            Value::Array(a) => !a.is_empty() && a.iter().all(|x| as_calls(x, names, out)),
            Value::Object(o) => {
                let f = o.get("function").filter(|f| f.is_object()).unwrap_or(v);
                let Some(name) = f.get("name").and_then(Value::as_str).filter(|n| names.contains(n)) else { return false };
                let mut args = f.get("arguments").or(f.get("parameters")).or(f.get("args")).cloned().unwrap_or(json!({}));
                // (Arguments as a JSON string.)
                if let Some(s) = args.as_str() {
                    args = serde_json::from_str(s).unwrap_or(json!({}));
                }
                out.push(Call { id: format!("call_{}", out.len() + 1), name: name.to_string(), args });
                true
            }
            _ => false,
        }
    }
    let mut calls = Vec::new();
    let mut rest = text.to_string();
    // Qwen3-coder's own: <function=name><parameter=p>value</parameter></function>.
    while let Some(a) = rest.find("<function=") {
        let Some(e) = rest[a..].find("</function>").map(|e| a + e + "</function>".len()) else { break };
        let body = &rest[a + "<function=".len()..e - "</function>".len()];
        let Some(gt) = body.find('>') else { break };
        let name = body[..gt].trim();
        if !names.contains(&name) {
            break;
        }
        let mut args = serde_json::Map::new();
        let mut ps = &body[gt + 1..];
        while let Some(pa) = ps.find("<parameter=") {
            let after = &ps[pa + "<parameter=".len()..];
            let Some(pg) = after.find('>') else { break };
            let key = after[..pg].trim().to_string();
            let val_from = &after[pg + 1..];
            let pe = val_from.find("</parameter>").unwrap_or(val_from.len());
            let raw = val_from[..pe].trim_matches('\n');
            // (Numbers, lists, objects as such; the rest as text.)
            let v = match raw.trim().chars().next() {
                Some('{' | '[') | Some('0'..='9') | Some('-') => serde_json::from_str(raw.trim()).unwrap_or_else(|_| Value::String(raw.to_string())),
                _ if matches!(raw.trim(), "true" | "false") => Value::Bool(raw.trim() == "true"),
                _ => Value::String(raw.to_string()),
            };
            args.insert(key, v);
            ps = &val_from[(pe + "</parameter>".len()).min(val_from.len())..];
        }
        calls.push(Call { id: String::new(), name: name.to_string(), args: Value::Object(args) });
        // With the <tool_call> tags around it, if any.
        let mut from = a;
        if let Some(t) = rest[..a].rfind("<tool_call>").filter(|t| rest[t + 11..a].trim().is_empty()) {
            from = t;
        }
        let mut to = e;
        if let Some(t) = rest[e..].find("</tool_call>").filter(|t| rest[e..e + t].trim().is_empty()) {
            to = e + t + "</tool_call>".len();
        }
        rest.replace_range(from..to, "");
    }
    // Tagged.
    while let Some(a) = rest.find("<tool_call>") {
        let Some(e) = rest[a..].find("</tool_call>").map(|e| a + e) else { break };
        let body = rest[a + 11..e].trim().to_string();
        match serde_json::from_str::<Value>(&body) {
            Ok(v) if as_calls(&v, names, &mut calls) => rest.replace_range(a..e + 12, ""),
            _ => break,
        }
    }
    // In code blocks.
    let mut from = 0;
    while let Some(a) = rest[from..].find("```").map(|k| from + k) {
        let body_at = rest[a + 3..].find('\n').map_or(rest.len(), |k| a + 4 + k);
        let Some(e) = rest[body_at.min(rest.len())..].find("```").map(|k| body_at + k) else { break };
        let body = rest[body_at..e].trim().to_string();
        let mut got = Vec::new();
        match serde_json::from_str::<Value>(&body).ok().or_else(|| named(&body, names)) {
            Some(v) if as_calls(&v, names, &mut got) => {
                calls.extend(got);
                rest.replace_range(a..e + 3, "");
                from = a;
            }
            _ => from = e + 3,
        }
    }
    // The whole answer, or lines of it.
    let t = rest.trim().to_string();
    let mut got = Vec::new();
    if (t.starts_with('{') || t.starts_with('[')) && serde_json::from_str::<Value>(&t).is_ok_and(|v| as_calls(&v, names, &mut got)) {
        calls.extend(got);
        rest.clear();
    } else if named(&t, names).is_some_and(|v| as_calls(&v, names, &mut got)) {
        calls.extend(got);
        rest.clear();
    } else {
        let mut kept = Vec::new();
        for line in rest.lines() {
            let l = line.trim();
            let mut got = Vec::new();
            if l.starts_with('{') && serde_json::from_str::<Value>(l).is_ok_and(|v| as_calls(&v, names, &mut got)) {
                calls.extend(got);
            } else {
                kept.push(line);
            }
        }
        rest = kept.join("\n");
    }
    if calls.is_empty() {
        return None;
    }
    /// `edit_tab {…}` or `edit_tab({…})`: as `{"name": …, "arguments": …}`.
    fn named(t: &str, names: &[&str]) -> Option<Value> {
        let n = names.iter().find(|n| t.strip_prefix(**n).is_some_and(|r| r.trim_start().starts_with(['{', '('])))?;
        let r = t[n.len()..].trim();
        let r = r.strip_prefix('(').and_then(|r| r.trim_end().strip_suffix(')')).unwrap_or(r);
        let args: Value = serde_json::from_str(r.trim()).ok()?;
        args.is_object().then(|| json!({"name": n, "arguments": args}))
    }
    for (k, c) in calls.iter_mut().enumerate() {
        c.id = format!("call_{}", k + 1);
    }
    Some((rest.trim().to_string(), calls))
}

/// The answer as it streams in.
#[derive(Default)]
struct Acc {
    text: String,
    /// Tools asked for: id, name, arguments (as text till whole).
    calls: Vec<(String, String, String)>,
    /// OpenAI's: the call each stream index is.
    index: Vec<(u64, usize)>,
    done: bool,
}

impl Acc {
    fn ollama(&mut self, j: &Value) -> String {
        let m = &j["message"];
        let t = m["content"].as_str().unwrap_or("").to_string();
        self.text.push_str(&t);
        for c in m["tool_calls"].as_array().into_iter().flatten() {
            let f = &c["function"];
            let id = c["id"].as_str().map(str::to_string).unwrap_or_else(|| format!("call_{}", self.calls.len() + 1));
            let args = if f["arguments"].is_string() { f["arguments"].as_str().unwrap_or("{}").to_string() } else { f["arguments"].to_string() };
            self.calls.push((id, f["name"].as_str().unwrap_or("").to_string(), args));
        }
        if j["done"].as_bool() == Some(true) {
            self.done = true;
        }
        t
    }

    fn openai(&mut self, j: &Value) -> String {
        let ch = &j["choices"][0];
        let d = &ch["delta"];
        let t = d["content"].as_str().unwrap_or("").to_string();
        self.text.push_str(&t);
        for c in d["tool_calls"].as_array().into_iter().flatten() {
            let ix = c["index"].as_u64().unwrap_or(0);
            let k = match self.index.iter().find(|(i, _)| *i == ix) {
                Some((_, k)) => *k,
                None => {
                    self.calls.push((String::new(), String::new(), String::new()));
                    self.index.push((ix, self.calls.len() - 1));
                    self.calls.len() - 1
                }
            };
            let call = &mut self.calls[k];
            if let Some(id) = c["id"].as_str() {
                call.0 = id.to_string();
            }
            if let Some(n) = c["function"]["name"].as_str() {
                call.1.push_str(n);
            }
            if let Some(a) = c["function"]["arguments"].as_str() {
                call.2.push_str(a);
            }
        }
        t
    }

    fn anthropic(&mut self, j: &Value) -> Result<String, String> {
        match j["type"].as_str().unwrap_or("") {
            "content_block_start" => {
                let b = &j["content_block"];
                if b["type"] == "tool_use" {
                    self.calls.push((b["id"].as_str().unwrap_or("").to_string(), b["name"].as_str().unwrap_or("").to_string(), String::new()));
                }
                Ok(String::new())
            }
            "content_block_delta" => {
                let d = &j["delta"];
                match d["type"].as_str().unwrap_or("") {
                    "text_delta" => {
                        let t = d["text"].as_str().unwrap_or("").to_string();
                        self.text.push_str(&t);
                        Ok(t)
                    }
                    "input_json_delta" => {
                        if let Some(c) = self.calls.last_mut() {
                            c.2.push_str(d["partial_json"].as_str().unwrap_or(""));
                        }
                        Ok(String::new())
                    }
                    _ => Ok(String::new()),
                }
            }
            "message_stop" => {
                self.done = true;
                Ok(String::new())
            }
            "error" => Err(j["error"]["message"].as_str().unwrap_or("error").to_string()),
            _ => Ok(String::new()),
        }
    }

    fn finish(self) -> Msg {
        let calls = self
            .calls
            .into_iter()
            .enumerate()
            .filter(|(_, c)| !c.1.is_empty())
            .map(|(k, (id, name, args))| Call { id: if id.is_empty() { format!("call_{}", k + 1) } else { id }, name, args: serde_json::from_str(if args.trim().is_empty() { "{}" } else { &args }).unwrap_or(json!({})) })
            .collect();
        Msg { role: Role::Assistant, text: self.text, calls, call_id: String::new(), name: String::new(), images: Vec::new(), docs: Vec::new() }
    }
}

/// What Ollama tells of a model: its context window, whether it takes tools.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Shown {
    pub ctx: Option<u64>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
}

/// The window asked of Ollama (its own default, 4096 tokens, is soon
/// outgrown by the tools and a tab read): the model's, up to this.
const OLLAMA_CTX: u64 = 16384;

/// Asked once a model (`/api/show`); nothing when it fails.
fn ollama_show(p: &Provider) -> Shown {
    static SEEN: std::sync::Mutex<Option<std::collections::HashMap<String, Shown>>> = std::sync::Mutex::new(None);
    let key = format!("{}\t{}", p.base(), p.model);
    if let Some(s) = SEEN.lock().unwrap().get_or_insert_default().get(&key) {
        return s.clone();
    }
    let got = agent()
        .post(&format!("{}/api/show", p.base()))
        .header("content-type", "application/json")
        .send(json!({"model": p.model}).to_string())
        .ok()
        .filter(|r| r.status().as_u16() < 400)
        .and_then(|mut r| r.body_mut().read_to_string().ok())
        .and_then(|b| serde_json::from_str::<Value>(&b).ok());
    let Some(j) = got else { return Shown::default() };
    let s = shown(&j);
    SEEN.lock().unwrap().get_or_insert_default().insert(key, s.clone());
    s
}

fn shown(j: &Value) -> Shown {
    let ctx = j.get("model_info").and_then(Value::as_object).and_then(|m| m.iter().find(|(k, _)| k.ends_with(".context_length")).and_then(|(_, v)| v.as_u64()));
    let caps = j.get("capabilities").and_then(Value::as_array);
    let tools = caps.map(|c| c.iter().any(|x| x == "tools"));
    let vision = caps.map(|c| c.iter().any(|x| x == "vision"));
    Shown { ctx, tools, vision }
}

/// Said to a model that can't see pictures, in place of them.
fn blind(images: &[Image]) -> String {
    format!("The user attached {} picture(s) ({}), but this model can't see pictures: say so, and that a model with vision is needed for them.", images.len(), images.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(", "))
}

fn ollama_body(turn: &Turn, history: &[Msg], shown: &Shown) -> Value {
    let mut msgs = vec![json!({"role": "system", "content": turn.system})];
    for m in history {
        msgs.push(match m.role {
            Role::User if !m.images.is_empty() && shown.vision == Some(false) => json!({"role": "user", "content": format!("{}\n\n({})", m.said(), blind(&m.images))}),
            Role::User if !m.images.is_empty() => json!({"role": "user", "content": m.said(), "images": m.images.iter().map(|i| i.data.as_str()).collect::<Vec<_>>()}),
            Role::User => json!({"role": "user", "content": m.said()}),
            Role::Assistant => {
                let calls: Vec<Value> = m.calls.iter().map(|c| json!({"function": {"name": c.name, "arguments": c.args}})).collect();
                if calls.is_empty() {
                    json!({"role": "assistant", "content": m.text})
                } else {
                    json!({"role": "assistant", "content": m.text, "tool_calls": calls})
                }
            }
            Role::Tool => json!({"role": "tool", "content": m.text, "tool_name": m.name}),
        });
    }
    let tools: Vec<Value> = turn.tools.iter().map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.about, "parameters": t.params}})).collect();
    let mut body = json!({"model": turn.provider.model, "messages": msgs, "stream": true});
    // (A model without tools would be refused them: it only talks then.)
    if shown.tools != Some(false) && !tools.is_empty() {
        body["tools"] = Value::Array(tools);
    }
    if let Some(n) = shown.ctx {
        body["options"] = json!({"num_ctx": n.min(OLLAMA_CTX)});
    }
    body
}

fn openai_body(turn: &Turn, history: &[Msg]) -> Value {
    let mut msgs = vec![json!({"role": "system", "content": turn.system})];
    for m in history {
        msgs.push(match m.role {
            Role::User if !m.images.is_empty() => {
                let mut c = vec![json!({"type": "text", "text": m.said()})];
                c.extend(m.images.iter().map(|i| json!({"type": "image_url", "image_url": {"url": format!("data:{};base64,{}", i.mime, i.data)}})));
                json!({"role": "user", "content": c})
            }
            Role::User => json!({"role": "user", "content": m.said()}),
            Role::Assistant => {
                let calls: Vec<Value> = m.calls.iter().map(|c| json!({"id": c.id, "type": "function", "function": {"name": c.name, "arguments": c.args.to_string()}})).collect();
                if calls.is_empty() {
                    json!({"role": "assistant", "content": m.text})
                } else {
                    json!({"role": "assistant", "content": if m.text.is_empty() { Value::Null } else { Value::String(m.text.clone()) }, "tool_calls": calls})
                }
            }
            Role::Tool => json!({"role": "tool", "tool_call_id": m.call_id, "content": m.text}),
        });
    }
    let tools: Vec<Value> = turn.tools.iter().map(|t| json!({"type": "function", "function": {"name": t.name, "description": t.about, "parameters": t.params}})).collect();
    json!({"model": turn.provider.model, "messages": msgs, "tools": tools, "stream": true})
}

fn anthropic_body(turn: &Turn, history: &[Msg]) -> Value {
    let mut msgs: Vec<Value> = Vec::new();
    for m in history {
        match m.role {
            Role::User => {
                let mut c: Vec<Value> = m.images.iter().map(|i| json!({"type": "image", "source": {"type": "base64", "media_type": i.mime, "data": i.data}})).collect();
                c.push(json!({"type": "text", "text": m.said()}));
                msgs.push(json!({"role": "user", "content": c}));
            }
            Role::Assistant => {
                let mut c: Vec<Value> = Vec::new();
                if !m.text.trim().is_empty() {
                    c.push(json!({"type": "text", "text": m.text}));
                }
                for k in &m.calls {
                    c.push(json!({"type": "tool_use", "id": k.id, "name": k.name, "input": if k.args.is_object() { k.args.clone() } else { json!({}) }}));
                }
                if c.is_empty() {
                    c.push(json!({"type": "text", "text": "…"}));
                }
                msgs.push(json!({"role": "assistant", "content": c}));
            }
            Role::Tool => {
                let block = json!({"type": "tool_result", "tool_use_id": m.call_id, "content": m.text});
                // (A turn's answers in one message.)
                match msgs.last_mut() {
                    Some(last) if last["role"] == "user" && last["content"][0]["type"] == "tool_result" => {
                        if let Some(a) = last["content"].as_array_mut() {
                            a.push(block);
                        }
                    }
                    _ => msgs.push(json!({"role": "user", "content": [block]})),
                }
            }
        }
    }
    let tools: Vec<Value> = turn.tools.iter().map(|t| json!({"name": t.name, "description": t.about, "input_schema": t.params})).collect();
    json!({"model": turn.provider.model, "max_tokens": 8192, "system": turn.system, "messages": msgs, "tools": tools, "stream": true})
}

#[cfg(test)]
mod tests {
    #[test]
    fn english_in_russian_answers() {
        use super::english_slip;
        assert!(!english_slip("Зачем: скрипт считает выручку по месяцам из `orders`."));
        assert!(!english_slip("Вот исправление:\n```sql\nselect customer_id, sum(total) from orders group by customer_id order by 2 desc;\n-- this is the total of the orders for each customer\n```\nТеперь всё сходится."));
        assert!(!english_slip("Колонки:\nid name email phone created total\nВсё верно."));
        assert!(!english_slip("Таблица orders содержит customer_id и total, а customers — name."));
        assert!(english_slip("This script creates a temporary table of active customers and then selects the ones who left."));
        assert!(english_slip("Зачем: снимок удержания клиентов.\n\nThe delete at the end removes old rows from big_orders, and it is not reversible.\n\nРиски: удаление."));
        assert!(!english_slip("Ок"));
    }

    use super::*;

    #[test]
    fn streams_put_together() {
        // OpenAI's: a call's arguments in pieces.
        let mut a = Acc::default();
        a.openai(&json!({"choices": [{"delta": {"content": "Hi"}}]}));
        a.openai(&json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "id": "c1", "function": {"name": "read_tab", "arguments": "{\"tab"}}]}}]}));
        a.openai(&json!({"choices": [{"delta": {"tool_calls": [{"index": 0, "function": {"arguments": "_id\":\"x\"}"}}]}}]}));
        let m = a.finish();
        assert_eq!(m.text, "Hi");
        assert_eq!(m.calls, vec![Call { id: "c1".into(), name: "read_tab".into(), args: json!({"tab_id": "x"}) }]);
        // Anthropic's.
        let mut a = Acc::default();
        a.anthropic(&json!({"type": "content_block_delta", "delta": {"type": "text_delta", "text": "Ok"}})).unwrap();
        a.anthropic(&json!({"type": "content_block_start", "content_block": {"type": "tool_use", "id": "t1", "name": "list_tabs", "input": {}}})).unwrap();
        a.anthropic(&json!({"type": "content_block_delta", "delta": {"type": "input_json_delta", "partial_json": ""}})).unwrap();
        a.anthropic(&json!({"type": "message_stop"})).unwrap();
        let m = a.finish();
        assert!(a_done(&m));
        assert_eq!(m.calls[0].name, "list_tabs");
        assert_eq!(m.calls[0].args, json!({}));
        // Ollama's: arguments as an object.
        let mut a = Acc::default();
        a.ollama(&json!({"message": {"content": "", "tool_calls": [{"function": {"name": "note_read", "arguments": {"name": "x"}}}]}, "done": true}));
        assert!(a.done);
        let m = a.finish();
        assert_eq!(m.calls[0].args, json!({"name": "x"}));
    }

    fn a_done(m: &Msg) -> bool {
        m.text == "Ok"
    }

    #[test]
    fn text_arguments_typed() {
        let schema = json!({"type": "object", "properties": {"tab_id": {"type": "string"}, "max_rows": {"type": "integer"}, "edits": {"type": "array"}}});
        let mut a = json!({"tab_id": 1234, "max_rows": "5", "edits": "[{\"find\": \"a\"}]", "other": 1});
        typed(&mut a, &schema);
        assert_eq!(a, json!({"tab_id": "1234", "max_rows": 5, "edits": [{"find": "a"}], "other": 1}));
    }

    #[test]
    fn pictures_to_each_api() {
        let img = Image { name: "a.png".into(), mime: "image/png".into(), data: "QUJD".into() };
        let mut m = Msg::user("что тут?");
        m.images.push(img);
        let turn = Turn { remind: String::new(), russian: false, provider: Provider { id: "o".into(), name: "o".into(), api: Api::Ollama, url: String::new(), model: "m".into() }, key: None, system: "s".into(), history: Vec::new(), tools: Vec::new() };
        let h = vec![m];
        let b = ollama_body(&turn, &h, &Shown { vision: Some(true), ..Default::default() });
        assert_eq!(b["messages"][1]["images"][0], "QUJD");
        let b = ollama_body(&turn, &h, &Shown { vision: Some(false), ..Default::default() });
        assert!(b["messages"][1].get("images").is_none() && b["messages"][1]["content"].as_str().unwrap().contains("can't see pictures"));
        let b = openai_body(&turn, &h);
        assert_eq!(b["messages"][1]["content"][1]["image_url"]["url"], "data:image/png;base64,QUJD");
        let b = anthropic_body(&turn, &h);
        assert_eq!((b["messages"][0]["content"][0]["source"]["data"].as_str(), b["messages"][0]["content"][1]["text"].as_str()), (Some("QUJD"), Some("что тут?")));
    }

    #[test]
    fn made_up_answers() {
        assert_eq!(made_up("Создаю PDF.\n\n<tool_response>\nPDF создан\n</tool_response>").as_deref(), Some("Создаю PDF."));
        assert_eq!(made_up("x <tool_response> обрыв").as_deref(), Some("x"));
        assert!(made_up("Таблица содержит 3000 строк.").is_none());
    }

    #[test]
    fn ollama_window_and_tools() {
        let j = json!({"model_info": {"qwen2.context_length": 32768, "qwen2.block_count": 28}, "capabilities": ["completion", "tools"]});
        let sh = shown(&j);
        assert_eq!(sh, Shown { ctx: Some(32768), tools: Some(true), vision: Some(false) });
        let turn = Turn { remind: String::new(), russian: false, provider: Provider { id: "o".into(), name: "o".into(), api: Api::Ollama, url: String::new(), model: "m".into() }, key: None, system: "s".into(), history: Vec::new(), tools: vec![ToolDef { name: "read_tab", about: "x", params: json!({}) }] };
        let b = ollama_body(&turn, &[], &sh);
        assert_eq!((b["options"]["num_ctx"].as_u64(), b["tools"].as_array().map(Vec::len)), (Some(16384), Some(1)));
        let b = ollama_body(&turn, &[], &Shown { ctx: Some(8192), tools: Some(false), vision: None });
        assert_eq!((b["options"]["num_ctx"].as_u64(), b.get("tools")), (Some(8192), None));
        let b = ollama_body(&turn, &[], &Shown::default());
        assert!(b.get("options").is_none() && b.get("tools").is_some());
    }

    #[test]
    fn calls_written_as_text() {
        let names = ["read_tab", "edit_tab"];
        let (rest, c) = calls_in_text(r#"{"name": "read_tab", "arguments": {"tab_id": "x"}}"#, &names).unwrap();
        assert_eq!((rest.as_str(), c[0].name.as_str(), c[0].args.clone()), ("", "read_tab", json!({"tab_id": "x"})));
        let (rest, c) = calls_in_text("Сейчас посмотрю.\n<tool_call>\n{\"name\": \"read_tab\", \"arguments\": {}}\n</tool_call>", &names).unwrap();
        assert_eq!((rest.as_str(), c.len()), ("Сейчас посмотрю.", 1));
        let (rest, c) = calls_in_text("Исправлю:\n```json\n{\"name\": \"edit_tab\", \"arguments\": \"{\\\"text\\\": \\\"a\\\"}\"}\n```\nготово", &names).unwrap();
        assert_eq!((rest.as_str(), c[0].args.clone()), ("Исправлю:\n\nготово", json!({"text": "a"})));
        let (_, c) = calls_in_text("{\"name\": \"read_tab\", \"arguments\": {}}\n{\"name\": \"edit_tab\", \"arguments\": {}}", &names).unwrap();
        assert_eq!(c.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["call_1", "call_2"]);
        let (rest, c) = calls_in_text("```sql\nedit_tab {\n  \"edits\": [{\"find\": \"a\", \"replace\": \"b\"}]\n}\n```", &names).unwrap();
        assert_eq!((rest.as_str(), c[0].name.as_str()), ("", "edit_tab"));
        let (_, c) = calls_in_text("read_tab({\"tab_id\": \"x\"})", &names).unwrap();
        assert_eq!(c[0].args, json!({"tab_id": "x"}));
        assert!(calls_in_text("```sql\nselect read_tab from t\n```", &names).is_none());
        let (rest, c) = calls_in_text("Смотрю.\n<function=edit_tab>\n<parameter=edits>\n[{\"find\": \"a\", \"replace\": \"b\"}]\n</parameter>\n<parameter=tab_id>\n12ab\n</parameter>\n</function>\n</tool_call>", &names).unwrap();
        assert_eq!((rest.as_str(), c[0].name.as_str(), c[0].args.clone()), ("Смотрю.", "edit_tab", json!({"edits": [{"find": "a", "replace": "b"}], "tab_id": "12ab"})));
        let (_, c) = calls_in_text("<tool_call>\n<function=read_tab>\n</function>\n</tool_call>\n<tool_call><function=edit_tab><parameter=text>select 1;\nselect 2;</parameter></function></tool_call>", &names).unwrap();
        assert_eq!((c.len(), c[1].args.clone()), (2, json!({"text": "select 1;\nselect 2;"})));
        // Not a tool there is, or plain JSON in an answer: left as text.
        assert!(calls_in_text(r#"{"name": "drop_db", "arguments": {}}"#, &names).is_none());
        assert!(calls_in_text("```json\n{\"id\": 1}\n```", &names).is_none());
        assert!(calls_in_text("Просто ответ.", &names).is_none());
    }

    #[test]
    fn tool_answers_go_together_for_anthropic() {
        let call = Call { id: "t1".into(), name: "a".into(), args: json!({}) };
        let call2 = Call { id: "t2".into(), name: "b".into(), args: json!({}) };
        let turn = Turn { remind: String::new(), russian: false, provider: Provider { api: Api::Anthropic, model: "m".into(), ..Default::default() }, key: None, system: "s".into(), history: Vec::new(), tools: Vec::new() };
        let h = vec![Msg::user("q"), Msg { role: Role::Assistant, text: String::new(), calls: vec![call.clone(), call2.clone()], call_id: String::new(), name: String::new(), images: Vec::new(), docs: Vec::new() }, Msg::tool(&call, "1"), Msg::tool(&call2, "2")];
        let b = anthropic_body(&turn, &h);
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2]["content"].as_array().unwrap().len(), 2);
    }
}
