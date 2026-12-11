//! Native-only operational realm; no ambient browser authority.
use super::ServiceState;
use axum::{
    Json, Router,
    extract::{Request, State},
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
