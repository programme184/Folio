//! Native-only operational realm; no ambient browser authority.
use super::ServiceState;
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
    Router::new()
        .route("/internal/native/v1/status", get(status))
        .route("/internal/native/v1/session-registry", get(registry_status))
        .route(
            "/internal/native/v1/session-cleanup/retry",
            post(retry_cleanup),
        )
        .route(
            "/internal/native/v1/codex/sessions/{id}/lease-check",
            post(codex_lease_check),
        )
        .route(
            "/internal/native/v1/codex/sessions/{id}/recover-completed",
            post(recover_completed),
        )
        .route(
            "/internal/native/v1/codex/sessions/{id}/recover-terminal",
            post(recover_terminal),
        )
}

#[cfg(unix)]
async fn recover_completed(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    recover_run(state, id, false).await
}

#[cfg(unix)]
async fn recover_terminal(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    recover_run(state, id, true).await
}

#[cfg(unix)]
async fn recover_run(state: Arc<ServiceState>, id: String, include_interrupted: bool) -> Response {
    use agentsdock_execution::codex::runs::{
        RecoveryStatus, reconcile_completed, reconcile_terminal,
    };

    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    let Some(manager) = &state.codex_manager else {
        return recovery_unavailable();
    };
    let recovered = if include_interrupted {
        reconcile_terminal(manager, state.ownership.clone(), &id).await
    } else {
        reconcile_completed(manager, state.ownership.clone(), &id).await
    };
    match recovered {
        Ok(RecoveryStatus::Idle) => Json(json!({"state":"idle"})).into_response(),
        Ok(RecoveryStatus::Recovered { .. }) => {
            if state.turn_receipts.is_some() {
                super::turn_queue::wake(state.clone(), id);
            }
            Json(json!({"state":"recovered"})).into_response()
        }
        Ok(RecoveryStatus::Unproven | RecoveryStatus::Found { .. }) => (
            StatusCode::CONFLICT,
            Json(json!({"state":"unresolved","detail":"The previous Codex run still requires recovery."})),
        )
            .into_response(),
        Err(error) => (
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":error.message})),
        )
            .into_response(),
    }
}

#[cfg(not(unix))]
async fn recover_completed() -> Response {
    recovery_unavailable()
}

#[cfg(not(unix))]
async fn recover_terminal() -> Response {
    recovery_unavailable()
}

fn recovery_unavailable() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"detail":"native Codex manager unavailable"})),
    )
        .into_response()
}

/// Internal integration probe: exercise authorization -> persisted session ->
/// manager credential selection -> live SDK metadata RPC without starting a
/// thread or turn. Accepted RPC work survives HTTP waiter loss.
#[cfg(unix)]
async fn codex_lease_check(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    use agentsdock_execution::codex::idle::BorrowKind;
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    let Some(manager) = &state.codex_manager else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"native Codex manager unavailable"})),
        )
            .into_response();
    };
    match manager
        .start_owned(&id, BorrowKind::Maintenance, |lease| async move {
            let generation = lease.generation();
            let session = lease.session().to_owned();
            lease
                .runtime()?
                .client()
                .request("config/read", json!({"includeLayers":false}))
                .await
                .map_err(|_| agentsdock_sessions::registry::Error {
                    status: 503,
                    message: "native Codex metadata request failed".into(),
                })?;
            Ok((generation, session))
        })
        .await
    {
        Ok(work) => match work.wait().await {
            Ok((generation, session)) => {
                Json(json!({"generation":generation,"session_id":session})).into_response()
            }
            Err(error) => (
                StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                Json(json!({"detail":error.message})),
            )
                .into_response(),
        },
        Err(error) => (
            StatusCode::from_u16(error.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":error.message})),
        )
            .into_response(),
    }
}
#[cfg(not(unix))]
async fn codex_lease_check() -> Response {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"detail":"native Codex manager unavailable"})),
    )
        .into_response()
}

pub async fn authorize(
    State(state): State<Arc<ServiceState>>,
    request: Request,
    next: Next,
) -> Response {
    let forbidden = request.headers().keys().any(|name| {
        matches!(name.as_str(), "origin" | "cookie") || name.as_str().starts_with("sec-fetch-")
    });
    if forbidden {
        return (StatusCode::FORBIDDEN, Json(json!({"detail":"forbidden"}))).into_response();
    }
    let query_has_token = form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes())
        .any(|(name, _)| name == "token");
    let headers = request
        .headers()
        .iter()
        .map(|(name, value)| (name.as_str().as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    if !agentsdock_identity::exact_native_header_authorized(&state.token, &headers, query_has_token)
    {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"detail":"unauthorized"})),
        )
            .into_response();
    }
    next.run(request).await
}

async fn status(State(state): State<Arc<ServiceState>>) -> Response {
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    Json(json!({"runtime":"rust", "client_api_ready":false, "state_owned":true})).into_response()
}

// Migration diagnostics only: never expose private session records through the
// operational realm or pretend provider/session application APIs have cut over.
async fn registry_status(State(state): State<Arc<ServiceState>>) -> Response {
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    match state.sessions.snapshot().await {
        Ok(snapshot) => Json(json!({"runtime":"rust", "client_api_ready":false,
            "record_count":snapshot.records.len(), "revision":snapshot.revision,
            "persisted_revision":snapshot.persisted_revision,
            "durable_revision":snapshot.durable_revision,
            "writes":snapshot.writes, "last_write_failed":snapshot.last_write_failed, "transaction_recovery_required":snapshot.recovery_required,"pending_cleanup":snapshot.pending_cleanup}))
        .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"session registry unavailable"})),
        )
            .into_response(),
    }
}
async fn retry_cleanup(State(state): State<Arc<ServiceState>>) -> Response {
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    match state.sessions.drain_cleanup().await {
        Ok(receipt) => Json(receipt.value).into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"native cleanup unavailable"})),
        )
            .into_response(),
    }
}
