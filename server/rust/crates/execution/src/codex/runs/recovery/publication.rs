//! Recovery publication for completed output and interrupted reasoning.
use super::{Evidence, Journal, Result, error};
use crate::codex::{
    output::Effects,
    runs::{Projector, admission, timestamp},
};
use agentsdock_chat::sequence::Sequence;
use serde_json::{Value, json};
use std::io::{self, Write};

const MAX_ITEMS: usize = 32;
const MAX_TEXT_BYTES: usize = 4 * 1024 * 1024;

pub(super) struct Budget(usize);
impl Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| io::Error::other("recovery output budget exceeded"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Observed {
    pub evidence: Evidence,
    pub prefix: Prefix,
}

#[derive(Default)]
pub(super) enum Prefix {
    #[default]
    Unsupported,
    Output {
        start: Sequence,
        events: Vec<Value>,
        budget: Budget,
    },
}

fn sequence(value: &Value) -> Option<Sequence> {
    Sequence::positive(value.as_number()?.to_string())
}

impl Observed {
    pub fn observe(&mut self, event: &Value) {
        let idle = matches!(self.evidence, Evidence::Idle);
        self.evidence.observe(event);
        if !matches!(self.evidence, Evidence::Started { .. }) {
            self.prefix = Prefix::Unsupported;
        } else if idle {
            // Other requests can carry durable job, file or routing metadata.
            // Recover only a recognized ordinary prompt until those owners
            // can supply the corresponding terminal metadata.
            let allowed = [
                "seq",
                "id",
                "session_id",
                "ts",
                "type",
                "run_id",
                "backend",
                "transport",
                "provider_thread_id",
                "client_request_id",
                "prompt",
                "file_ids",
                "model",
                "effort",
                "queued_id",
            ];
            if event["prompt"].is_string()
                && event
                    .get("file_ids")
                    .is_none_or(|ids| ids.as_array().is_some_and(Vec::is_empty))
                && event
                    .as_object()
                    .is_some_and(|row| row.keys().all(|key| allowed.contains(&key.as_str())))
                && let Some(start) = sequence(&event["seq"])
            {
                self.prefix = Prefix::Output {
                    start,
                    events: Vec::new(),
                    budget: Budget(MAX_TEXT_BYTES),
                };
            }
        } else if !self.prefix.record(event) {
            self.prefix = Prefix::Unsupported;
        }
    }
}

impl Prefix {
    fn record(&mut self, event: &Value) -> bool {
        let Self::Output {
            start,
            events,
            budget,
        } = self
        else {
            return false;
        };
        let Some(
            kind @ ("assistant_text" | "reasoning_summary" | "reasoning_text" | "tool_started"
            | "tool_finished"),
        ) = event["type"].as_str()
        else {
            return false;
        };
        let reasoning = matches!(kind, "reasoning_summary" | "reasoning_text");
        if events.len() == MAX_ITEMS * 2
            || event.get("partial").is_some_and(|partial| {
                !reasoning
                    || partial != &Value::Bool(true)
                    || event.get("reasoning_after_seq").is_none()
            })
        {
            return false;
        }
        if let Some(anchor) = event.get("reasoning_after_seq") {
            // Historical turn items carry order but do not preserve live
            // delta anchors. Retain a valid existing anchor without treating
            // it as a discrepancy with the historical projection.
            if !reasoning
                || !sequence(anchor)
                    .zip(sequence(&event["seq"]))
                    .is_some_and(|(anchor, at)| &anchor >= start && anchor < at)
            {
                return false;
            }
        }
        let Some(fields) = event.as_object() else {
            return false;
        };
        let mut output = serde_json::Map::new();
        for (key, value) in fields {
            match key.as_str() {
                "seq" | "id" | "session_id" | "ts" | "reasoning_after_seq" => continue,
                "type"
                | "backend"
                | "run_id"
                | "provider_thread_id"
                | "provider_turn_id"
                | "provider_initial_turn_id"
                | "item_id"
                | "phase"
                | "text"
                    if value.is_string() => {}
                "tool" if matches!(kind, "tool_started" | "tool_finished") && value.is_object() => {
                }
                "tool_id" | "output" if kind == "tool_finished" && value.is_string() => {}
                "exit_code" if kind == "tool_finished" && value.as_i64().is_some() => {}
                "is_error" if kind == "tool_finished" && value.is_boolean() => {}
                "partial" if reasoning => {}
                _ => return false,
            }
            if serde_json::to_writer(&mut *budget, value).is_err() {
                return false;
            }
            output.insert(key.clone(), value.clone());
        }
        events.push(Value::Object(output));
        true
    }
}

pub(super) async fn commit_interrupted(
    journal: &Journal,
    prefix: Prefix,
    run: &str,
    thread: &str,
    turn: &str,
    history: &Value,
) -> Result<bool> {
    let Prefix::Output { events, .. } = prefix else {
        return Ok(false);
    };
    let Some([user, reasoning @ ..]) = history["items"].as_array().map(Vec::as_slice) else {
        return Ok(false);
    };
    if !plain_user(user)
        || !history["error"].is_null()
        || reasoning.len() > MAX_ITEMS
        || !distinct_item_ids(reasoning.iter())
        || !supported_reasoning(reasoning, 0)
    {
        return Ok(false);
    }
    let timestamp = timestamp()?;
    let (output, terminal) = project_history(
        journal,
        run,
        thread,
        turn,
        "interrupted",
        reasoning.iter(),
        &timestamp,
    )?;
    let partial_start = events
        .iter()
        .position(|event| event["partial"] == true)
        .unwrap_or(events.len());
    let (committed, partial) = events.split_at(partial_start);
    // A matching full prefix can be extended only at its end. If partial
    // output already follows it, there is no safe place to insert a missing
    // earlier item. An item cannot be both a historical completion and an
    // unmatched partial stream.
    if !output.starts_with(committed)
        || (!partial.is_empty()
            && (committed.len() != output.len()
                || !proven_partial_reasoning(partial, run, thread, turn)
                || partial
                    .iter()
                    .any(|event| reasoning.iter().any(|item| item["id"] == event["item_id"]))))
    {
        return Ok(false);
    }
    publish_suffix(
        journal,
        run,
        thread,
        output,
        terminal,
        committed.len(),
        &timestamp,
    )
    .await
}

fn proven_partial_reasoning(events: &[Value], run: &str, thread: &str, turn: &str) -> bool {
    let mut items = std::collections::HashSet::new();
    events.iter().all(|event| {
        let phase = match event["type"].as_str() {
            Some("reasoning_summary") => "summary",
            Some("reasoning_text") => "reasoning",
            _ => return false,
        };
        event["partial"] == true
            && event["phase"] == phase
            && event["backend"] == "codex"
            && event["run_id"] == run
            && event["provider_thread_id"] == thread
            && event["provider_turn_id"] == turn
            && event["provider_initial_turn_id"] == turn
            && event["text"]
                .as_str()
                .is_some_and(|text| !text.trim().is_empty())
            && event["item_id"]
                .as_str()
                .is_some_and(|id| !id.is_empty() && id.len() <= 512 && items.insert((id, phase)))
    })
}

fn plain_user(user: &Value) -> bool {
    user["type"] == "userMessage"
        && user["content"].as_array().is_some_and(|content| {
            !content.is_empty() && content.iter().all(|item| item["type"] == "text")
        })
}

pub(super) async fn commit_completed(
    journal: &Journal,
    prefix: Prefix,
    run: &str,
    thread: &str,
    turn: &str,
    history: &Value,
) -> Result<bool> {
    let Prefix::Output { events: prefix, .. } = prefix else {
        return Ok(false);
    };
    if !history["error"].is_null() {
        return Ok(false);
    }
    let Some([user, output @ .., answer]) = history["items"].as_array().map(Vec::as_slice) else {
        return Ok(false);
    };
    if !plain_user(user)
        || answer["type"] != "agentMessage"
        || !matches!(answer["phase"].as_str(), None | Some("final_answer"))
        || !supported_output(output, answer)
    {
        return Ok(false);
    }

    let timestamp = timestamp()?;
    let (output, terminal) = project_history(
        journal,
        run,
        thread,
        turn,
        "completed",
        output.iter().chain([answer]),
        &timestamp,
    )?;
    if output
        .last()
        .is_none_or(|answer| answer["type"] != "assistant_text")
        || !output.starts_with(&prefix)
    {
        return Ok(false);
    }
    publish_suffix(
        journal,
        run,
        thread,
        output,
        terminal,
        prefix.len(),
        &timestamp,
    )
    .await
}

// Use the same mapping as live projection. These frames represent exact
// historical items and are never sent to the SDK.
fn project_history<'a>(
    journal: &Journal,
    run: &str,
    thread: &str,
    turn: &str,
    status: &str,
    items: impl Iterator<Item = &'a Value>,
    timestamp: &str,
) -> Result<(Vec<Value>, Value)> {
    let after: Value = serde_json::from_str(journal.tip().as_str())
        .map_err(|_| error(503, "native recovery journal cursor is invalid"))?;
    let mut mapper = Projector::new(run.into(), thread.into())?;
    let terminal = json!({"id":turn,"status":status});
    let notices = std::iter::once((
        "turn/started",
        json!({"threadId":thread,"turn":{"id":turn}}),
    ))
    .chain(items.map(|item| {
        (
            "item/completed",
            json!({"threadId":thread,"turnId":turn,"item":item}),
        )
    }))
    .chain([("turn/completed", json!({"threadId":thread,"turn":terminal}))]);
    let mut output = Vec::new();
    let mut terminal = None;
    for (index, (method, params)) in notices.into_iter().enumerate() {
        let effects = mapper.push(
            index as u64 + 1,
            &json!({"method":method,"params":params}),
            false,
            after.clone(),
            timestamp,
        )?;
        output.extend(effects.durable);
        terminal = effects.terminal;
    }
    Ok((
        output,
        terminal.ok_or_else(|| error(503, "native recovery terminal projection is unavailable"))?,
    ))
}

async fn publish_suffix(
    journal: &Journal,
    run: &str,
    thread: &str,
    output: Vec<Value>,
    terminal: Value,
    committed: usize,
    timestamp: &str,
) -> Result<bool> {
    let mut budget = Budget(MAX_TEXT_BYTES);
    if output
        .iter()
        .filter_map(Value::as_object)
        .flat_map(|event| event.values())
        .any(|value| serde_json::to_writer(&mut budget, value).is_err())
    {
        return Ok(false);
    }
    let missing = Effects {
        durable: output.into_iter().skip(committed).collect(),
        ..Default::default()
    };
    missing.commit(journal, timestamp).await?;
    admission::finish(journal, run, thread, &terminal, Default::default()).await?;
    Ok(true)
}

fn supported_output(intermediate: &[Value], answer: &Value) -> bool {
    let Some(text) = answer["text"].as_str().filter(|text| !text.is_empty()) else {
        return false;
    };
    let bytes = text.len();
    if intermediate.len() + 1 > MAX_ITEMS || !distinct_item_ids(intermediate.iter().chain([answer]))
    {
        return false;
    }
    if let [command] = intermediate
        && command["type"] == "commandExecution"
    {
        // A single completed command with its persisted result can be
        // projected without replaying a tool or guessing interleaved starts.
        let (Some(cmd), Some(cwd), Some(output)) = (
            command["command"].as_str(),
            command["cwd"].as_str(),
            command["aggregatedOutput"].as_str(),
        ) else {
            return false;
        };
        return command["status"] == "completed"
            && command["exitCode"].as_i64().is_some()
            && !cmd.is_empty()
            && bytes + cmd.len() + cwd.len() + output.len() <= MAX_TEXT_BYTES;
    }
    supported_reasoning(intermediate, bytes)
}

fn distinct_item_ids<'a>(mut items: impl Iterator<Item = &'a Value>) -> bool {
    let mut ids = std::collections::HashSet::new();
    items.all(|item| {
        item["id"]
            .as_str()
            .is_some_and(|id| !id.is_empty() && id.len() <= 512 && ids.insert(id))
    })
}

fn supported_reasoning(items: &[Value], mut bytes: usize) -> bool {
    items.iter().all(|item| {
        if item["type"] != "reasoning" {
            return false;
        }
        let (Some(summary), Some(content)) =
            (item["summary"].as_array(), item["content"].as_array())
        else {
            return false;
        };
        let mut visible = false;
        for part in summary.iter().chain(content) {
            let Some(part) = part.as_str() else {
                return false;
            };
            visible |= !agentsdock_sessions::scalar::trim(part).is_empty();
            bytes += part.len();
            if bytes > MAX_TEXT_BYTES {
                return false;
            }
        }
        visible
    }) && bytes <= MAX_TEXT_BYTES
}
