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
    state.turn_receipts.is_some()
        && row["_native_text_send"] == 1
        && (row["backend"] == "codex" || crate::provider_runtime::supported(row))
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
    let groups = super::jobs::history::groups(&snapshot.events);
    let mut landmarks: Vec<Value> = Vec::new();
    for event in &snapshot.events {
        if event["type"] == "_event_sequence_checkpoint" || super::turn_queue::event_type(event) {
            continue;
        }
        if let Some(run) = event["run_id"].as_str() {
            if let Some(group) = groups.get(run) {
                if let Some(last) = landmarks.last_mut().filter(|v| v["key"] == *group) {
                    last["end_seq"] = event["seq"].clone();
                    if event["type"] == "turn_started" {
                        last["run_count"] = json!(last["run_count"].as_u64().unwrap_or(0) + 1)
                    }
                } else {
                    landmarks.push(json!({"key":group,"kind":"job","start_seq":event["seq"],"end_seq":event["seq"],
                        "title":event["job_title"],"job_id":event["job_id"],"timestamp":event["ts"],"job_timeline_group_id":group,"run_count":1}));
                }
                continue;
            }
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
        json!({"session_id":id,"landmarks":landmarks,"event_count":snapshot.events.iter().filter(|v|v["type"]!="_event_sequence_checkpoint").count(),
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
    if snapshot.row["backend"] == "codex" && snapshot.row["session_id"].is_string() {
        mutation.set.insert(
            "codex_compaction_count".into(),
            json!(super::compaction::count(&snapshot.row, &snapshot.events)),
        );
        if snapshot.row["codex_thread_started_at"].is_null()
            && let Some(first) = snapshot.events.iter().find(|e| {
                e["type"] == "turn_started" && e["provider_thread_id"] == snapshot.row["session_id"]
            })
        {
            mutation
                .set
                .insert("codex_thread_started_at".into(), first["ts"].clone());
        }
    }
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
    facts["emergency_alert"] = row["emergency_alert"].clone();
    facts["emergency_count"] = json!(row["_emergency_alerts"].as_array().map_or(0, Vec::len));
    facts["subagent_control"] = super::subagents::control(state, row);
    let mut public = agentsdock_sessions::projection::public_session(row, &facts, summary).ok()?;
    if row["id"]
        .as_str()
        .is_some_and(|id| state.turn_control.is_active(id))
    {
        if row["backend"] == "codex" {
            public["codex_thread_status"] = json!({"type":"active","activeFlags":[]});
        }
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

pub(super) fn event_directory(root: &Path, id: &str) -> Option<Directory> {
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
    (&file).take(READ_LIMIT + 1).read_to_end(&mut bytes).ok()?;
    let reopened = dir.open_read("events.jsonl").ok()?;
    let current = reopened.metadata().ok()?;
    #[cfg(unix)]
    let changed = {
        use std::os::unix::fs::MetadataExt;
        (stamp.dev(), stamp.ino()) != (current.dev(), current.ino())
    };
    #[cfg(windows)]
    let changed = {
        use agentsdock_storage::private_directory::identity;
        identity(&file).ok()? != identity(&reopened).ok()?
    };
    if changed || current.len() < bytes.len() as u64 || bytes.len() as u64 > READ_LIMIT {
        return None;
    }
    let mut at = 0;
    let mut prefix = agentsdock_sessions::application_events::ImportPrefix::default();
    let mut active = None;
    let mut operation = None;
    let current_thread = thread;
    let mut segment: Option<String> = None;
    let mut result = Vec::new();
    for line in bytes.split(|b| *b == b'\n').take(through.try_into().ok()?) {
        let event: Value = serde_json::from_slice(line).ok()?;
        at += 1;
        if event["seq"].as_u64() != Some(at) || event["session_id"] != id {
            return None;
        }
        if agentsdock_sessions::application_events::fork_copy(&event)
            || agentsdock_sessions::application_events::fork_boundary(&event)
        {
            if at <= 1 || active.is_some() || !prefix.complete() || segment.is_some() {
                return None;
            }
            if at > after {
                result.push(project(&event, false)?)
            }
            continue;
        }
        // A rotation seals one contiguous provider history. Validate each
        // segment against its own closing record and the last against the row.
        let identity = match event["type"].as_str()? {
            "history_imported" if event["pruned"] != true => event["provider_session_id"].as_str(),
            "turn_started" | "codex_review_started" | "codex_shell_started" => {
                event["provider_thread_id"].as_str()
            }
            _ => None,
        };
        if segment.is_none()
            && let Some(t) = identity
        {
            if t.trim().is_empty() {
                return None;
            }
            segment = Some(t.to_owned());
        }
        let thread = segment.as_deref();
        let projected = if event["type"] == "codex_thread_rotated" {
            let old = event["old_thread_id"].as_str()?;
            if at <= 1
                || active.is_some()
                || old.trim().is_empty()
                || thread.is_some_and(|t| t != old)
                || event["backend"] != "codex"
                || !event["summary_included"].is_boolean()
            {
                return None;
            }
            segment = None;
            project(&event, false)?
        } else if at > 1
            && active.is_none()
            && (event["type"] == "_event_sequence_checkpoint"
                || prefix.complete()
                    && event["type"] == "history_imported"
                    && event["pruned"] == true)
        {
            session_facts::public_event(&event)?
        } else if prefix.consume(&event)? {
            if active.is_some()
                || event["backend"] != "codex"
                || event["type"] == "history_imported"
                    && event["provider_session_id"].as_str() != thread
            {
                return None;
            }
            session_facts::public_event(&event)?
        } else if matches!(
            event["type"].as_str(),
            Some("session_created" | "backend_changed")
        ) {
            if active.is_some() || (at == 1) != (event["type"] == "session_created") {
                return None;
            }
            session_facts::public_event(&event)?
        } else if super::turn_queue::event_type(&event)
            || matches!(
                event["type"].as_str(),
                Some(
                    "subagent_state"
                        | "session_forked"
                        | "agent_notification"
                        | "handoff_digest_started"
                        | "handoff_digest_sent"
                        | "handoff_digest_failed"
                        | "codex_interaction_requested"
                        | "codex_interaction_resolved"
                        | "emergency_alert_raised"
                        | "emergency_alert_acknowledged"
                        | "artifact_created"
                        | "artifact_error"
                        | "codex_rollback"
                        | "codex_compaction_started"
                        | "codex_compaction_completed"
                        | "codex_goal_updated"
                        | "codex_goal_cleared"
                        | "file_uploaded"
                        | "prompt_revised"
                        | "chat_conversation_message_deleted"
                        | "chat_conversation_message_cancelled"
                        | "chat_conversation_message_registered"
                        | "chat_conversation_message_read"
                        | "chat_conversation_message_received"
                        | "cross_chat_handoff_cancelled"
                        | "cross_chat_exchange_cancelled"
                        | "cross_chat_exchange_leg_cancelled"
                        | "agent_handoff_route_created"
                        | "agent_handoff_route_updated"
                        | "agent_handoff_route_deleted"
                        | "workspace_changes_observed"
                )
            )
        {
            if at == 1 {
                return None;
            }
            project(&event, false)?
        } else {
            let run = event["run_id"].as_str()?;
            match event["type"].as_str()? {
                "codex_shell_started" | "codex_shell_finished"
                    if active.as_deref() == Some(run)
                        && operation.is_none()
                        && event["operation_id"].is_string()
                        && event["operation_id"] != run => {}
                kind @ ("codex_review_started" | "codex_shell_started")
                    if active.is_none()
                        && event["operation_id"] == run
                        && event["provider_thread_id"].as_str() == thread
                        && thread.is_some() =>
                {
                    operation = Some(if kind == "codex_shell_started" {
                        "codex_shell_finished"
                    } else {
                        "codex_review_finished"
                    });
                    active = Some(run.to_owned());
                }
                "codex_review_started" | "codex_shell_started" => return None,
                "turn_started"
                    if active.is_none()
                        && matches!(
                            (event["backend"].as_str(), event["transport"].as_str()),
                            (Some("codex"), Some("app-server"))
                                | (Some("claude"), Some("stream-json"))
                                | (Some("gemini"), Some("acp"))
                        )
                        && event["client_request_id"].is_string() =>
                {
                    active = Some(run.to_owned())
                }
                "turn_started" => return None,
                _ if active.as_deref() != Some(run) => return None,
                kind if operation == Some(kind) && event["operation_id"] == run => {
                    operation = None;
                    active = None;
                }
                "codex_review_finished" | "codex_shell_finished" => return None,
                "turn_finished" if operation.is_some() => return None,
                "turn_finished" => active = None,
                _ => (),
            }
            if at == 1
                || event
                    .get("provider_thread_id")
                    .is_some_and(|v| v.as_str() != thread)
                || event["type"] == "turn_started"
                    && event["backend"] == "codex"
                    && thread.is_none()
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
    if segment.is_some() && segment.as_deref() != current_thread {
        return None;
    }
    (at == through && at > 0 && prefix.complete()).then_some(result)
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
    if !matches!(
        event["backend"].as_str(),
        Some("codex" | "claude" | "gemini")
    ) {
        return None;
    }
    let fields: &[&str] = match event["type"].as_str()? {
        "provider_bound" => &["provider_session_id"],
        "claude_goal_updated" => &["goal"],
        "claude_interaction_requested"
        | "gemini_interaction_requested"
        | "claude_interaction_resolved"
        | "gemini_interaction_resolved" => &["interaction", "interaction_id"],
        "subagent_state" => super::children::PUBLIC,
        "cross_chat_handoff_cancelled" => super::inbox::deletion::FIELDS,
        "cross_chat_exchange_cancelled" | "cross_chat_exchange_leg_cancelled" => {
            super::inbox::cancellation::FIELDS
        }
        "chat_conversation_message_deleted"
        | "chat_conversation_message_cancelled"
        | "chat_conversation_message_registered"
        | "chat_conversation_message_read"
        | "chat_conversation_message_received" => super::inbox::deletion::FIELDS,
        "agent_handoff_route_created"
        | "agent_handoff_route_updated"
        | "agent_handoff_route_deleted" => super::inbox::policy::FIELDS,
        "codex_goal_updated" => &["goal", "time_budget_seconds", "time_budget_owner"],
        "codex_goal_cleared" => &[],
        "codex_rollback" => &["num_turns", "message"],
        "agent_notification" => &["message", "notification_level", "notification_request_id"],
        "handoff_digest_started" | "handoff_digest_sent" | "handoff_digest_failed" => &[
            "digest_job_id",
            "source_session_id",
            "target_session_id",
            "message",
            "detail",
            "queued_id",
        ],
        "codex_interaction_requested" => &["interaction"],
        "codex_interaction_resolved" => &["interaction_id", "request_method", "resolution"],
        "emergency_alert_raised" | "emergency_alert_acknowledged" => &[
            "message",
            "emergency_alert",
            "emergency_alert_id",
            "emergency_request_id",
        ],
        "session_forked" => &["child_id", "copied_events", "history_copy_error"],
        "provider_session" | "history_imported" => &[
            "provider_session_id",
            "forked_from_provider_id",
            "copied_events",
            "history_copy_error",
            "message",
            "error",
        ],
        "artifact_error" => &["message", "error", "filename"],
        "artifact_created" => &[
            "artifact",
            "publication_id",
            "publication_digest",
            "publication_index",
            "publication_count",
        ],
        "turn_stopped" => &["message", "stopped"],
        "turn_steered" => &[
            "prompt",
            "native_steer",
            "provider_user_authored",
            "native_goal_steer",
        ],
        "code_diff" => &["diff_files", "diff"],
        "codex_thread_rotated" => &[
            "old_thread_id",
            "reason",
            "rollout_bytes",
            "compaction_count",
            "summary_included",
            "message",
        ],
        "codex_shell_started" | "codex_shell_finished" => &[
            "operation_id",
            "item_id",
            "turn_id",
            "command",
            "unsandboxed",
            "status",
            "message",
            "error",
            "exit_code",
        ],
        "codex_review_started" | "codex_review_finished" => &[
            "operation_id",
            "turn_id",
            "target",
            "delivery",
            "message",
            "status",
            "error",
        ],
        "codex_compaction_started" | "codex_compaction_completed" => &[
            "compaction_id",
            "item_id",
            "operation_id",
            "thread_id",
            "turn_id",
            "status",
            "error",
            "message",
            "token_usage_before",
            "token_usage_after",
        ],
        "workspace_changes_observed" => &["diff_files"],
        "file_uploaded" => &["file"],
        "prompt_revised" => &[
            "replaces_prompt_event_id",
            "replaces_prompt_event_seq",
            "replaces_prompt_event_ts",
            "replaces_prompt_run_id",
            "replaces_prompt_backend",
            "prompt",
            "file_ids",
            "chat_references",
            "team_references",
        ],
        "turn_started" => &[
            "chat_references",
            "prompt_revision_reply",
            "prompt",
            "file_ids",
            "model",
            "effort",
            "transport",
            "client_request_id",
            "queued_id",
        ],
        "turn_queued" => &[
            "chat_route_revision",
            "chat_references",
            "skill_selection",
            "prompt_revision_reply",
            "queued_id",
            "position",
            "prompt",
            "file_ids",
            "model",
            "effort",
            "client_request_id",
        ],
        "turn_unqueued" => &[
            "queued_id",
            "remaining",
            "message",
            "reason",
            "source_session_id",
            "target_session_id",
        ],
        "turn_queue_updated" => &[
            "queued_id",
            "prompt",
            "message_revision",
            "chat_references",
            "chat_route_revision",
        ],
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
        "forked",
        "forked_from_session_id",
        "forked_from_seq",
        "purpose",
        "digest_job_id",
        "cross_chat_envelope_id",
        "cross_chat_exchange_id",
        "cross_chat_exchange_leg_id",
        "job_id",
        "job_title",
        "job_scheduled_run_at",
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
