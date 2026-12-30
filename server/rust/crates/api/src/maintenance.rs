//! The native supervisor replaces the runtime only after orderly shutdown.
use crate::{
    ServiceState,
    admin_codex_provider::{error, response},
    session_creation::timestamp,
};
use agentsdock_sessions::registry::{Error, Result};
use axum::{
    Router,
    body::Bytes,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::Response,
    routing::get,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::sync::{Mutex, RwLock, watch};
use uuid::Uuid;
pub(super) const VERSION: &str = include_str!("../../../../VERSION");
pub struct Control {
    pub(crate) barrier: RwLock<()>,
    pub(crate) operation: Mutex<()>,
    pub(crate) instance: String,
    restart: watch::Sender<Option<Value>>,
    last: Value,
}
impl Control {
    pub fn new(last: Option<Value>) -> Self {
        let mut last = last.unwrap_or_else(|| json!({"phase":"idle","forced":false}));
        if last["phase"] == "accepted" {
            last["phase"] = json!("complete");
            last["message"] = json!("AgentsServer restarted.");
            last["completed_at"] = json!(timestamp().ok())
        }
        Self {
            barrier: RwLock::new(()),
            operation: Mutex::new(()),
            instance: Uuid::new_v4().simple().to_string(),
            restart: watch::channel(None).0,
            last,
        }
    }
    pub fn subscribe(&self) -> watch::Receiver<Option<Value>> {
        self.restart.subscribe()
    }
    pub(super) fn activate(&self) {
        self.restart
            .send_replace(Some(json!({"phase":"activating"})));
    }
    pub(crate) fn restarting(&self) -> bool {
        self.restart.borrow().is_some()
    }
}
pub(super) fn unavailable() -> Error {
    error(503, "Server lifecycle state unavailable")
}
pub(super) fn identify(s: &ServiceState, v: &mut Value) -> Result<()> {
    s.ownership.validate().map_err(|_| unavailable())?;
    v["server_identity"] = json!(crate::search::identity(s).map_err(|_| unavailable())?);
    v["server_instance_id"] = json!(s.control.instance);
    v["current_version"] = json!(VERSION.trim());
    Ok(())
}
pub(super) fn target(s: &ServiceState, b: &Value) -> Result<()> {
    let mut v = json!({});
    identify(s, &mut v)?;
    if b["expected_server_identity"] != v["server_identity"]
        || b["expected_server_instance_id"] != v["server_instance_id"]
    {
        return Err(error(409, "Refresh the server identity before retrying"));
    }
    Ok(())
}
pub(super) async fn blockers(s: &ServiceState) -> Result<Value> {
    let rows = s.sessions.snapshot().await?;
    if rows.recovery_required {
        return Err(unavailable());
    }
    let mut active = s.turn_control.active_sessions();
    active.sort();
    let mut others = Vec::new();
    for (id, row) in rows.records.iter() {
        if s.side_chats.active(id)
            || s.terminals.exists(id)
            || row["codex_goal"]["status"] == "active"
            || row["_codex_creation_pending"] == true
            || row["_fork_initializing"] == true
        {
            others.push(id.clone())
        }
    }
    others.sort();
    let auxiliary = s.questions.busy() || s.provider_settings.1.busy();
    let revision = format!(
        "{:x}",
        Sha256::digest(json!([s.control.instance, active, others, auxiliary]).to_string())
    );
    let count = active.len() + others.len() + usize::from(auxiliary);
    Ok(
        json!({"version":2,"revision":revision,"blocked":count>0,"active_count":active.len(),"provider_background_count":others.len()+usize::from(auxiliary),
 "has_blockers":count>0,"has_safety_blockers":count>0,"has_forceable_blockers":false,"force_restart_available":false,"restart_blocking_queued_count":0,
 "tmux_server_in_service_cgroup":false,"tmux_server_cgroup_unknown":false,"server_maintenance_count":0,"mutation_count":0,"deleting_session_count":0,"codex_goals_reconfiguring":false}),
    )
}
pub(crate) async fn gate(State(s): State<Arc<ServiceState>>, req: Request, next: Next) -> Response {
    if req.uri().path().starts_with("/api/admin/restart")
        || req.uri().path().starts_with("/api/admin/update")
    {
        return next.run(req).await;
    }
    let Ok(_guard) = s.control.barrier.try_read() else {
        return response(Err(unavailable()));
    };
    if s.control.restarting() {
        return response(Err(unavailable()));
    }
    next.run(req).await
}
async fn status(s: &ServiceState) -> Result<Value> {
    let mut v = s
        .control
        .restart
        .borrow()
        .clone()
        .unwrap_or_else(|| s.control.last.clone());
    v.as_object_mut().unwrap().remove("_fingerprint");
    identify(s, &mut v)?;
    v["blocker_snapshot"] = blockers(s).await?;
    Ok(v)
}
async fn restart(s: &ServiceState, body: Bytes) -> Result<Value> {
    if body.len() > 2048 {
        return Err(error(413, "Restart request too large"));
    }
    let bad = || error(422, "Invalid restart confirmation");
    let b: Value = serde_json::from_slice(&body).map_err(|_| bad())?;
    let key = b["request_id"]
        .as_str()
        .filter(|k| Uuid::parse_str(k).is_ok())
        .ok_or_else(bad)?;
    if b["confirmed"] != true
        || b.as_object().is_none_or(|m| {
            m.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "confirmed"
                        | "request_id"
                        | "expected_server_identity"
                        | "expected_server_instance_id"
                        | "expected_blocker_revision"
                        | "force"
                        | "force_confirmed"
                        | "resume_interrupted_turns"
                        | "expected_update_schedule_id"
                )
            })
        })
    {
        return Err(bad());
    }
    if !b["force"].is_null()
        || !b["force_confirmed"].is_null()
        || !b["resume_interrupted_turns"].is_null()
        || !b["expected_update_schedule_id"].is_null()
    {
        return Err(error(409, "Only idle restarts are supported by this host"));
    }
    let _op = s
        .control
        .operation
        .try_lock()
        .map_err(|_| error(409, "Server maintenance in progress"))?;
    let fingerprint = format!("{:x}", Sha256::digest(b.to_string()));
    let prev = s
        .control
        .restart
        .borrow()
        .clone()
        .unwrap_or_else(|| s.control.last.clone());
    if prev["request_id"] == key {
        if prev["_fingerprint"] != fingerprint {
            return Err(error(409, "Restart request changed"));
        }
        return status(s).await;
    }
    target(s, &b)?;
    if s.control.restarting() {
        return Err(error(409, "Restart already accepted"));
    }
    let _exclusive = tokio::time::timeout(Duration::from_secs(2), s.control.barrier.write())
        .await
        .map_err(|_| error(409, "Server has active requests"))?;
    let snap = blockers(s).await?;
    if snap["blocked"] == true
        || (!b["expected_blocker_revision"].is_null()
            && b["expected_blocker_revision"] != snap["revision"])
    {
        return Err(error(409, "Refresh the workload and retry when idle"));
    }
    let mut result = json!({"phase":"accepted","message":"Restart accepted.","request_id":key,"requested_at":timestamp()?,"forced":false,"_fingerprint":fingerprint});
    identify(s, &mut result)?;
    s.control.restart.send_replace(Some(result.clone()));
    result.as_object_mut().unwrap().remove("_fingerprint");
    Ok(result)
}
pub fn routes() -> Router<Arc<ServiceState>> {
    type S = State<Arc<ServiceState>>;
    Router::new().route(
        "/api/admin/restart",
        get(|State(s): S| async move { response(status(&s).await) }).post(
            |State(s): S, b: Bytes| async move {
                let mut r = response(restart(&s, b).await);
                if r.status().is_success() {
                    *r.status_mut() = StatusCode::ACCEPTED
                }
                r
            },
        ),
    )
}
