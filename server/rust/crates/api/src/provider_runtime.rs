//! Session-owned CLI connections. Commands share one writer with the active
//! prompt. Approval replies use a separate one-shot bound to the live run.
use crate::{
    ServiceState, native_turn_events,
    session_creation::timestamp,
    session_metadata::{error, response},
    turn_queue,
};
use agentsdock_execution::{codex::runs::Stop, receipts::Acceptance};
use agentsdock_sessions::registry::{Error, Result};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{Method, Uri},
    response::Response,
    routing::{get, post, put},
};
use serde_json::{Value, json};
use std::{collections::HashMap, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdout},
    sync::{Mutex, oneshot, watch},
    time::timeout,
};
pub(super) mod program;
mod wire;
use wire::Client;
fn key() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
fn unavailable<T>(_: T) -> Error {
    error(503, "Provider connection unavailable")
}
fn invalid() -> Error {
    error(400, "Invalid provider request")
}
#[derive(Default)]
pub(crate) struct Registry(Mutex<HashMap<String, Arc<Slot>>>);
#[derive(Default)]
struct Slot {
    client: Mutex<Option<Client>>,
    pending: Mutex<Option<(Value, oneshot::Sender<Value>)>>,
}
impl Registry {
    async fn slot(&self, id: &str) -> Arc<Slot> {
        let mut slots = self.0.lock().await;
        slots.entry(id.into()).or_default().clone()
    }
}
pub fn supported(row: &Value) -> bool {
    matches!(row["backend"].as_str(), Some("claude" | "gemini"))
        && row["_native_text_send"] == 1
        && row["provider_connection"] != "custom"
        && row["archived"] != true
        && row["ask_only"] != true
        && ["claude_permission_mode", "gemini_permission_mode"]
            .iter()
            .all(|k| row[*k].is_null() || row[*k] == "default")
}
pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/sessions/{id}/claude/runtime", get(handle))
        .route("/api/sessions/{id}/gemini/runtime", get(handle))
        .route("/api/sessions/{id}/claude/mcp", get(handle).post(handle))
        .route("/api/sessions/{id}/claude/goal", put(handle).delete(handle))
        .route(
            "/api/sessions/{id}/claude/context-usage/refresh",
            post(handle),
        )
        .route(
            "/api/sessions/{id}/claude/interactions/{interaction}/resolve",
            post(handle),
        )
        .route(
            "/api/sessions/{id}/gemini/interactions/{interaction}/resolve",
            post(handle),
        )
}
async fn handle(
    State(s): State<Arc<ServiceState>>,
    method: Method,
    uri: Uri,
    b: Bytes,
) -> Response {
    response(dispatch(s, method, uri, b).await)
}
async fn dispatch(s: Arc<ServiceState>, method: Method, uri: Uri, b: Bytes) -> Result<Value> {
    let path = uri.path().split('/').collect::<Vec<_>>();
    let id = path[3];
    let backend = path[4];
    let action = path[5];
    if b.len() > 65536 {
        return Err(invalid());
    }
    let v: Value = if b.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&b).map_err(|_| invalid())?
    };
    let receipts = s.turn_receipts.as_ref().ok_or_else(|| unavailable(()))?;
    let guard = receipts.lifecycle(id).await?;
    if backend == "gemini" && b.len() > 4096 {
        return Err(error(413, "Approval response is too large"));
    }
    let snap = native_turn_events::snapshot_under_gate(&s, id, 0)
        .await
        .ok_or_else(|| error(404, "Native session not found"))?;
    if snap.row["backend"] != backend || !supported(&snap.row) {
        return Err(error(409, "Provider session mismatch"));
    }
    let slot = s.provider_settings.3.slot(id).await;
    if action == "interactions" {
        let mut lock = slot.pending.lock().await;
        let (q, _) = lock
            .as_ref()
            .filter(|(q, _)| {
                q["id"] == path[6]
                    && s.turn_control.current_run(id).as_deref() == q["turn_id"].as_str()
            })
            .ok_or_else(|| error(409, "Approval expired"))?;
        let r = &v["response"];
        if r.as_object().map(|o| o.len()) != Some(1) || v.as_object().map(|o| o.len()) != Some(1) {
            return Err(invalid());
        }
        if q["method"] == "item/tool/requestUserInput" && r["answers"].is_object() {
            if !r["answers"].as_object().unwrap().values().all(|x| {
                x.is_string()
                    || x["answers"]
                        .as_array()
                        .is_some_and(|a| a.iter().all(Value::is_string))
            }) {
                return Err(invalid());
            }
        } else if r["decision"] != "cancel"
            && !q["params"]["availableDecisions"]
                .as_array()
                .is_some_and(|a| a.contains(&r["decision"]))
        {
            return Err(invalid());
        }
        let (public, tx) = lock.take().unwrap();
        tx.send(r.clone())
            .map_err(|_| error(409, "Approval expired"))?;
        return Ok(json!({"interaction":public}));
    }
    if action == "goal" && method == Method::DELETE && s.turn_control.is_active(id) {
        s.turn_control.interrupt_for_queue(id).await?;
    }
    if action == "goal" {
        let condition = if method == Method::DELETE {
            "clear"
        } else {
            v["condition"]
                .as_str()
                .map(str::trim)
                .filter(|c| {
                    !c.is_empty()
                        && c.len() <= 10000
                        && !matches!(
                            c.to_ascii_lowercase().as_str(),
                            "clear" | "stop" | "off" | "reset"
                        )
                })
                .ok_or_else(invalid)?
        };
        drop(guard);
        crate::turn_admission::send(s.clone(),id.into(),json!({"client_request_id":key(),"backend":"claude","prompt":format!("/goal {condition}")})).await?;
    } else if action != "runtime" {
        if s.turn_control.is_active(id) {
            return Err(error(409, "Provider is busy"));
        }
        let mut owner = slot
            .client
            .try_lock()
            .map_err(|_| error(409, "Provider is busy"))?;
        let mut cli = connection(&mut owner, &snap.row, &snap.events).await?;
        let result = timeout(
            Duration::from_secs(30),
            cli.manage(action, &v, method == Method::POST),
        )
        .await
        .map_err(unavailable)?;
        if result.is_ok() || result.as_ref().is_err_and(|e| e.status < 500) {
            *owner = Some(cli)
        }
        return result;
    }
    let pending = slot
        .pending
        .lock()
        .await
        .as_ref()
        .map(|(q, _)| q.clone())
        .into_iter()
        .collect::<Vec<_>>();
    let active = s.turn_control.is_active(id);
    let loaded = active || slot.client.try_lock().is_ok_and(|c| c.is_some());
    let last = |kind: &str| {
        snap.events
            .iter()
            .rev()
            .find(|e| e["type"] == kind)
            .cloned()
            .unwrap_or_default()
    };
    let mut out = json!({"available":true,"session_loaded":loaded,"persisted_session":last("provider_bound")["provider_session_id"].is_string(),
 "pending_interactions":pending,"permission_mode":"default","permission_modes":["default"],"active_permission_mode":active.then_some("default"),
 "transport":if backend=="claude"{"agent-sdk"}else{"acp"},"interactive_capability":if backend=="claude"{"claude_sdk_interactive_v1"}else{"gemini_interactive_v1"},
 "policy":{"permission_mode":"default"},"status":{"type":if active{"active"}else if loaded{"idle"}else{"notLoaded"},"activeFlags":if pending.is_empty(){json!([])}else{json!(["waitingOnApproval"])}},
 "features":{"approvals":true,"questions":backend=="claude","interrupt":true,"mcp_management":backend=="claude","goals":backend=="claude","context_usage_refresh":backend=="claude"}});
    out["available"] = json!(loaded || program::command(backend == "claude").is_some());
    if backend == "claude" {
        out["goal"] = last("claude_goal_updated")["goal"].clone();
        out["goal_starting"] = json!(active && action == "goal");
    }
    Ok(out)
}
async fn connection(owner: &mut Option<Client>, row: &Value, events: &[Value]) -> Result<Client> {
    let bound = events
        .iter()
        .rev()
        .find(|e| e["type"] == "provider_bound")
        .and_then(|v| v["provider_session_id"].as_str());
    if let Some(mut c) = owner.take()
        && c.child.try_wait().ok() == Some(None)
        && c.cwd == row["cwd"]
        && c.model == row["model"]
        && c.claude == (row["backend"] == "claude")
        && bound.is_none_or(|x| x == c.thread)
    {
        return Ok(c);
    }
    timeout(Duration::from_secs(30), Client::start(row, bound))
        .await
        .map_err(unavailable)?
}
async fn emit(
    s: &ServiceState,
    id: &str,
    backend: &str,
    run: &str,
    mut event: Value,
) -> Result<()> {
    event["backend"] = json!(backend);
    event["run_id"] = json!(run);
    event["id"] = json!(key());
    event["ts"] = json!(timestamp()?);
    turn_queue::publish(s, id, event).await?;
    Ok(())
}
pub async fn launch(
    s: Arc<ServiceState>,
    id: &str,
    row: &Value,
    request: &Value,
    queued: Option<&str>,
) -> Result<(Acceptance, Value)> {
    if !supported(row)
        || request["file_ids"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
        || !request["skill_selection"].is_null()
        || !request["purpose"].is_null()
    {
        return Err(error(422, "Unsupported provider turn"));
    }
    let slot = s.provider_settings.3.slot(id).await;
    let mut owner = slot
        .client
        .try_lock()
        .map_err(|_| error(409, "Provider is busy"))?;
    let snap = native_turn_events::snapshot_under_gate(&s, id, 0)
        .await
        .ok_or_else(|| unavailable(()))?;
    let mut cli = connection(&mut owner, row, &snap.events).await?;
    let run = key();
    let backend = row["backend"].as_str().unwrap().to_owned();
    let prompt = request["prompt"].as_str().ok_or_else(invalid)?.to_owned();
    let journal = agentsdock_chat::delivery::Journal::open(s.ownership.clone(), id.into())
        .await
        .map_err(unavailable)?;
    native_turn_events::observe(s.events.clone(), id.into(), &journal);
    let start = json!({"type":"turn_started","ts":timestamp()?,"id":key(),"prompt":prompt,"client_request_id":request["client_request_id"],"queued_id":queued,"backend":backend,"transport":if cli.claude{"stream-json"}else{"acp"},"run_id":run,"file_ids":[],"model":row["model"]});
    let proof = journal
        .append(vec![start])
        .map_err(unavailable)?
        .wait()
        .await
        .map_err(unavailable)?;
    let (stop, mut cancel) = Stop::channel();
    let (settled, rx) = watch::channel(None);
    s.turn_control
        .insert(id.into(), run.clone(), vec![], stop, rx, journal.clone());
    let result = json!({"run_id":run,"queued":false});
    let id = id.to_owned();
    drop(owner);
    tokio::spawn(async move {
        let outcome = tokio::select! {biased;_=cancel.changed()=>Ok(true),v=cli.prompt(&s,&slot,&id,&run,&backend,&prompt)=>v.map(|_|false)};
        slot.pending.lock().await.take();
        let stopped = matches!(outcome, Ok(true));
        if outcome.is_err() {
            let _=emit(&s,&id,&backend,&run,json!({"type":"error","message":"Provider turn failed. Check CLI installation, login and session availability."})).await;
        }
        let done=emit(&s,&id,&backend,&run,json!({"type":"turn_finished","stopped":stopped,"exit_code":if outcome.is_ok(){0}else{1}})).await;
        if matches!(outcome, Ok(false)) && done.is_ok() {
            *slot.client.lock().await = Some(cli)
        } else {
            let _ = cli.child.kill().await;
        }
        let closed = journal.close().await.map_err(unavailable);
        s.turn_control.finish(&id, &run);
        let ok = done.and(closed).map(|_| stopped);
        let resume = matches!(ok, Ok(false));
        settled.send_replace(Some(ok));
        native_turn_events::persist_agent_tip(&s, &id).await;
        if resume {
            turn_queue::wake(s, id)
        }
    });
    Ok((Acceptance::new(result.clone(), proof), result))
}
