//! Keep the selected Codex cap separate from the value applied to a loaded thread.
use super::{
    ServiceState, session_creation,
    session_metadata::{error, response},
};
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_sessions::registry::{Error, Result};
use agentsdock_storage::private_directory::Directory;
use axum::{Json, Router, extract::State, response::Response, routing::get};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

const FILE: &str = "codex-settings.json";
const FIELD: &str = "max_concurrent_threads_per_session";
const PROVIDER: &str = "agents.max_concurrent_threads_per_session";
const LIMIT: usize = 1024 * 1024;
struct Applied {
    generation: u64,
    thread: String,
    limit: Option<u64>,
}
#[derive(Default)]
pub struct Settings {
    write: Mutex<()>,
    applied: Mutex<HashMap<String, Applied>>,
}
pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new().route("/api/admin/codex/subagents", get(status).put(save))
}
pub fn positive(v: &Value) -> Option<u64> {
    v.as_u64().filter(|n| (1..=9007199254740991).contains(n))
}
fn failure<T>(_: T) -> Error {
    error(503, "Codex settings unavailable")
}
fn settings(state: &ServiceState, change: Option<&Value>) -> Result<Option<u64>> {
    state.ownership.validate().map_err(failure)?;
    let _lock = state.subagents.write.lock().map_err(failure)?;
    let dir = Directory::open(&state.state_directory, true)
        .and_then(|d| d.child("admin", true))
        .map_err(failure)?;
    let old = dir.read(FILE, LIMIT).map_err(failure)?;
    let mut doc: Value = match &old {
        Some(bytes) => serde_json::from_slice(bytes).map_err(failure)?,
        None => json!({}),
    };
    if !doc.is_object()
        || doc.get("thread_config").is_some_and(|v| !v.is_object())
        || doc["thread_config"]
            .get("agents")
            .is_some_and(|v| !v.is_object())
    {
        return Err(failure(()));
    }
    if let Some(limit) = change {
        if !limit.is_null() && positive(limit).is_none() {
            return Err(error(422, "Invalid Codex thread limit"));
        }
        let config = doc
            .as_object_mut()
            .unwrap()
            .entry("thread_config")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .unwrap();
        let agents = config
            .entry("agents")
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .unwrap();
        agents.remove("max_threads");
        if limit.is_null() {
            agents.remove(FIELD);
        } else {
            agents.insert(FIELD.into(), limit.clone());
        }
        if agents.is_empty() {
            config.remove("agents");
        }
        if config.is_empty() {
            doc.as_object_mut().unwrap().remove("thread_config");
        }
        doc["updated_at"] = json!(session_creation::timestamp()?);
        dir.write(FILE, doc.to_string().as_bytes(), old.as_deref(), LIMIT)
            .map_err(failure)?;
    }
    let agents = &doc["thread_config"]["agents"];
    Ok(positive(&agents[FIELD]).or_else(|| positive(&agents["max_threads"])))
}
fn document(value: Option<u64>) -> Value {
    json!({(FIELD):value,"configurable":true,"reason":null,"scope":"server","provider_config_key":PROVIDER,
        "applies_to":"automatically_when_idle","message":"Saved changes apply automatically when each chat and its subagents are idle. A chat-specific override takes precedence. Without an override Codex chooses its default."})
}
async fn status(State(state): State<Arc<ServiceState>>) -> Response {
    response(settings(&state, None).map(document))
}
async fn save(State(state): State<Arc<ServiceState>>, Json(body): Json<Value>) -> Response {
    if !body
        .as_object()
        .is_some_and(|m| m.len() == 1 && m.contains_key(FIELD))
    {
        return response(Err(error(
            422,
            "Expected max_concurrent_threads_per_session",
        )));
    }
    let saved = settings(&state, Some(&body[FIELD]));
    if saved.is_ok() {
        tokio::spawn(async move {
            let Ok(snapshot) = state.sessions.snapshot().await else {
                return;
            };
            for (id, row) in snapshot.records.iter() {
                if row["backend"] == "codex" && row["session_id"].is_string() {
                    refresh(&state, id).await;
                }
            }
        });
    }
    response(saved.map(document))
}
fn requested(s: &ServiceState, row: &Value) -> Result<Option<u64>> {
    if let Some(limit) = positive(&row["subagent_limit"]) {
        return Ok(Some(limit));
    }
    settings(s, None)
}
pub fn control(state: &ServiceState, row: &Value) -> Value {
    let limit = requested(state, row).ok().flatten();
    let map = state.subagents.applied.lock().unwrap();
    let applied = map
        .get(row["id"].as_str().unwrap_or(""))
        .filter(|a| row["session_id"] == a.thread);
    let status = match applied {
        None => "next_start",
        Some(a) if a.limit == limit => "applied",
        Some(_) => "pending",
    };
    json!({"supported":true,"scope":"chat","mode":"native_concurrent","applies_to":"automatically_when_idle","reason":null,
        "message":"Changes apply when this chat and its subagents are idle.","requested_limit":limit,"effective_limit":applied.and_then(|a|a.limit),"application_state":status})
}
pub fn configure(state: &ServiceState, row: &Value, params: &mut Value) -> Result<Option<u64>> {
    super::inbox::mcp::configure(state, row, params);
    let limit = requested(state, row)?;
    if let Some(n) = limit {
        params["config"][PROVIDER] = json!(n)
    }
    Ok(limit)
}
pub async fn refresh(state: &ServiceState, id: &str) {
    let Some(receipts) = &state.turn_receipts else {
        return;
    };
    let Ok(_gate) = receipts.lifecycle(id).await else {
        return;
    };
    let Ok(snapshot) = state.sessions.snapshot().await else {
        return;
    };
    let Some(row) = snapshot.records.get(id) else {
        return;
    };
    let _ = apply_idle(state, row).await;
}
pub async fn apply_idle(state: &ServiceState, row: &Value) -> Result<()> {
    let Some(id) = row["id"].as_str() else {
        return Ok(());
    };
    let Some(thread) = row["session_id"].as_str() else {
        return Ok(());
    };
    if row["backend"] != "codex"
        || row["archived"] == true
        || row["_codex_provider_pending"].is_object()
        || state.turn_control.is_active(id)
        || row["codex_goal"]["status"] == "active"
    {
        return Ok(());
    }
    let Some(manager) = &state.codex_manager else {
        return Ok(());
    };
    let mut params = json!({"cwd":row["cwd"],"approvalPolicy":"never","sandbox":"read-only","excludeTurns":true,"deferGoalContinuation":true});
    if row["model"].is_string() {
        params["model"] = row["model"].clone()
    }
    let limit = configure(state, row, &mut params)?;
    if limit.is_none()
        && !state.subagents.applied.lock().unwrap().contains_key(id)
        && row.get("subagent_limit").is_none()
    {
        return Ok(());
    }
    let lease = manager.acquire(id, BorrowKind::Maintenance).await?;
    let runtime = lease.runtime()?;
    if !runtime.is_thread_loaded(thread) {
        state.subagents.applied.lock().unwrap().remove(id);
        return Ok(());
    }
    let generation = lease.generation();
    if state
        .subagents
        .applied
        .lock()
        .unwrap()
        .get(id)
        .is_some_and(|a| a.thread == thread && a.generation == generation && a.limit == limit)
    {
        return Ok(());
    }
    if !unload_idle(state, id, thread, runtime).await? {
        return Ok(());
    }
    runtime
        .resume_thread(thread, params)
        .await
        .map_err(failure)?;
    state.subagents.applied.lock().unwrap().insert(
        id.into(),
        Applied {
            generation,
            thread: thread.into(),
            limit,
        },
    );
    Ok(())
}
pub(super) async fn unload_idle(
    state: &ServiceState,
    id: &str,
    thread: &str,
    runtime: &agentsdock_providers::codex::runtime::Runtime,
) -> Result<bool> {
    let idle = || {
        let a = runtime.local_activity();
        a.loaded.contains(thread)
            && !a.active.contains(thread)
            && !a.active_goals.contains(thread)
            && !state.turn_control.is_active(id)
    };
    if !idle() {
        return Ok(false);
    }
    let children = runtime
        .list_descendant_threads(thread, 100)
        .await
        .map_err(failure)?;
    for c in children {
        if c["status"]["type"] == "active" {
            return Ok(false);
        }
        if let Some(t) = c["id"].as_str()
            && runtime.is_thread_loaded(t)
            && !runtime
                .list_background_terminals(t, None)
                .await
                .map_err(failure)?
                .is_empty()
        {
            return Ok(false);
        }
    }
    if !runtime
        .list_background_terminals(thread, None)
        .await
        .map_err(failure)?
        .is_empty()
        || !idle()
    {
        return Ok(false);
    }
    runtime.unsubscribe_thread(thread).await.map_err(failure)?;
    state.subagents.applied.lock().unwrap().remove(id);

    Ok(!runtime.is_thread_loaded(thread))
}
