//! Per-desktop dismissal, conditional discard and explicit session retirement.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_sessions::{
    Mutation, application_events, identity,
    registry::{Command, Error},
    scalar::truth,
};
use axum::{
    extract::{Path, RawQuery, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn client_id(id: &str) -> bool {
    (16..=80).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
pub(super) fn valid(cleanup: &Value) -> bool {
    cleanup["version"] == 1
        && cleanup["dismissed_by"].as_object().is_some_and(|map| {
            map.len() <= 256
                && map.iter().all(|(id, r)| {
                    client_id(id)
                        && r.as_str().is_some_and(|s| {
                            s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                })
        })
}

fn revision(row: &Value) -> String {
    let mut rev = json!({});
    for key in [
        "created_at",
        "updated_at",
        "title",
        "folder",
        "cwd",
        "backend",
        "model",
        "effort",
        "system_prompt",
        "_title_source",
        "codex_provider",
        "provider_connection",
        "parent_id",
        "codex_goal",
        "claude_goal",
    ] {
        rev[key] = row[key].clone();
    }
    rev["latest_event_seq"] = json!(row["latest_event_seq"].as_u64().unwrap_or(0));
    for key in ["backend_locked", "pinned", "archived", "manual_unread"] {
        rev[key] = json!(truth(&row[key]));
    }
    super::turn_admission::fingerprint(&rev)
}

fn untouched(state: &ServiceState, row: &Value) -> bool {
    let Some(id) = row["id"].as_str() else {
        return false;
    };
    row["title"]=="New chat" && !identity::backend_locked(row) &&
 !["parent_id","pinned","archived","manual_unread","codex_goal","claude_goal","emergency_alert"].iter().any(|k|truth(&row[*k])) &&
 !super::jobs::attached(state,id) && !state.terminals.exists(id) && !state.turn_control.is_active(id) &&
 application_events::Store::open(&state.state_directory).and_then(|s|s.read(row)).is_ok_and(|events|matches!(events.as_slice(),[event] if event["type"]=="session_created"&&event["seq"]==1))
}
pub(super) fn hidden(state: &ServiceState, row: &Value, client: &str) -> bool {
    let cleanup = &row["_empty_chat_cleanup"];
    client_id(client)
        && valid(cleanup)
        && cleanup["dismissed_by"]
            .get(client)
            .is_some_and(|v| v == &revision(row))
        && untouched(state, row)
}

pub(super) async fn dismiss(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    response(apply(&state, id, raw.as_deref().unwrap_or(""), false, false).await)
}
pub(super) async fn discard(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    response(apply(&state, id, raw.as_deref().unwrap_or(""), true, false).await)
}

pub(super) async fn delete(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    // Finish retirement even if the caller disconnects after the commit.
    response(
        tokio::spawn(async move { apply(&state, id, "", true, true).await })
            .await
            .unwrap_or_else(|_| Err(error(503, "Chat cleanup interrupted"))),
    )
}

// A failed upload can leave metadata even without a journal event. Never
// retire a session unless all owned roots have been checked.
fn resource_free(state: &ServiceState, id: &str, discard: bool) -> std::io::Result<bool> {
    use agentsdock_storage::private_directory::Directory;
    use std::io::ErrorKind;
    let root = Directory::open(&state.state_directory, true)?;
    let session = root.open_child("sessions", true)?.open_child(id, true)?;
    for name in session.names(3)? {
        if name == "events.jsonl" {
            continue;
        }
        // Admission opens this directory before validating an attachment.
        if name == "turn-receipts"
            && (!discard
                || session
                    .open_child("turn-receipts", true)?
                    .names(1)?
                    .is_empty())
        {
            continue;
        }
        return Ok(false);
    }
    if session.open_read("events.jsonl")?.metadata()?.len() > 65536 {
        return Ok(false);
    }
    match root.open_child("code_diffs", true) {
        Ok(dir)
            if dir
                .names(100_000)?
                .iter()
                .any(|s| s.eq_ignore_ascii_case(std::ffi::OsStr::new(id))) =>
        {
            return Ok(false);
        }
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
        _ => (),
    }
    let files = match root.open_child("files", true) {
        Ok(dir) => dir,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    for name in files.names(100_000)? {
        let Some(key) = name.to_str() else {
            return Ok(false);
        };
        let dir = files.open_child(key, true)?;
        if let Some(bytes) = dir.read("meta.json", 1024 * 1024)? {
            let meta: Value = serde_json::from_slice(&bytes)?;
            if meta["session_id"].as_str().is_none_or(|s| s.trim() == id) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
async fn apply(
    state: &ServiceState,
    id: String,
    raw: &str,
    discard: bool,
    explicit: bool,
) -> Result<Value, Error> {
    let query = form_urlencoded::parse(raw.as_bytes()).collect::<std::collections::HashMap<_, _>>();
    let client = query.get("placeholder_client_id");
    if !discard {
        let client = client.ok_or_else(|| error(422, "Missing client identity"))?;
        if !client_id(client) {
            return Err(error(400, "Invalid placeholder client identity"));
        }
    }
    let expected = query
        .get("expected_updated_at")
        .map(|v| v.as_ref())
        .unwrap_or("");
    if !explicit && !query.contains_key("expected_updated_at") {
        return Err(error(422, "Missing revision"));
    }
    let receipts = state
        .turn_receipts
        .as_ref()
        .ok_or_else(|| error(503, "Lifecycle gate unavailable"))?;
    let _gate = receipts.lifecycle(&id).await?;
    let snapshot = state.sessions.snapshot().await?;
    if explicit && !snapshot.records.contains_key(&id) {
        let report = state.sessions.drain_cleanup().await?;
        return Ok(
            json!({"ok":true,"deleted":false,"deleted_jobs":0,"cleanup_pending":report.value["remaining"]!=0}),
        );
    }
    let row = snapshot
        .records
        .get(&id)
        .ok_or_else(|| error(404, "Session not found"))?;
    let previous = &row["_empty_chat_cleanup"];
    if !explicit
        && (expected.is_empty()
            || row["updated_at"].as_str() != Some(expected)
            || (!previous.is_null() && !valid(previous))
            || !untouched(state, row)
            || !resource_free(state, &id, discard).unwrap_or(false))
    {
        return Err(error(
            409,
            "Chat is no longer an unused placeholder; it was preserved.",
        ));
    }
    if discard {
        if !super::native_turn_events::enabled(state, row)
            || state.side_chats.active(&id)
            || state.turn_control.is_active(&id)
            || truth(&row["provider_cross_chat_routes"])
            || state.events.active_tip(&id).is_some()
            || application_events::Store::open(&state.state_directory)?.pending()?
        {
            return Err(error(409, "Chat cleanup cannot be verified"));
        }
        let mut jobs = 0;
        if explicit {
            if row["codex_goal"]["status"] == "active" || row["_codex_provider_pending"].is_object()
            {
                return Err(error(409, "Stop provider work before deleting this chat"));
            }
            let journal = super::native_turn_events::snapshot_under_gate(state, &id, 0)
                .await
                .ok_or_else(|| error(409, "Chat journal unavailable"))?;
            let queue = super::turn_queue::fold(&journal.events)?;
            if queue.busy || !queue.pending.is_empty() {
                return Err(error(
                    409,
                    "Stop or clear pending messages before deleting this chat",
                ));
            }
            jobs = super::jobs::retiring(state, &id)?;
            super::codex_runtime::unload(state, &id, row).await?;
        }
        let input = agentsdock_sessions::deletion::pairs::Request {
            audits: Default::default(),
            audit_ids: vec![],
            now: super::session_creation::timestamp()?,
            audit_limit: 64,
        };
        let receipt = state
            .sessions
            .transact(
                Command::Delete {
                    id: id.clone(),
                    input: Box::new(input),
                },
                Some(snapshot.revision),
            )
            .await?;
        state.tunnels.retire(&id);
        state.questions.retire(&id);
        state.terminals.retire(&id).await?;
        let report = state.sessions.drain_cleanup().await?;
        return Ok(
            json!({"ok":true,"deleted":receipt.value["deleted"],"deleted_jobs":jobs,"cleanup_pending":report.value["remaining"]!=0}),
        );
    }
    let client = client.ok_or_else(|| error(422, "Missing client identity"))?;
    let mut map = previous["dismissed_by"]
        .as_object()
        .cloned()
        .unwrap_or_default();
    if map.len() >= 256 && !map.contains_key(client.as_ref()) {
        return Err(error(
            409,
            "Too many desktop cleanup identities; chat preserved",
        ));
    }
    map.insert(client.to_string(), json!(revision(row)));
    let mut mutation = Mutation::default();
    mutation.set.insert(
        "_empty_chat_cleanup".into(),
        json!({"version":1,"dismissed_by":map}),
    );
    state
        .sessions
        .transact(Command::Patch { id, mutation }, Some(snapshot.revision))
        .await?;
    Ok(json!({"ok":true,"dismissed":true}))
}
