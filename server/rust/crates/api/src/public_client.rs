//! Ordinary desktop/mobile realm. Public health fails closed until its
//! companion session, event and task routes are accepted.
use super::{ServiceState, session_facts, session_page::Page};
use agentsdock_sessions::application_events;
use axum::{
    Json, Router,
    extract::{Path, Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::json;
use std::sync::Arc;

pub fn routes() -> Router<Arc<ServiceState>> {
    let routes = Router::new()
        .route(
            "/api/working-directories/complete",
            get(super::working_directories::complete),
        )
        .route("/api/health", get(health))
        .route("/api/sessions", get(list_sessions))
        .route("/api/sessions", post(super::session_creation::create))
        .route(
            "/api/sessions/{session_id}",
            get(get_session).patch(super::session_updates::update),
        )
        .route(
            "/api/sessions/{session_id}/read",
            post(super::session_metadata::read),
        )
        .route(
            "/api/sessions/{session_id}/unread",
            post(super::session_metadata::unread),
        )
        .route(
            "/api/sessions/{session_id}/order",
            post(super::session_metadata::order),
        );
    let routes = routes.merge(super::workspace::routes());
    #[cfg(unix)]
    let routes = routes
        .route(
            "/api/sessions/{session_id}/turns",
            post(super::turn_admission::post),
        )
        .route(
            "/api/sessions/{session_id}/timeline-index",
            get(super::native_turn_events::index),
        )
        .route(
            "/api/sessions/{session_id}/stop",
            post(super::turn_control::stop),
        )
        .route(
            "/api/sessions/{session_id}/queue/{queued_id}",
            axum::routing::delete(super::turn_queue::remove).patch(super::turn_queue::edit),
        )
        .route(
            "/api/sessions/{session_id}/queue/{queued_id}/move",
            post(super::turn_queue::reorder),
        )
        .route(
            "/api/sessions/{session_id}/queue/{queued_id}/run-now",
            post(super::turn_queue::run_now),
        );
    routes
}
async fn get_session(
    State(state): State<Arc<ServiceState>>,
    Path(session_id): Path<String>,
    request: Request,
) -> Response {
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    let snapshot = match state.sessions.snapshot().await {
        Ok(snapshot) => snapshot,
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"detail":"session registry unavailable"})),
            )
                .into_response();
        }
    };
    let Some(row) = snapshot.records.get(&session_id) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"detail":"session not found"})),
        )
            .into_response();
    };
    let page = match Page::parse(request.uri().query().unwrap_or("")) {
        Ok(page) => page,
        Err((status, body)) => return (status, Json(body)).into_response(),
    };
    #[cfg(unix)]
    if super::native_turn_events::enabled(&state, row) {
        let journal = super::native_turn_events::snapshot(&state, &session_id, 0).await;
        if let Some(journal) = journal
            && let Some(mut public) = super::native_turn_events::session(
                &state,
                &journal.row,
                false,
                journal.events.last(),
            )
            .await
            && let Ok(queue) = super::turn_queue::fold(&journal.events)
        {
            super::native_turn_events::apply_agent_tip(&mut public, &journal.events);
            if let Some(mut body) = page.project_native(public, &journal.events) {
                body["queued_turns"] = json!(queue.public());
                return Json(body).into_response();
            }
        }
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"Native turn timeline unavailable"})),
        )
            .into_response();
    }
    let journal = match application_events::Store::open(&state.state_directory)
        .and_then(|store| store.read(row))
    {
        Ok(journal) => journal,
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"detail":"Native session detail requires event and runtime facts"})),
            )
                .into_response();
        }
    };
    let evidence = Some(!journal.is_empty());
    let Some(facts) = session_facts::for_state(&state, row, evidence, false).await else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"Native session detail requires runtime facts"})),
        )
            .into_response();
    };
    let Ok(public) = agentsdock_sessions::projection::public_session(row, &facts, false) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"Native session projection unavailable"})),
        )
            .into_response();
    };
    match page.project(public, &journal) {
        Some(body) => Json(body).into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"application event projection unavailable"})),
        )
            .into_response(),
    }
}

pub async fn authorize(
    State(state): State<Arc<ServiceState>>,
    request: Request,
    next: Next,
) -> Response {
    let headers = request
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str().as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    let token = form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes())
        .find_map(|(name, value)| (name == "token").then(|| value.into_owned()));
    if !agentsdock_identity::ordinary_request_authorized(&state.token, &headers, token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"detail":"unauthorized"})),
        )
            .into_response();
    }
    next.run(request).await
}

async fn health(State(state): State<Arc<ServiceState>>) -> Response {
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"ok":false,"client_api_ready":false,
                "detail":"state ownership changed"})),
        )
            .into_response();
    }
    #[cfg(unix)]
    if state.native_desktop_preview {
        use agentsdock_sessions::scalar::truth;
        if let Ok(snapshot) = state.sessions.snapshot().await
            && !snapshot.recovery_required
            && snapshot.records.values().all(|row| {
                super::native_turn_events::enabled(&state, row)
                    && !truth(&row["_fork_initializing"])
            })
        {
            let active = state.turn_control.active_sessions();
            return Json(json!({
                "ok":true,"client_api_ready":false,"native_desktop_preview":true,
                "chat_readiness":{"ready":true,"state":"ready","message":null},
                "websocket_runtime":true,"managed_updates":false,"active":active,
                "active_sessions":active,
                "runtimes":{"codex":{"available":true}},
                "capabilities":{"event_stream_liveness_v1":{"available":true,"version":1},
                    "codex_provider_v1":{"available":true,"wire_api":"responses","per_chat":true,
                        "per_chat_models":true,"model_discovery":true,"model_compatibility":true},
                    "working_directory_completion":{"available":true,"version":1},
                    "workspace_files":super::workspace::capability()}
            }))
            .into_response();
        }
    }
    // The desktop treats ok:true as permission to bootstrap session and event
    // APIs. Do not advertise the maintained API contract before those routes
    // and their runtime facts exist in this process.
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"ok":false,"client_api_ready":false,
            "chat_readiness":{"ready":false,"state":"failed",
                "message":"Native client API migration is incomplete"},
            "detail":"Native client API migration is incomplete"})),
    )
        .into_response()
}

async fn list_sessions(State(state): State<Arc<ServiceState>>, request: Request) -> Response {
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    let snapshot = match state.sessions.snapshot().await {
        Ok(snapshot) => snapshot,
        Err(_) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({"detail":"session registry unavailable"})),
            )
                .into_response();
        }
    };
    // An empty registry has an exact wire result without provider observations.
    if snapshot.records.is_empty() {
        return Json(json!({"sessions":[]})).into_response();
    }
    let summary = form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes())
        .find_map(|(name, value)| (name == "summary").then(|| value == "true"))
        .unwrap_or(false);
    {
        let ordered = agentsdock_sessions::ordering::sorted(
            snapshot.records.values().map(|row| row.as_ref()),
        );
        let mut sessions = Vec::with_capacity(ordered.len());
        for row in ordered {
            #[cfg(unix)]
            if super::native_turn_events::enabled(&state, row) && row["session_id"].is_string() {
                let Some(public) =
                    super::native_turn_events::session(&state, row, summary, None).await
                else {
                    break;
                };
                sessions.push(public);
                continue;
            }
            let evidence = application_events::Store::open(&state.state_directory)
                .and_then(|store| store.read(row))
                .ok()
                .map(|events| !events.is_empty());
            let Some(facts) = session_facts::for_state(&state, row, evidence, summary).await else {
                break;
            };
            let Ok(public) = agentsdock_sessions::projection::public_session(row, &facts, summary)
            else {
                break;
            };
            sessions.push(public);
        }
        if sessions.len() == snapshot.records.len() {
            return Json(json!({"sessions":sessions})).into_response();
        }
    }
    // Other rows need their actual runtime facts. Never expose raw registry
    // records or fabricate live capability/unread state.
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"detail":"Native session projection requires runtime facts"})),
    )
        .into_response()
}
