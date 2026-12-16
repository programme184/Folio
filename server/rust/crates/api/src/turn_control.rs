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
    run: String,
    stop: Stop,
    result: watch::Receiver<Option<Outcome>>,
    journal: agentsdock_chat::delivery::Journal,
}

#[derive(Clone, Default)]
pub struct Controls(Arc<Mutex<HashMap<String, Active>>>);

impl Controls {
    pub(crate) fn insert(
        &self,
        id: String,
        run: String,
        stop: Stop,
        result: watch::Receiver<Option<Outcome>>,
        journal: agentsdock_chat::delivery::Journal,
    ) {
        self.0.lock().expect("native turn control").insert(
            id,
            Active {
                run,
                stop,
                result,
                journal,
            },
        );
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
