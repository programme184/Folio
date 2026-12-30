//! Exact run Stop control for opt-in Codex application turns.
use super::ServiceState;
use agentsdock_execution::codex::runs::Stop;
use agentsdock_sessions::registry::Error;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::watch;

pub(crate) type Outcome = Result<bool, Error>;

#[derive(Clone)]
struct Active {
    #[cfg(feature = "team-member")]
    team_sends: HashMap<String, (String, String, Option<serde_json::Value>)>,
    shell: Option<tokio::sync::mpsc::Sender<agentsdock_execution::codex::runs::ShellRequest>>,
    usage: Option<serde_json::Value>,
    issued: Vec<serde_json::Value>,
    run: String,
    started: std::time::Instant,
    started_at: Option<String>,
    stop: Stop,
    result: watch::Receiver<Option<Outcome>>,
    journal: agentsdock_chat::delivery::Journal,
}

#[derive(Clone, Default)]
pub struct Controls(Arc<Mutex<HashMap<String, Active>>>);

impl Controls {
    #[cfg(feature = "team-member")]
    pub(crate) fn team_effect(
        &self,
        id: &str,
        run: &str,
        route: &str,
        key: &str,
        digest: &str,
        receipt: Option<serde_json::Value>,
    ) -> Result<Option<serde_json::Value>, Error> {
        let denied = crate::inbox::mcp::denied;
        let mut locked = self.0.lock().map_err(|_| denied())?;
        let a = locked
            .get_mut(id)
            .filter(|a| a.run == run && !a.stop.requested() && a.result.borrow().is_none())
            .ok_or_else(denied)?;
        if let Some((r, d, saved)) = a.team_sends.get_mut(key) {
            if r != route || d != digest {
                return Err(denied());
            }
            if let Some(receipt) = receipt {
                *saved = Some(receipt);
                return Ok(None);
            }
            let mut old = saved.clone().ok_or_else(denied)?;
            old["duplicate"] = json!(true);
            return Ok(Some(old));
        }
        if receipt.is_some()
            || a.team_sends.len() >= 4
            || a.team_sends.values().any(|(r, _, _)| r == route)
        {
            return Err(denied());
        }
        a.team_sends
            .insert(key.into(), (route.into(), digest.into(), None));
        Ok(None)
    }
    pub(crate) fn current_run(&self, id: &str) -> Option<String> {
        let map = self.0.lock().ok()?;
        let active = map.get(id)?;
        (!active.stop.requested() && active.result.borrow().is_none()).then(|| active.run.clone())
    }
    pub(crate) fn tool_owner(&self, run: &str) -> Option<(String, Vec<serde_json::Value>)> {
        let locked = self.0.lock().ok()?;
        let mut owners = locked
            .iter()
            .filter(|(_, a)| a.run == run && !a.stop.requested() && a.result.borrow().is_none());
        let (id, a) = owners.next()?;
        owners
            .next()
            .is_none()
            .then(|| (id.clone(), a.issued.clone()))
    }
    pub(crate) fn tool_active(&self, id: &str, run: &str) -> bool {
        self.tool_owner(run).is_some_and(|(owner, _)| owner == id)
    }
    pub(crate) fn stop_exact(&self, id: &str, run: &str) {
        if let Some(current) = self
            .0
            .lock()
            .expect("native turn control")
            .get(id)
            .filter(|entry| entry.run == run)
        {
            current.stop.request();
        }
    }
    pub(crate) fn insert(
        &self,
        id: String,
        run: String,
        issued: Vec<serde_json::Value>,
        stop: Stop,
        result: watch::Receiver<Option<Outcome>>,
        journal: agentsdock_chat::delivery::Journal,
    ) {
        self.0.lock().expect("native turn control").insert(
            id,
            Active {
                #[cfg(feature = "team-member")]
                team_sends: HashMap::new(),
                usage: None,
                shell: None,
                issued,
                run,
                started: std::time::Instant::now(),
                started_at: super::session_creation::timestamp().ok(),
                stop,
                result,
                journal,
            },
        );
    }
    pub(crate) fn attach_shell(
        &self,
        id: &str,
        run: &str,
        sender: tokio::sync::mpsc::Sender<agentsdock_execution::codex::runs::ShellRequest>,
    ) {
        if let Some(owner) = self
            .0
            .lock()
            .expect("native turn control")
            .get_mut(id)
            .filter(|v| v.run == run)
        {
            owner.shell = Some(sender);
        }
    }
    pub(crate) fn shell(
        &self,
        id: &str,
    ) -> Option<(
        String,
        tokio::sync::mpsc::Sender<agentsdock_execution::codex::runs::ShellRequest>,
    )> {
        let owners = self.0.lock().ok()?;
        let owner = owners.get(id)?;
        if owner.stop.requested() || owner.result.borrow().is_some() {
            return None;
        }
        Some((owner.run.clone(), owner.shell.clone()?))
    }
    pub(crate) fn update_usage(&self, id: &str, run: &str, value: &serde_json::Value) -> bool {
        let mut active = self.0.lock().expect("native turn control");
        let Some(entry) = active.get_mut(id).filter(|a| a.run == run) else {
            return false;
        };
        entry.usage = Some(value.clone());
        true
    }
    pub(crate) fn usage(&self, id: &str) -> Option<serde_json::Value> {
        self.0.lock().ok()?.get(id)?.usage.clone()
    }
    pub(crate) fn journal(&self, id: &str) -> Option<agentsdock_chat::delivery::Journal> {
        self.0
            .lock()
            .expect("native turn control")
            .get(id)
            .map(|entry| entry.journal.clone())
    }
    pub(crate) fn finish(&self, id: &str, run: &str) {
        let mut active = self.0.lock().expect("native turn control");
        if active.get(id).is_some_and(|entry| entry.run == run) {
            active.remove(id);
        }
    }
    pub(crate) fn is_active(&self, id: &str) -> bool {
        self.0.lock().expect("native turn control").contains_key(id)
    }
    // The Codex app-server is shared. It is not a child process owned by
    // this run. Its JSON-RPC stdout must never appear as a user log.
    pub(crate) fn process_info(
        &self,
        id: &str,
        row: &serde_json::Value,
        now: &str,
    ) -> serde_json::Value {
        let current = self.0.lock().expect("native turn control");
        let Some(active) = current.get(id) else {
            return json!({"session_id":id,"active":false,"processes":[],"generated_at":now});
        };
        json!({"session_id":id,"run_id":active.run,"backend":"codex","active":true,"transport":"app-server",
            "cwd":row["cwd"],"pid":null,"pgid":null,"argv":["codex","app-server","--listen","stdio://"],
            "started_at":active.started_at,"elapsed_seconds":active.started.elapsed().as_secs(),
            "stop_requested":active.stop.requested(),"processes":[],"generated_at":now,
            "stdout_tail":{"stream":"stdout","run_id":active.run,"backend":"codex","lines":0,
            "total_lines":0,"truncated":false,"text":"","updated_at":null,"generated_at":now}})
    }
    pub(crate) fn active_sessions(&self) -> Vec<String> {
        self.0
            .lock()
            .expect("native turn control")
            .keys()
            .cloned()
            .collect()
    }

    pub(crate) async fn interrupt_for_queue(&self, id: &str) -> Result<bool, Error> {
        let active = self.0.lock().expect("native turn control").get(id).cloned();
        let Some(mut active) = active else {
            return Ok(false);
        };
        active.stop.request();
        match tokio::time::timeout(
            Duration::from_secs(8),
            active.result.wait_for(Option::is_some),
        )
        .await
        {
            Ok(Ok(result)) => result.as_ref().expect("settled Stop").clone(),
            _ => Err(Error {
                status: 409,
                message: "The current run has not stopped. The queued message is retained.".into(),
            }),
        }
    }
}

pub async fn stop(State(state): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    let Ok(snapshot) = state.sessions.snapshot().await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"session registry unavailable"})),
        )
            .into_response();
    };
    let Some(row) = snapshot.records.get(&id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"detail":"session not found"})),
        )
            .into_response();
    };
    if !super::native_turn_events::enabled(&state, row) {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"native Stop unavailable for this chat"})),
        )
            .into_response();
    }
    if super::inbox::wake::enabled(&state) {
        if let Some(gates) = &state.turn_receipts {
            let Ok(_guard) = gates.lifecycle(&id).await else {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            };
            if super::inbox::wake::suppress(&state, &id).await.is_err() {
                return StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
        }
    }
    let active = state
        .turn_control
        .0
        .lock()
        .expect("native turn control")
        .get(&id)
        .cloned();
    let Some(mut active) = active else {
        return Json(json!({"ok":true,"stopped":false,"pending":false})).into_response();
    };
    active.stop.request();
    // Dropping the HTTP waiter neither revokes the signal nor owns teardown.
    match tokio::time::timeout(
        Duration::from_secs(8),
        active.result.wait_for(Option::is_some),
    )
    .await
    {
        Ok(Ok(result)) => match result.as_ref().expect("settled Stop") {
            Ok(stopped) => {
                Json(json!({"ok":true,"stopped":stopped,"pending":false})).into_response()
            }
            Err(error) => (
                StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                Json(json!({"detail":error.message})),
            )
                .into_response(),
        },
        Ok(Err(_)) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"native Stop outcome unavailable"})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::ACCEPTED,
            Json(json!({"ok":true,"stopped":false,"pending":true})),
        )
            .into_response(),
    }
}
