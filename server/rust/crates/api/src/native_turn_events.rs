//! Client projection of committed events for opt-in native Codex chats.
use super::{ServiceState, session_facts};
use agentsdock_chat::delivery::Journal;
use agentsdock_storage::private_directory::Directory;
use axum::{
    Json,
    extract::{Path as ApiPath, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};

const READ_LIMIT: u64 = 16 * 1024 * 1024;
static READERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

pub fn enabled(state: &ServiceState, row: &Value) -> bool {
    state.turn_receipts.is_some() && row["_native_text_send"] == 1 && row["backend"] == "codex"
}

pub(crate) async fn index(
    State(state): State<Arc<ServiceState>>,
    ApiPath(id): ApiPath<String>,
) -> Response {
    let Some(snapshot) = snapshot(&state, &id, 0).await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"native timeline index unavailable"})),
        )
            .into_response();
    };
    let mut landmarks: Vec<Value> = Vec::new();
    for event in &snapshot.events {
        if super::turn_queue::event_type(event) {
            continue;
        }
        if let Some(run) = event["run_id"].as_str() {
            let key = format!("turn:{run}");
            if let Some(last) = landmarks.last_mut().filter(|item| item["key"] == key) {
                last["end_seq"] = event["seq"].clone();
                continue;
            }
            let prompt: String = event["prompt"]
                .as_str()
                .unwrap_or("")
                .chars()
                .take(100)
                .collect();
            landmarks.push(json!({"key":key,"kind":"user","start_seq":event["seq"],
                "end_seq":event["seq"],"title":prompt,"preview":prompt,"timestamp":event["ts"]}));
        } else {
            let title = if event["type"] == "backend_changed" {
                "Backend changed"
            } else {
                "Chat created"
            };
            landmarks.push(json!({"key":format!("turn:seq-{}",event["seq"]),"kind":"trace",
                "start_seq":event["seq"],"end_seq":event["seq"],"title":title,"preview":title,"timestamp":event["ts"]}));
        }
    }
    Json(
        json!({"session_id":id,"landmarks":landmarks,"event_count":snapshot.events.len(),
        "latest_seq":snapshot.events.last().map_or(Value::Null, |event| event["seq"].clone())}),
    )
    .into_response()
}

pub(crate) fn latest_agent(events: &[Value]) -> Option<&Value> {
    events.iter().rev().find(|event| {
        matches!(
            event["type"].as_str(),
            Some(
                "assistant_text"
                    | "reasoning_summary"
                    | "reasoning_text"
                    | "tool_finished"
                    | "error"
                    | "turn_finished"
            )
        )
    })
}

pub(crate) fn apply_agent_tip(session: &mut Value, events: &[Value]) {
    if let Some(event) = latest_agent(events) {
        session["latest_agent_event_seq"] = event["seq"].clone();
        session["latest_agent_event_type"] = event["type"].clone();
        session["latest_agent_event_at"] = event["ts"].clone();
    }
}

pub(crate) async fn persist_agent_tip(state: &ServiceState, id: &str) {
    use agentsdock_sessions::{Mutation, registry::Command};
    let Some(receipts) = &state.turn_receipts else {
        return;
    };
    let Ok(_gate) = receipts.lifecycle(id).await else {
        return;
    };
    let Some(snapshot) = snapshot_under_gate(state, id, 0).await else {
        return;
    };
    let Some(event) = latest_agent(&snapshot.events) else {
        return;
    };
    if event["seq"].as_u64() <= snapshot.row["latest_agent_event_seq"].as_u64() {
        return;
    }
    let mut mutation = Mutation::default();
    for (target, source) in [
        ("latest_agent_event_seq", "seq"),
        ("latest_agent_event_type", "type"),
        ("latest_agent_event_at", "ts"),
    ] {
        mutation.set.insert(target.into(), event[source].clone());
    }
    let _ = state
        .sessions
        .transact(
            Command::Patch {
                id: id.into(),
                mutation,
            },
            None,
        )
        .await;
}

pub async fn session(
    state: &ServiceState,
    row: &Value,
    summary: bool,
    latest: Option<&Value>,
) -> Option<Value> {
    let mut facts = state
        .codex_connections
        .as_ref()?
        .provider_facts(row.clone(), summary)
        .await
        .ok()?;
    facts["provider_jobs_access"] = row["provider_jobs_access"].clone();
    facts["subagent_control"] = json!({"supported":false});
    let mut public = agentsdock_sessions::projection::public_session(row, &facts, summary).ok()?;
    if row["id"]
        .as_str()
        .is_some_and(|id| state.turn_control.is_active(id))
    {
        public["codex_thread_status"] = json!({"type":"active","activeFlags":[]});
    }
    if let Some(event) = latest {
        for (target, source) in [
            ("latest_event_seq", "seq"),
            ("latest_event_type", "type"),
            ("latest_event_at", "ts"),
        ] {
            public[target] = event[source].clone();
        }
    } else if row["session_id"].is_string() {
        // The registry still contains the creation cursor. Do not report it
        // as the current journal tip in a cheap list/send projection.
        let map = public.as_object_mut()?;
        for key in ["latest_event_seq", "latest_event_type", "latest_event_at"] {
            map.remove(key);
        }
    }
    Some(public)
}

/// Subscribers capture the broadcast cursor first. The receipt lifecycle
/// gate serializes this initial read against opening the next native writer.
pub struct Snapshot {
    pub row: Arc<Value>,
    pub events: Vec<Value>,
}

pub async fn snapshot(state: &ServiceState, id: &str, after: u64) -> Option<Snapshot> {
    let receipts = state.turn_receipts.as_ref()?;
    let _gate = tokio::time::timeout(Duration::from_secs(10), receipts.lifecycle(id))
        .await
        .ok()?
        .ok()?;
    snapshot_under_gate(state, id, after).await
}

/// Caller already owns the receipt lifecycle gate.
pub(crate) async fn snapshot_under_gate(
    state: &ServiceState,
    id: &str,
    after: u64,
) -> Option<Snapshot> {
    let rows = state.sessions.snapshot().await.ok()?;
    let row = rows.records.get(id)?.clone();
    if !enabled(state, &row) {
        return None;
    }
    let thread = agentsdock_sessions::provider_settings::restoration_parent(&row, "codex");
    let permit = READERS.try_acquire().ok()?;
    let mut cold = None;
    let through = if let Some(active) = state.events.active_tip(id) {
        active.load(Ordering::Acquire)
    } else {
        // Reuse the native writer's verified crash-tail scan and retain its
        // claim through the cold read. Check the existing journal before
        // opening a writer so catch-up does not create a missing journal.
        let root = state.state_directory.clone();
        let session = id.to_owned();
        let length = tokio::task::spawn_blocking(move || {
            event_directory(&root, &session)?
                .open_read("events.jsonl")
                .ok()?
                .metadata()
                .ok()
                .map(|m| m.len())
        })
        .await
        .ok()
        .flatten()?;
        if length == 0 || length > READ_LIMIT {
            return None;
        }
        let journal = Journal::open(state.ownership.clone(), id.into())
            .await
            .ok()?;
        let through = journal.tip().as_str().parse::<u64>().ok()?;
        cold = Some(journal);
        through
    };
    let root = state.state_directory.clone();
    let id = id.to_owned();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        read_prefix(&root, &id, thread.as_deref(), through, after)
    })
    .await
    .ok()
    .flatten();
    if let Some(journal) = cold {
        journal.close().await.ok()?;
    }
    Some(Snapshot {
        row,
        events: result?,
    })
}

fn event_directory(root: &Path, id: &str) -> Option<Directory> {
    Directory::open(root, true)
        .ok()?
        .open_child("sessions", true)
        .ok()?
        .open_child(id, true)
        .ok()
}

fn read_prefix(
    root: &Path,
    id: &str,
    thread: Option<&str>,
    through: u64,
    after: u64,
) -> Option<Vec<Value>> {
    let dir = event_directory(root, id)?;
    let file = dir.open_read("events.jsonl").ok()?;
    let stamp = file.metadata().ok()?;
    if stamp.len() > READ_LIMIT {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(READ_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    let current = dir.open_read("events.jsonl").ok()?.metadata().ok()?;
    if (stamp.dev(), stamp.ino()) != (current.dev(), current.ino())
        || current.len() < bytes.len() as u64
        || bytes.len() as u64 > READ_LIMIT
    {
        return None;
    }
    let mut at = 0;
    let mut active = None;
    let mut result = Vec::new();
    for line in bytes.split(|b| *b == b'\n').take(through.try_into().ok()?) {
        let event: Value = serde_json::from_slice(line).ok()?;
        at += 1;
        if event["seq"].as_u64() != Some(at) || event["session_id"] != id {
            return None;
        }
        let projected = if matches!(
            event["type"].as_str(),
            Some("session_created" | "backend_changed")
        ) {
            if active.is_some() || (at == 1) != (event["type"] == "session_created") {
                return None;
            }
            session_facts::public_event(&event)?
        } else if super::turn_queue::event_type(&event) {
            if at == 1 {
                return None;
            }
            project(&event, false)?
        } else {
            let run = event["run_id"].as_str()?;
            match event["type"].as_str()? {
                "turn_started"
                    if active.is_none()
                        && event["transport"] == "app-server"
                        && event["client_request_id"].is_string() =>
                {
                    active = Some(run.to_owned())
                }
                "turn_started" => return None,
                _ if active.as_deref() != Some(run) => return None,
                "turn_finished" => active = None,
                _ => (),
            }
            if at == 1
                || event
                    .get("provider_thread_id")
                    .is_some_and(|v| v.as_str() != thread)
                || event["type"] == "turn_started" && thread.is_none()
            {
                return None;
            }
            project(&event, false)?
        };
        if at > after {
            if result.len() >= 10_000 {
                return None;
            }
            result.push(projected);
        }
    }
    (at == through && at > 0).then_some(result)
}

struct Budget(usize);
impl Write for Budget {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 = self
            .0
            .checked_sub(bytes.len())
            .ok_or_else(|| std::io::Error::other("live event too large"))?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn project(event: &Value, live: bool) -> Option<Value> {
    if event["backend"] != "codex" {
        return None;
    }
    let fields: &[&str] = match event["type"].as_str()? {
        "turn_started" => &[
            "prompt",
            "file_ids",
            "model",
            "effort",
            "transport",
            "client_request_id",
            "queued_id",
        ],
        "turn_queued" => &[
            "queued_id",
            "position",
            "prompt",
            "file_ids",
            "model",
            "effort",
            "client_request_id",
        ],
        "turn_unqueued" => &["queued_id"],
        "turn_queue_updated" => &["queued_id", "prompt", "message_revision"],
        "turn_queue_reordered" => &["positions"],
        "assistant_text" => &["text", "item_id"],
        "reasoning_summary" | "reasoning_text" => {
            &["text", "item_id", "phase", "reasoning_after_seq", "partial"]
        }
        "tool_started" => &["tool"],
        "tool_finished" => &["tool", "tool_id", "output", "exit_code", "is_error"],
        "error" => &["message"],
        "turn_finished" => &[
            "result_text",
            "exit_code",
            "stopped",
            "transport",
            "recovered_after_restart",
            "interrupted_by_shutdown",
        ],
        _ => return None,
    };
    let mut budget = Budget(64 * 1024);
    let mut result = serde_json::Map::new();
    for key in fields.iter().copied().chain([
        "seq",
        "id",
        "ts",
        "session_id",
        "type",
        "run_id",
        "backend",
        "provider_thread_id",
        "provider_turn_id",
        "provider_initial_turn_id",
    ]) {
        if let Some(value) = event.get(key) {
            if live
                && (budget.write_all(key.as_bytes()).is_err()
                    || serde_json::to_writer(&mut budget, value).is_err())
            {
                return None;
            }
            result.insert(key.into(), value.clone());
        }
    }
    Some(Value::Object(result))
}

pub fn observe(hub: super::EventHub, id: String, journal: &Journal) {
    let Ok(initial) = journal.tip().as_str().parse::<u64>() else {
        return;
    };
    let tip = Arc::new(AtomicU64::new(initial));
    hub.track_native(id.clone(), &tip);
    journal.observe_commits(Arc::new(move |event| {
        let Some(seq) = event["seq"].as_u64() else {
            return;
        };
        let row = project(event, true)
            .unwrap_or_else(|| json!({"type":"_native_gap","session_id":id,"seq":seq}));
        tip.store(seq, Ordering::Release);
        hub.publish(row);
    }));
}
