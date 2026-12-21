use crate::api::Event;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Instant;

pub struct Btw {
    pub parent: String,
    pub question: String,
    pub request_id: String,
    pub session: Option<String>,
    pub inherited: u64,
    pub inherited_context: String,
    pub inherited_open: bool,
    pub context_open: bool,
    pub tools_open: bool,
    pub calls: u64,
    pub tools: BTreeMap<String, String>,
    pub tool_args: BTreeMap<String, String>,
    tool_order: Vec<String>,
    pub messages: Vec<Value>,
    pub answer: String,
    pub error: Option<String>,
    pub started: Instant,
    pub finished: Option<Instant>,
    pub running: bool,
    pub refreshing: bool,
    pub synced: bool,
    pub last_refresh: Option<Instant>,
    head: i64,
    partials: BTreeMap<String, u64>,
}

#[derive(Clone, Debug)]
pub struct ToolRow {
    pub name: String,
    pub state: String,
    pub nested: bool,
    pub arg: String,
}

fn tool_arg(name: &str, args: &str) -> String {
    let v: Value = serde_json::from_str(args).unwrap_or(Value::Null);
    if !v.is_object() {
        return String::new();
    }
    let st = |k: &str| {
        v.get(k)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let first = |s: &str| {
        s.lines()
            .next()
            .unwrap_or_default()
            .chars()
            .take(64)
            .collect::<String>()
    };
    match name {
        "read" | "edit" | "write" | "patch" => st("path"),
        "bash" => first(&st("command")),
        "grep" | "web_search" => [st("pattern"), st("query"), st("path")]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(" "),
        "web_fetch" | "firecrawl" => st("url"),
        "code" => first(&st("code")),
        _ => ["pattern", "path", "query", "url", "name"]
            .iter()
            .find_map(|k| v.get(*k).and_then(Value::as_str))
            .unwrap_or_default()
            .chars()
            .take(64)
            .collect(),
    }
}

fn normalize_message(v: &Value, index: usize) -> Value {
    if v.get("parts").is_some() {
        return v.clone();
    }
    let mut parts = Vec::new();
    match v.get("content") {
        Some(Value::String(s)) => parts.push(serde_json::json!({"type": "text", "text": s})),
        Some(Value::Array(a)) => {
            for p in a {
                if let Some(s) = p.as_str() {
                    parts.push(serde_json::json!({"type": "text", "text": s}));
                } else if let Some(s) = p.get("text").and_then(Value::as_str) {
                    parts.push(serde_json::json!({"type": "text", "text": s}));
                }
            }
        }
        _ => {}
    }
    serde_json::json!({
        "id": v.get("id").and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| format!("inherited-{index}")),
        "role": v.get("role").and_then(Value::as_str).unwrap_or("message"),
        "parts": parts,
    })
}

impl Btw {
    pub fn new(parent: String, question: String) -> Self {
        Self {
            parent,
            question,
            request_id: uuid::Uuid::new_v4().to_string(),
            session: None,
            inherited: 0,
            inherited_context: String::new(),
            inherited_open: false,
            context_open: false,
            tools_open: false,
            calls: 0,
            tools: BTreeMap::new(),
            tool_args: BTreeMap::new(),
            tool_order: Vec::new(),
            messages: Vec::new(),
            answer: String::new(),
            error: None,
            started: Instant::now(),
            finished: None,
            running: true,
            refreshing: false,
            synced: false,
            last_refresh: None,
            head: 0,
            partials: BTreeMap::new(),
        }
    }

    fn tool_event(&mut self, kind: &str, d: &Value) {
        if kind == "code.call" {
            let id = format!("{}:{}:{}", d["parent_call_id"], d["cell"], d["index"]);
            if !self.tools.contains_key(&id) {
                self.tool_order.push(id.clone());
            }
            self.tools.insert(
                id,
                format!(
                    "- `{}` · {} (nested)",
                    d["tool"].as_str().unwrap_or("tool"),
                    if d["error"].is_null() {
                        "done"
                    } else {
                        "refused or failed"
                    }
                ),
            );
        } else {
            let call = &d["call"];
            if let Some(id) = call["id"].as_str() {
                if !self.tools.contains_key(id) {
                    self.tool_order.push(id.into());
                }
                if let Some(args) = call["arguments"].as_str() {
                    self.tool_args.insert(id.into(), args.to_owned());
                }
                self.tools.insert(
                    id.into(),
                    format!(
                        "- `{}` · {}",
                        call["name"].as_str().unwrap_or("tool"),
                        if kind == "tool_start" {
                            "running"
                        } else if d["result"]["is_error"] == true {
                            "refused or failed"
                        } else {
                            "done"
                        }
                    ),
                );
            }
        }
    }

    pub fn event(&mut self, e: &Event) -> bool {
        let d = &e.data;
        if e.kind == "btw.started"
            && e.session_id.as_deref() == Some(&self.parent)
            && d["request_id"].as_str() == Some(&self.request_id)
        {
            self.session = d["session"].as_str().map(str::to_owned);
            self.inherited = d["inherited"].as_u64().unwrap_or(0);
            return true;
        }
        if self.session.is_none() || e.session_id != self.session {
            return false;
        }
        if e.id > 0 && e.id <= self.head {
            return false;
        }
        if e.id > 0 {
            self.head = e.id;
        }
        if let (Some(req), Some(seq)) = (d["request_id"].as_str(), d["seq"].as_u64()) {
            let seen = self.partials.entry(req.into()).or_default();
            if seq <= *seen {
                return false;
            }
            *seen = seq;
        }
        match e.kind.as_str() {
            "step_start" => self.answer.clear(),
            "btw.budget" => self.calls = d["calls"].as_u64().unwrap_or(self.calls),
            "tool_start" | "tool_end" | "code.call" => self.tool_event(&e.kind, d),
            "text_delta" => self.answer.push_str(d["text"].as_str().unwrap_or("")),
            "message.added" => {
                if !self.messages.iter().any(|m| m["id"] == d["id"]) {
                    self.messages.push(d.clone());
                }
                if d["role"] == "assistant" {
                    self.answer.clear();
                }
            }
            "session.error" => {
                let message: String = d["message"]
                    .as_str()
                    .unwrap_or("Side question failed")
                    .into();
                self.error = Some(message.clone());
                self.answer = message;
            }
            "session.status" if d["status"] == "idle" => {
                self.running = false;
                if self.finished.is_none() {
                    self.finished = Some(Instant::now());
                }
            }
            _ => return false,
        }
        true
    }

    pub fn snapshot(&mut self, state: &Value) {
        self.refreshing = false;
        if state["head"].as_i64().unwrap_or(0) < self.head {
            return;
        }
        let partial = &state["partial"];
        if let Some(req) = partial["request_id"].as_str() {
            let seq = partial["seq"].as_u64().unwrap_or(0);
            if self.partials.get(req).is_some_and(|seen| *seen > seq) {
                return;
            }
            self.partials.insert(req.into(), seq);
        }
        self.head = state["head"].as_i64().unwrap_or(self.head);
        self.calls = state["calls"].as_u64().unwrap_or(self.calls);
        self.inherited = state["inherited"].as_u64().unwrap_or(self.inherited);
        self.running = state["running"].as_bool().unwrap_or(false);
        if !self.running && self.finished.is_none() {
            self.finished = Some(Instant::now());
        }
        self.error = state["error"]
            .as_str()
            .filter(|e| !e.is_empty())
            .map(str::to_owned);
        self.synced = !self.running;
        self.messages = state["messages"].as_array().cloned().unwrap_or_default();
        self.answer = partial["parts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(error) = state["error"].as_str() {
            self.error = Some(error.to_owned());
            self.answer = error.into();
        }
        self.tools.clear();
        self.tool_order.clear();
        for e in state["events"].as_array().into_iter().flatten() {
            self.tool_event(e["type"].as_str().unwrap_or(""), &e["data"]);
        }
    }

    pub fn tool_rows(&self) -> Vec<ToolRow> {
        self.tool_order
            .iter()
            .filter_map(|id| {
                let line = self.tools.get(id)?;
                let rest = line.strip_prefix("- `")?;
                let (name, rest) = rest.split_once("` · ")?;
                let nested = rest.ends_with(" (nested)");
                let state = rest.trim_end_matches(" (nested)").to_owned();
                let args = self.tool_args.get(id).cloned().unwrap_or_default();
                Some(ToolRow {
                    name: name.to_owned(),
                    state,
                    nested,
                    arg: tool_arg(name, &args),
                })
            })
            .collect()
    }

    pub fn final_answer(&self) -> String {
        let answers = self
            .messages
            .iter()
            .filter(|m| m["role"] == "assistant")
            .flat_map(|m| m["parts"].as_array().into_iter().flatten())
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        if answers.trim().is_empty() {
            self.answer.clone()
        } else {
            answers
        }
    }

    pub fn error_message(&self) -> Option<String> {
        self.error.clone().or_else(|| {
            self.answer
                .strip_prefix("Side question failed:")
                .map(|e| e.trim().to_owned())
        })
    }

    pub fn elapsed_text(&self) -> String {
        let end = self.finished.unwrap_or_else(Instant::now);
        let secs = end.saturating_duration_since(self.started).as_secs();
        format!("{}:{:02}", secs / 60, secs % 60)
    }

    pub fn inherited_messages(&self) -> Vec<Value> {
        let Ok(v) = serde_json::from_str::<Value>(&self.inherited_context) else {
            return Vec::new();
        };
        v.get("messages")
            .and_then(Value::as_array)
            .map(|msgs| {
                msgs.iter()
                    .enumerate()
                    .map(|(i, m)| normalize_message(m, i))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn detail(&self) -> String {
        let inherited = if self.inherited_open {
            format!("\n\n```json\n{}\n```", self.inherited_context)
        } else {
            String::new()
        };
        let mut transcript = String::new();
        for m in &self.messages {
            transcript.push_str(&format!(
                "\n\n**{}**\n\n",
                m["role"].as_str().unwrap_or("message")
            ));
            for p in m["parts"].as_array().into_iter().flatten() {
                if p["type"] == "text" {
                    transcript.push_str(p["text"].as_str().unwrap_or(""));
                } else {
                    transcript.push_str(&format!(
                        "\n```json\n{}\n```\n",
                        serde_json::to_string_pretty(p).unwrap_or_default()
                    ));
                }
            }
        }
        let answers = self
            .messages
            .iter()
            .filter(|m| m["role"] == "assistant")
            .flat_map(|m| m["parts"].as_array().into_iter().flatten())
            .filter(|p| p["type"] == "text")
            .filter_map(|p| p["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        format!("Inherited context · {} messages · [i] {}{}\n\nRead-only side question · {}/10 tool calls · {}\n\n{}\n\n{}\n\n{}\n\nContext · [c] {}{}\n\nNot added to the session's context.", self.inherited, if self.inherited_open { "collapse" } else { "expand" }, inherited, self.calls, if self.running { "Running…" } else { "Finished" }, self.tool_order.iter().filter_map(|id| self.tools.get(id).cloned()).collect::<Vec<_>>().join("\n"), answers, self.answer, if self.context_open { "collapse" } else { "expand" }, if self.context_open { transcript } else { String::new() })
    }
}
