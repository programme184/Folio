//! Strict native admin transport; credentials and long-lived work stay in the
//! execution service, and responses never serialize request bodies or errors.
use super::{ServiceState, session_creation};
use agentsdock_execution::codex::{ConnectionRequest, Connections};
use agentsdock_sessions::registry::{Error, Result};
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{RawQuery, Request, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/api/admin/codex/provider",
            get(status).put(save).delete(reset),
        )
        .route("/api/admin/codex/provider/test", post(test))
        .route(
            "/api/admin/codex/provider/models",
            get(models).post(entered_models),
        )
}
pub(super) fn error(status: u16, message: &str) -> Error {
    Error {
        status,
        message: message.into(),
    }
}
pub(super) fn service(state: &ServiceState) -> Result<Connections> {
    state
        .ownership
        .validate()
        .map_err(|_| error(503, "state ownership changed"))?;
    state
        .codex_connections
        .clone()
        .ok_or_else(|| error(503, "native Codex connection service unavailable"))
}
pub(super) fn response(result: Result<Value>) -> Response {
    let mut response = match result {
        Ok(value) => Json(value).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":e.message})),
        )
            .into_response(),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    response
}
async fn body(request: Request) -> Result<Value> {
    let types = request
        .headers()
        .get_all(header::CONTENT_TYPE)
        .iter()
        .collect::<Vec<_>>();
    if types.len() != 1
        || !types[0].to_str().ok().is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
        })
    {
        return Err(error(
            415,
            "Codex settings requests require application/json",
        ));
    }
    let bytes = to_bytes(request.into_body(), 16 * 1024)
        .await
        .map_err(|_| error(413, "Codex settings request too large"))?;
    serde_json::from_slice(&bytes).map_err(|_| error(422, "invalid Codex settings JSON"))
}
async fn wait(request: Result<ConnectionRequest>) -> Result<Value> {
    request?.wait().await
}
async fn status(State(state): State<Arc<ServiceState>>) -> Response {
    response(match service(&state) {
        Ok(service) => service.status().await,
        Err(error) => Err(error),
    })
}
async fn save(State(state): State<Arc<ServiceState>>, request: Request) -> Response {
    response(
        async {
            let service = service(&state)?;
            let value = body(request).await?;
            wait(service.save(value, session_creation::timestamp()?)).await
        }
        .await,
    )
}
async fn reset(State(state): State<Arc<ServiceState>>) -> Response {
    response(async { wait(service(&state)?.reset(session_creation::timestamp()?)).await }.await)
}
async fn test(State(state): State<Arc<ServiceState>>, request: Request) -> Response {
    response(
        async {
            let service = service(&state)?;
            wait(service.test(body(request).await?)).await
        }
        .await,
    )
}
async fn entered_models(State(state): State<Arc<ServiceState>>, request: Request) -> Response {
    response(
        async {
            let service = service(&state)?;
            wait(service.entered_models(body(request).await?)).await
        }
        .await,
    )
}
async fn models(State(state): State<Arc<ServiceState>>, RawQuery(query): RawQuery) -> Response {
    response(
        async {
            let service = service(&state)?;
            let mut id = None;
            for (key, value) in form_urlencoded::parse(query.as_deref().unwrap_or("").as_bytes()) {
                if key != "session_id" || id.is_some() || value.is_empty() || value.len() > 256 {
                    return Err(error(422, "invalid model catalog session"));
                }
                id = Some(value.into_owned());
            }
            wait(service.models(id)).await
        }
        .await,
    )
}
