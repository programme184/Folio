//! A status read observes an existing manager. Only explicit load may resume.
use super::{
    ServiceState,
    codex_controls::{exhausted, session},
    session_metadata::{error, response},
};
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_sessions::{provider_settings::restoration_parent, registry::Result};
use axum::{
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Instant,
};

#[derive(Default)]
pub struct Observations {
    pub(crate) pending: super::interactions::Pending,
    pub(crate) rollouts: Arc<super::local_sessions::hygiene::Rollouts>,
    profiles: Mutex<HashMap<(u64, String), (Instant, Vec<Value>)>>,
    background: Mutex<Option<bool>>,
}
impl Observations {
    pub fn background(&self, value: bool) {
        *self.background.lock().unwrap() = Some(value)
    }
    pub fn cached(&self, generation: u64, cwd: &str) -> Option<Vec<Value>> {
        self.profiles
            .lock()
            .unwrap()
            .get(&(generation, cwd.to_owned()))
            .filter(|v| v.0.elapsed().as_secs() < 60)
            .map(|v| v.1.clone())
    }
    pub fn remember(&self, generation: u64, cwd: &str, profiles: &[Value]) {
        let mut map = self.profiles.lock().unwrap();
        map.retain(|_, v| v.0.elapsed().as_secs() < 60);
        if map.len() >= 128 {
            map.clear()
        }
        map.insert(
            (generation, cwd.to_owned()),
            (Instant::now(), profiles.to_vec()),
        );
    }
}
pub(super) async fn status(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(inspect(&s, &id, false).await)
}
pub(super) async fn load(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(inspect(&s, &id, true).await)
}
pub(super) async fn inspect(s: &ServiceState, id: &str, load: bool) -> Result<Value> {
    let unavailable = || error(503, "Codex app-server unavailable");
    s.ownership.validate().map_err(|_| unavailable())?;
    let _gate = if load {
        Some(
            s.turn_receipts
                .as_ref()
                .ok_or_else(unavailable)?
                .lifecycle(id)
                .await?,
        )
    } else {
        None
    };
    let mut row = session(s, id).await?;
    if let Some(sample) = s.turn_control.usage(id)
        && sample["thread_id"].as_str() == restoration_parent(&row, "codex").as_deref()
    {
        let current = Arc::make_mut(&mut row);
        current["context_usage_state"] = json!("available");
        current["_context_usage_generation"] = sample["usage_generation"].clone();
        current["codex_token_usage"] = sample["token_usage"].clone();
        current["codex_token_usage_snapshot"] = sample.clone();
        current["context_usage_snapshot"] = sample;
    }
    let codex = row["backend"] == "codex";
    let thread = if codex {
        restoration_parent(&row, "codex")
    } else {
        None
    };
    let active = s.turn_control.is_active(id);
    let mut held = None;
    if load {
        if !codex {
            return Err(error(409, "Codex thread loading requires a Codex chat"));
        }
        if active {
            return Err(error(409, "wait for the active Codex turn to finish"));
        }
        if let Some(t) = thread.as_ref() {
            let lease = load_thread(s, id, &row, t).await?;
            held = Some(lease);
        }
    }
    let observed = if codex {
        s.codex_manager
            .as_ref()
            .map(|m| m.observed_thread(id, &row))
            .transpose()?
            .flatten()
    } else {
        None
    };
    let loaded = observed.is_some_and(|(_, loaded)| loaded);
    let profiles = observed
        .and_then(|(generation, _)| {
            s.codex_observations
                .cached(generation, row["cwd"].as_str()?)
        })
        .unwrap_or_default();
    let status = if active {
        if row["codex_thread_status"]["type"] == "active" {
            row["codex_thread_status"].clone()
        } else {
            json!({"type":"active","activeFlags":[]})
        }
    } else if loaded {
        if row["codex_thread_status"]["type"] == "systemError" {
            row["codex_thread_status"].clone()
        } else {
            json!({"type":"idle"})
        }
    } else {
        json!({"type":"notLoaded"})
    };
    let mut config = json!({});
    if let Some(limit) = super::subagents::positive(&row["subagent_limit"]) {
        config["agents"]["max_concurrent_threads_per_session"] = json!(limit)
    }
    let usage = [
        &row["context_usage_snapshot"],
        &row["codex_token_usage_snapshot"],
    ]
    .into_iter()
    .find(|v| v.is_object());
    let usage_state = match row["context_usage_state"].as_str() {
        Some(v @ ("available" | "cleared" | "unavailable")) => v,
        _ if usage.is_some() => "available",
        _ => "unavailable",
    };
    let rotated = row["codex_rotated_threads"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v.is_object())
        .collect::<Vec<_>>();
    let hygiene = super::local_sessions::hygiene::snapshot(s, &row, thread.as_deref()).await;
    let snapshot = json!({
        "thread_hygiene":hygiene,
        "available":codex&&s.codex_manager.is_some(),"transport":"app-server","goals_enabled":true,
        "interactive_capability":null,"persisted_thread":thread.is_some(),"provider_session_id":thread,
        "thread_loaded":loaded,"status":status,"goal":row["codex_goal"],"time_budget_seconds":row["codex_goal_time_budget_seconds"],
        "time_budget_exhausted":exhausted(&row),"token_usage":row["codex_token_usage"],"token_usage_snapshot":row["codex_token_usage_snapshot"],
        "context_usage_state":usage_state,"context_usage_snapshot":usage,"context_usage":usage,
        "usage_generation":row["_context_usage_generation"].as_u64().unwrap_or(0),
        "pending_interactions":s.codex_observations.pending.list(s,id),"permission_profiles":profiles,
        "background_terminals_supported":*s.codex_observations.background.lock().unwrap(),"config_overrides":config,
        "rotated_threads":rotated,
        "policy":{"approval_policy":row["codex_approval_policy"],"sandbox_mode":row["codex_sandbox_mode"],
            "permission_profile":row["codex_permission_profile"],"approvals_reviewer":row["codex_approvals_reviewer"].as_str().unwrap_or("user")}
    });
    drop(held);
    Ok(snapshot)
}
async fn load_thread(
    s: &ServiceState,
    id: &str,
    row: &Value,
    t: &str,
) -> Result<agentsdock_execution::codex::manager::Lease> {
    let unavailable = || error(503, "Codex app-server unavailable");
    let manager = s.codex_manager.as_ref().ok_or_else(unavailable)?;
    let lease = manager.acquire(id, BorrowKind::Maintenance).await?;
    let runtime = lease.runtime()?;
    if !runtime.is_thread_loaded(t) {
        let mut params = json!({"cwd":row["cwd"],"approvalPolicy":"never","sandbox":"read-only","deferGoalContinuation":true,"excludeTurns":true});
        if row["model"].is_string() {
            params["model"] = row["model"].clone()
        }
        super::subagents::configure(s, row, &mut params)?;
        runtime
            .resume_thread(t, params)
            .await
            .map_err(|_| error(503, "Codex thread could not be resumed"))?;
    }

    Ok(lease)
}

pub async fn rollback(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    response(
        tokio::spawn(rollback_context(s, id, body))
            .await
            .map_err(|_| error(503, "Codex rollback interrupted"))
            .and_then(|v| v),
    )
}
async fn rollback_context(s: Arc<ServiceState>, id: String, body: Value) -> Result<Value> {
    let n = body["num_turns"]
        .as_u64()
        .filter(|n| (1..=100).contains(n))
        .ok_or_else(|| error(422, "Expected 1 to 100 turns"))?;
    if body["confirmed"] != true {
        return Err(error(
            400,
            "Removing Codex context requires explicit confirmation",
        ));
    }
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(|| error(503, "Codex unavailable"))?
        .lifecycle(&id)
        .await?;
    let row = session(&s, &id).await?;
    if row["archived"] == true || row["backend"] != "codex" || s.turn_control.is_active(&id) {
        return Err(error(409, "An idle, unarchived Codex chat is required"));
    }
    let thread = restoration_parent(&row, "codex")
        .ok_or_else(|| error(409, "Start a conversation before rollback"))?;
    let snap = super::native_turn_events::snapshot_under_gate(&s, &id, 0)
        .await
        .ok_or_else(|| error(409, "Chat journal unavailable"))?;
    let q = super::turn_queue::fold(&snap.events)?;
    if q.busy || !q.pending.is_empty() {
        return Err(error(409, "Wait for pending messages before rollback"));
    }
    let lease = load_thread(&s, &id, &row, &thread).await?;
    let runtime = lease.runtime()?;
    let result = runtime.rollback_thread(&thread, n).await.map_err(|e| {
        if e.upstream.as_ref().is_some_and(|v| {
            v["code"] == -32601
                || v["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("unknown variant `thread/rollback`"))
        }) {
            return error(
                501,
                "This Codex CLI does not support thread/rollback. Provider context is unchanged.",
            );
        }
        error(
            502,
            "Codex rollback failed. Check the thread before retrying.",
        )
    })?;
    super::turn_queue::publish(&s,&id,json!({"type":"codex_rollback","backend":"codex",
        "id":uuid::Uuid::new_v4().simple().to_string(),"ts":super::session_creation::timestamp()?,"num_turns":n,
        "message":format!("Codex provider context rolled back {n} turn(s). Chat history and workspace files were not changed.")})).await.map_err(|_|error(503,"Codex rollback completed but its history record could not be written. Do not retry."))?;
    Ok(json!({"accepted":true,"thread":result}))
}
pub async fn reload(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(
        tokio::spawn(reload_idle(s, id))
            .await
            .map_err(|_| error(503, "Provider reload interrupted"))
            .and_then(|v| v),
    )
}
async fn reload_idle(s: Arc<ServiceState>, id: String) -> Result<Value> {
    let unavailable = || error(503, "Codex app-server unavailable");
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(&id)
        .await?;
    let row = session(&s, &id).await?;
    if row["backend"] != "codex"
        || s.turn_control.is_active(&id)
        || row["codex_goal"]["status"] == "active"
        || row["_codex_provider_pending"].is_object()
    {
        return Err(error(409, "Wait for an idle Codex chat before reloading"));
    }
    let snap = super::native_turn_events::snapshot_under_gate(&s, &id, 0)
        .await
        .ok_or_else(|| error(409, "Chat journal unavailable"))?;
    let queue = super::turn_queue::fold(&snap.events)?;
    if queue.busy || !queue.pending.is_empty() {
        return Err(error(409, "Pending messages prevent reload"));
    }
    let (thread, loaded) = unload(&s, &id, &row).await?;
    let runtime = inspect(&s, &id, false).await?;
    let session = super::native_turn_events::session(&s, &row, false, snap.events.last())
        .await
        .ok_or_else(unavailable)?;
    Ok(
        json!({"reloaded":true,"backend":"codex","provider_id":thread,"was_loaded":loaded,
        "action":if loaded{"unloaded"}else{"already_unloaded"},"cleared_stale_interactions":0,"session":session,"runtime":runtime}),
    )
}
pub(super) async fn unload(
    s: &ServiceState,
    id: &str,
    row: &Value,
) -> Result<(Option<String>, bool)> {
    let unavailable = || error(503, "Codex app-server unavailable");
    let thread = restoration_parent(row, "codex");
    let manager = s.codex_manager.as_ref().ok_or_else(unavailable)?;
    let loaded = manager
        .observed_thread(id, row)?
        .is_some_and(|(_, loaded)| loaded);
    if let Some(t) = thread.as_deref().filter(|_| loaded) {
        let lease = manager.acquire(id, BorrowKind::Maintenance).await?;
        let runtime = lease.runtime()?;
        let goal = runtime
            .get_goal(t)
            .await
            .map_err(|_| error(409, "Cannot inspect active Codex goals"))?;
        if goal.is_some_and(|v| v["status"] == "active")
            || !super::subagents::unload_idle(s, id, t, runtime).await?
        {
            return Err(error(409, "Codex is still using this thread"));
        }
    }
    Ok((thread, loaded))
}
