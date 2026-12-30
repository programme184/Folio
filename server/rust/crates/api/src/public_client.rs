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
        .route("/api/local-sessions", get(super::local_sessions::list))
        .route(
            "/api/sessions/{id}/history/prune-duplicates",
            post(super::local_sessions::prune::prune),
        )
        .route(
            "/api/sessions/{id}/history/maintenance",
            post(super::local_sessions::maintenance::retry),
        )
        .route(
            "/api/sessions/{id}/import-history",
            post(super::local_sessions::sync),
        )
        .route(
            "/api/sessions/bulk-import",
            post(super::local_sessions::import),
        )
        .route(
            "/api/working-directories/complete",
            get(super::working_directories::complete),
        )
        .route("/api/diagnostics/host", get(super::host::get))
        .route(
            "/api/sessions/{id}/provider-commands",
            get(super::commands::get),
        )
        .route(
            "/api/sessions/{id}/codex/compact",
            post(super::compaction::post),
        )
        .route("/api/sessions/{id}/codex/review", post(super::review::post))
        .route(
            "/api/sessions/{id}/codex/rotate",
            post(super::rotation::post),
        )
        .route(
            "/api/sessions/{id}/codex/rollback",
            post(super::codex_runtime::rollback),
        )
        .route(
            "/api/sessions/{id}/provider/reload",
            post(super::codex_runtime::reload),
        )
        .route("/api/runtime/catalog", get(super::catalog::get))
        .route("/api/sessions/{id}/subagents", get(super::children::get))
        .route("/api/health", get(health))
        .route("/api/sessions", get(list_sessions))
        .route(
            "/api/sessions/{id}/emergency/acknowledge",
            post(super::alerts::acknowledge),
        )
        .route(
            "/api/sessions/{id}/processes",
            get(super::workspace::process_logs::processes),
        )
        .route(
            "/api/sessions/{id}/processes/log",
            get(super::workspace::process_logs::log),
        )
        .route(
            "/api/sessions/{id}/runs/{run}/trace",
            get(super::diagnostics::trace),
        )
        .route(
            "/api/sessions/{session_id}/codex/runtime",
            get(super::codex_runtime::status),
        )
        .route(
            "/api/sessions/{id}/digest",
            axum::routing::post(super::digest::preview),
        )
        .route(
            "/api/sessions/{id}/digest/send",
            axum::routing::post(super::digest::send),
        )
        .route(
            "/api/sessions/{session_id}/codex/interactions/{interaction_id}/resolve",
            axum::routing::post(super::interactions::resolve),
        )
        .route(
            "/api/sessions/{session_id}/codex/load",
            post(super::codex_runtime::load),
        )
        .route(
            "/api/sessions/{session_id}/codex/background-terminals",
            get(super::codex_controls::list),
        )
        .route(
            "/api/sessions/{session_id}/codex/background-terminals/terminate",
            post(super::codex_controls::terminate),
        )
        .route(
            "/api/sessions/{session_id}/codex/background-terminals/clean",
            post(super::codex_controls::clean),
        )
        .route(
            "/api/sessions/{session_id}/codex/goal",
            get(super::codex_controls::goal)
                .put(super::goal_control::put)
                .delete(super::goal_control::clear),
        )
        .route(
            "/api/sessions/{session_id}/codex/permission-profiles",
            get(super::codex_controls::profiles),
        )
        .route(
            "/api/sessions/{session_id}/discard-empty",
            post(super::placeholder::discard),
        )
        .route(
            "/api/sessions/{session_id}/dismiss-empty",
            post(super::placeholder::dismiss),
        )
        .route(
            "/api/sessions/{session_id}/agent-team-mail-routes",
            get(super::inbox::team_mail::list),
        )
        .route(
            "/api/sessions/{session_id}/agent-team-mail-routes/{route_id}",
            axum::routing::delete(super::inbox::team_mail::remove),
        )
        .route(
            "/api/sessions/{session_id}/agent-handoff-routes",
            get(super::inbox::routes_snapshot).post(super::inbox::policy::create),
        )
        .route(
            "/api/sessions/{session_id}/agent-handoff-routes/{route_id}",
            axum::routing::patch(super::inbox::policy::update).delete(super::inbox::policy::remove),
        )
        .route(
            "/api/cross-chat/handoffs/{envelope_id}",
            get(super::inbox::handoff::get),
        )
        .route(
            "/api/cross-chat/handoffs/{envelope_id}/cancel",
            post(super::inbox::handoff::cancel),
        )
        .route(
            "/api/cross-chat/exchanges/{exchange_id}",
            get(super::inbox::handoff::get_exchange),
        )
        .route(
            "/api/cross-chat/exchanges/{exchange_id}/cancel",
            post(super::inbox::cancellation::cancel_exchange),
        )
        .route(
            "/api/sessions/{session_id}/queue/{queued_id}/skip-cross-chat-delivery",
            post(super::inbox::cancellation::skip),
        )
        .route("/api/sessions/{session_id}/inbox", get(super::inbox::read))
        .route(
            "/api/sessions/{session_id}/inbox/{message_id}",
            axum::routing::delete(super::inbox::deletion::delete),
        )
        .route("/api/sessions", post(super::session_creation::create))
        .route("/api/sessions/{id}/fork", post(super::fork::post))
        .route(
            "/api/sessions/{session_id}",
            get(get_session)
                .patch(super::session_updates::update)
                .delete(super::placeholder::delete),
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
    let routes = routes
        .merge(super::workspace::routes())
        .merge(super::terminal::routes())
        .merge(super::jobs::routes())
        .merge(super::search::routes())
        .merge(super::pins::routes());
    let routes = routes
        .route(
            "/api/sessions/{session_id}/prompts/{event_id}",
            axum::routing::patch(super::turn_admission::revision::patch),
        )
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
    super::local_sessions::maintenance::schedule(&state, &session_id, row, false);
    let page = match Page::parse(request.uri().query().unwrap_or("")) {
        Ok(page) => page,
        Err((status, body)) => return (status, Json(body)).into_response(),
    };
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
                "server_identity":crate::search::identity(&state).ok(),"server_instance_id":state.control.instance,
                "chat_readiness":{"ready":true,"state":"ready","message":null},
                "websocket_runtime":true,"managed_updates":crate::updates::managed::managed(),"active":active,
                "active_sessions":active,
                "runtimes":{"codex":{"available":true}},
                "capabilities":{"event_stream_liveness_v1":{"available":true,"version":1},
                "cross_chat_handoffs_v1":{"available":!state.token.is_empty(),"version":7,"actions":["route"],"default_action":"route","supported_target_backends":["codex"],
                "features":{"durable_route_grants":true,"agent_cross_chat_routes":true,"agent_ambient_local_handoffs":false,
                "route_hint_mentions":true,"route_mentions":true,"async_route_v1":true,"chat_mailbox_v1":true},
                "agent_routes":{"policy":"default_deny","client_capability":"agent_cross_chat_routes_v2","durable":true,"same_server_only":true,"directional":true,
                "revoke_requires_revision":true,"async_route_v1":{"available":true,"mode":"async_route_v1","client_capability":"chat_conversation_async_route_v1"}}},
                    "codex_provider_v1":{"available":true,"wire_api":"responses","per_chat":true,
                        "per_chat_models":true,"model_discovery":true,"model_compatibility":true},
                    "local_provider_commands_v1":{"available":true,"required":false,"version":1,"endpoint":"/api/sessions/{session_id}/provider-commands","supported_backends":["codex"],"client_capability_by_backend":{"codex":"codex_interactive_v1"}},
                    "working_directory_completion":{"available":true,"version":1},
                    "pinned_items":{"available":true,"version":1,"max_items_per_session":500},
                    "side_questions":{"available":true,"version":2,"native_context":true,"backends":["codex"],"max_question_chars":524288,"sync":true,"runtime_settings":true},
                    "port_forwarding_v1":state.tunnels.capability(),
                    "windows_terminal":{"available":cfg!(windows),"backend":"ConPTY","persistent_until_server_exit":true},
                    "workspace_intelligence":{"available":!state.token.is_empty() && super::workspace::capability()["available"]==true,"required":false,"version":1,"languages":["python","typescript"],"websocket_protocol":"agentsdock-intelligence-v1"},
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
    let client = form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes())
        .find_map(|(name, value)| (name == "placeholder_client_id").then(|| value.into_owned()));
    let summary = form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes())
        .find_map(|(name, value)| (name == "summary").then(|| value == "true"))
        .unwrap_or(false);
    {
        let ordered = agentsdock_sessions::ordering::sorted(
            snapshot.records.values().map(|row| row.as_ref()),
        );
        let mut sessions = Vec::with_capacity(ordered.len());
        let mut hidden = 0;
        for row in ordered {
            if client
                .as_deref()
                .is_some_and(|id| super::placeholder::hidden(&state, row, id))
            {
                hidden += 1;
                continue;
            }
            if super::native_turn_events::enabled(&state, row)
                && (row["session_id"].is_string()
                    || row["parent_id"].is_string()
                    || row["codex_rotated_threads"].is_array())
            {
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
        if sessions.len() + hidden == snapshot.records.len() {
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
