//! A language model to talk to about the code: Ollama on this computer, or
//! a service (any OpenAI-compatible one, Anthropic's). It sees the tabs,
//! boards, dashboards and the databases' schemas through tools; runs
//! queries only when the settings allow it.

pub mod docs;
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
}

impl Msg {
    pub fn user(text: impl Into<String>) -> Msg {
        Msg { role: Role::User, text: text.into(), calls: Vec::new(), call_id: String::new(), name: String::new() }
    }

    pub fn tool(call: &Call, text: impl Into<String>) -> Msg {
        Msg { role: Role::Tool, text: text.into(), calls: Vec::new(), call_id: call.id.clone(), name: call.name.clone() }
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
}

/// The longest a turn goes back and forth with tools.
const ROUNDS: usize = 40;

pub fn start(turn: Turn, tx: Sender<Ev>, back: Receiver<Vec<Msg>>, stop: Arc<AtomicBool>, ctx: egui::Context) {
    std::thread::Builder::new()
        .name("ai".into())
        .spawn(move || {
            let mut history = turn.history.clone();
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
    let (url, body) = match p.api {
        Api::Ollama => (format!("{}/api/chat", p.base()), ollama_body(turn, history)),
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
    Ok(acc.finish())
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
        Msg { role: Role::Assistant, text: self.text, calls, call_id: String::new(), name: String::new() }
    }
}

fn ollama_body(turn: &Turn, history: &[Msg]) -> Value {
    let mut msgs = vec![json!({"role": "system", "content": turn.system})];
    for m in history {
        msgs.push(match m.role {
            Role::User => json!({"role": "user", "content": m.text}),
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
    json!({"model": turn.provider.model, "messages": msgs, "tools": tools, "stream": true})
}

fn openai_body(turn: &Turn, history: &[Msg]) -> Value {
    let mut msgs = vec![json!({"role": "system", "content": turn.system})];
    for m in history {
        msgs.push(match m.role {
            Role::User => json!({"role": "user", "content": m.text}),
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
            Role::User => msgs.push(json!({"role": "user", "content": [{"type": "text", "text": m.text}]})),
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
    fn tool_answers_go_together_for_anthropic() {
        let call = Call { id: "t1".into(), name: "a".into(), args: json!({}) };
        let call2 = Call { id: "t2".into(), name: "b".into(), args: json!({}) };
        let turn = Turn { provider: Provider { api: Api::Anthropic, model: "m".into(), ..Default::default() }, key: None, system: "s".into(), history: Vec::new(), tools: Vec::new() };
        let h = vec![Msg::user("q"), Msg { role: Role::Assistant, text: String::new(), calls: vec![call.clone(), call2.clone()], call_id: String::new(), name: String::new() }, Msg::tool(&call, "1"), Msg::tool(&call2, "2")];
        let b = anthropic_body(&turn, &h);
        let msgs = b["messages"].as_array().unwrap();
        assert_eq!(msgs.len(), 3);
        assert_eq!(msgs[2]["content"].as_array().unwrap().len(), 2);
    }
}
