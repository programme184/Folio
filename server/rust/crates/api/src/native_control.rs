//! Native-only operational realm; no ambient browser authority.
use super::ServiceState;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::StatusCode,
    middleware::Next,
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::json;
use std::sync::Arc;

pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new().route("/internal/native/v1/status", get(status))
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
