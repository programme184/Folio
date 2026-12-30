//! Codex-specific presentation above native ownership. No Claude projection or
//! public authority is inferred from these shapes. Caller commits effects in
//! order before advancing its journal cursor or clearing a live snapshot.
mod dispatch;
mod publication;
mod reasoning;
#[cfg(test)]
mod tests;
pub mod text;
pub mod tools;
use super::error;
use agentsdock_sessions::{
    registry::Result,
    scalar::{or_string, truth},
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default)]
pub struct Effects {
    pub durable: Vec<Value>,
    pub live_changed: bool,
    pub terminal: Option<Value>,
}
pub struct Projector {
    run: String,
    thread: String,
    initial: String,
    current: String,
    completed: BTreeSet<String>,
    sequence: u64,
    assistant: BTreeMap<String, String>,
    plans: BTreeMap<String, String>,
    thoughts: reasoning::Thoughts,
    pending: Option<(String, String)>,
    final_ids: BTreeSet<String>,
    final_text: BTreeSet<String>,
    reasoning_ids: BTreeSet<(String, String)>,
    started: BTreeMap<String, Value>,
    finished: BTreeSet<String>,
    tool_output: BTreeMap<String, String>,
    tool_truncated: BTreeSet<String>,
    tool_limit: usize,
    answer: Vec<String>,
    terminal_error: Option<String>,
    bytes: usize,
    failed: bool,
}
impl Projector {
    /// A validated inline review receipt can precede all output without
    /// a matching turn/started on the outer review operation.
    pub fn for_review(run: String, thread: String, receipt: String) -> Result<Self> {
        if receipt.is_empty() || receipt.len() > 512 || receipt.chars().any(char::is_control) {
            return Err(error(409, "invalid review identity"));
        }
        let mut projector = Self::new(run, thread)?;
        projector.current = receipt.clone();
        projector.initial = receipt;
        Ok(projector)
    }
    pub fn new(run: String, thread: String) -> Result<Self> {
        if [run.as_str(), thread.as_str()]
            .iter()
            .any(|s| s.is_empty() || s.len() > 512 || s.chars().any(char::is_control))
        {
            return Err(error(400, "invalid native output ownership"));
        }
        Ok(Self {
            run,
            thread,
            initial: String::new(),
            current: String::new(),
            completed: BTreeSet::new(),
            sequence: 0,
            assistant: BTreeMap::new(),
            plans: BTreeMap::new(),
            thoughts: reasoning::Thoughts::default(),
            pending: None,
            final_ids: BTreeSet::new(),
            final_text: BTreeSet::new(),
            reasoning_ids: BTreeSet::new(),
            started: BTreeMap::new(),
            finished: BTreeSet::new(),
            tool_output: BTreeMap::new(),
            tool_truncated: BTreeSet::new(),
            tool_limit: 12000,
            answer: vec![],
            terminal_error: None,
            bytes: 0,
            failed: false,
        })
    }
    fn event(&self, kind: &str, mut data: Value) -> Value {
        data["type"] = json!(kind);
        data["run_id"] = json!(self.run);
        data["backend"] = json!("codex");
        data["provider_thread_id"] = json!(self.thread);
        data["provider_turn_id"] = json!(self.current);
        data["provider_initial_turn_id"] = json!(self.initial);
        data
    }
    pub fn snapshot(&self) -> Vec<Value> {
        self.thoughts.snapshot(self)
    }
    pub fn with_tool_output_limit(mut self, characters: usize) -> Result<Self> {
        if !(12000..=2_000_000).contains(&characters) {
            return Err(error(400, "invalid native tool output bound"));
        }
        self.tool_limit = characters;
        Ok(self)
    }
    fn tool_delta(&mut self, id: &str, delta: &str) -> Result<()> {
        if delta.len() > 8 * 1024 * 1024 {
            return Err(error(503, "native tool delta capacity exceeded"));
        }
        let mut text = take(&mut self.tool_output, &mut self.bytes, id);
        text.push_str(delta);
        if text.chars().count() > self.tool_limit {
            self.tool_truncated.insert(id.into());
            text = text
                .chars()
                .rev()
                .take(self.tool_limit)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
        }
        self.bytes += text.len();
        self.tool_output.insert(id.into(), text);
        Ok(())
    }
    fn final_text(&mut self, id: String, value: String, effects: &mut Effects) {
        let value = text::clean(&value);
        if value.is_empty()
            || self.final_ids.contains(&id)
            || !self.final_text.insert(value.clone())
        {
            return;
        }
        self.final_ids.insert(id.clone());
        self.bytes = self.bytes.saturating_add(value.len() * 2);
        self.answer.push(value.clone());
        effects
            .durable
            .push(self.event("assistant_text", json!({"text":value,"item_id":id})));
    }
    fn reasoning(
        &mut self,
        id: String,
        phase: &str,
        value: String,
        after: Option<Value>,
        partial: bool,
        effects: &mut Effects,
    ) {
        let value = agentsdock_sessions::scalar::trim(&value);
        let channel = if phase == "reasoning" {
            "reasoning"
        } else {
            "summary"
        };
        if value.is_empty() || !self.reasoning_ids.insert((id.clone(), channel.into())) {
            return;
        }
        let mut data = json!({"text":value,"phase":phase,"item_id":id});
        if let Some(after) = after {
            data["reasoning_after_seq"] = after;
        }
        if partial {
            data["partial"] = json!(true);
        }
        effects.durable.push(self.event(
            if phase == "reasoning" {
                "reasoning_text"
            } else {
                "reasoning_summary"
            },
            data,
        ));
    }
    fn flush(&mut self, final_answer: bool, effects: &mut Effects) {
        if let Some((id, value)) = self.pending.take() {
            self.bytes -= value.len();
            if final_answer {
                self.final_text(id, value, effects);
            } else {
                self.reasoning(id, "commentary", value, None, false, effects);
            }
        }
    }
    fn start_tool(&mut self, tool: Value, effects: &mut Effects) {
        let id = tool["id"].as_str().expect("validated tool").to_owned();
        if self.started.contains_key(&id) {
            return;
        }
        self.flush(false, effects);
        self.bytes = self.bytes.saturating_add(tool.to_string().len());
        self.started.insert(id, tool.clone());
        effects
            .durable
            .push(self.event("tool_started", json!({"tool":tool})));
    }
}

fn append(
    buffers: &mut BTreeMap<String, String>,
    bytes: &mut usize,
    id: &str,
    delta: &str,
) -> Result<()> {
    let text = buffers.entry(id.into()).or_default();
    if text.len().saturating_add(delta.len()) > 8 * 1024 * 1024
        || bytes.saturating_add(delta.len()) > 64 * 1024 * 1024
    {
        return Err(error(503, "native output buffer capacity exceeded"));
    }
    text.push_str(delta);
    *bytes += delta.len();
    Ok(())
}
fn take(buffers: &mut BTreeMap<String, String>, bytes: &mut usize, id: &str) -> String {
    let text = buffers.remove(id).unwrap_or_default();
    *bytes -= text.len();
    text
}
