//! Legacy admin contract. The old server-wide disable switch is
//! retired; per-chat goal state belongs to the session application service.
use super::ServiceState;
use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Request, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{MethodFilter, on},
};
use serde_json::{Value, json};
use std::sync::Arc;

pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new().route(
        "/api/admin/codex/goals",
        on(MethodFilter::GET, status).on(MethodFilter::PUT, update),
    )
}

fn document() -> Value {
    json!({"enabled":true,"configurable":false,"default_enabled":true,
        "scope":"server","reconfiguring":false,
        "message":"Persistent Codex goals are always available. Manage each goal in its chat."})
}

fn detail(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn validation(kind: &str, location: &[Value], message: &str, input: Value) -> Response {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":[{
            "type":kind,"loc":location,"msg":message,"input":input
        }]})),
    )
        .into_response()
}

fn invalid_json(error: serde_json::Error, body: &[u8]) -> Response {
    let raw = error.to_string();
    let last = body.iter().rev().find(|byte| !byte.is_ascii_whitespace());
    let message = if raw.contains("EOF while parsing a value") || raw.contains("expected value") {
        "Expecting value"
    } else if raw.contains("key must be a string")
        || raw.contains("EOF while parsing an object")
            && last.is_some_and(|byte| *byte == b'{' || *byte == b',')
    {
        "Expecting property name enclosed in double quotes"
    } else if raw.contains("expected `:`") {
        "Expecting ':' delimiter"
    } else {
        "Expecting ',' delimiter"
    };
    let position = body
        .split(|byte| *byte == b'\n')
        .take(error.line().saturating_sub(1))
        .map(|line| line.len() + 1)
        .sum::<usize>()
        + error.column();
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":[{
            "type":"json_invalid","loc":["body",position],"msg":"JSON decode error",
            "input":{},"ctx":{"error":message}
        }]})),
    )
        .into_response()
}

fn parse_bool(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(value) => Some(*value),
        Value::Number(number) if number.as_f64() == Some(1.0) => Some(true),
        Value::Number(number) if number.as_f64() == Some(0.0) => Some(false),
        Value::String(value) => match value.to_ascii_lowercase().as_str() {
            "true" | "t" | "yes" | "y" | "on" | "1" => Some(true),
            "false" | "f" | "no" | "n" | "off" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

async fn update(State(state): State<Arc<ServiceState>>, request: Request) -> Response {
    if state.ownership.validate().is_err() {
        return detail(StatusCode::SERVICE_UNAVAILABLE, "state ownership changed");
    }
    let headers = request.headers();
    let types = headers.get_all("content-type").iter().collect::<Vec<_>>();
    if types.len() != 1
        || !types[0].to_str().ok().is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
        })
    {
        return detail(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Codex settings requests require application/json",
        );
    }
    let transfer = headers.contains_key("transfer-encoding");
    let lengths = headers.get_all("content-length").iter().collect::<Vec<_>>();
    if lengths.len() > 1 || (transfer && !lengths.is_empty()) {
        return detail(StatusCode::BAD_REQUEST, "request body framing is invalid");
    }
    if transfer {
        return detail(
            StatusCode::BAD_REQUEST,
            "Codex settings requests do not accept transfer encoding",
        );
    }
    let Some(length) = lengths.first() else {
        return detail(
            StatusCode::LENGTH_REQUIRED,
            "Codex settings request content length is required",
        );
    };
    let raw_length = length.to_str().unwrap_or("");
    let Ok(size) = raw_length.parse::<usize>() else {
        return detail(StatusCode::BAD_REQUEST, "request content length is invalid");
    };
    if raw_length != size.to_string() {
        return detail(StatusCode::BAD_REQUEST, "request content length is invalid");
    }
    if size > 256 {
        return detail(StatusCode::PAYLOAD_TOO_LARGE, "request body is too large");
    }
    if size == 0 {
        return detail(
            StatusCode::BAD_REQUEST,
            "Codex settings request content length is invalid",
        );
    }
    let Ok(body) = to_bytes(request.into_body(), 256).await else {
        return detail(StatusCode::PAYLOAD_TOO_LARGE, "request body is too large");
    };
    if body.len() != size {
        return detail(
            StatusCode::BAD_REQUEST,
            "request content length does not match the body",
        );
    }
    let value = match serde_json::from_slice::<Value>(&body) {
        Ok(value) => value,
        Err(error) => return invalid_json(error, &body),
    };
    let Value::Object(ref object) = value else {
        if value.is_null() {
            return validation("missing", &[json!("body")], "Field required", Value::Null);
        }
        return validation(
            "model_attributes_type",
            &[json!("body")],
            "Input should be a valid dictionary or object to extract fields from",
            value,
        );
    };
    let Some(enabled) = object.get("enabled") else {
        return validation(
            "missing",
            &[json!("body"), json!("enabled")],
            "Field required",
            value,
        );
    };
    let Some(enabled_bool) = parse_bool(enabled) else {
        let parsing = enabled.is_string()
            || enabled.is_number() && enabled.as_f64().is_some_and(|v| v.fract() == 0.0);
        return validation(
            if parsing { "bool_parsing" } else { "bool_type" },
            &[json!("body"), json!("enabled")],
            if parsing {
                "Input should be a valid boolean, unable to interpret input"
            } else {
                "Input should be a valid boolean"
            },
            enabled.clone(),
        );
    };
    if !enabled_bool {
        return detail(
            StatusCode::CONFLICT,
            "Persistent Codex goals cannot be disabled server-wide. Pause individual goals in their chats.",
        );
    }
    Json(document()).into_response()
}

async fn status(State(state): State<Arc<ServiceState>>, request: Request) -> Response {
    if request.method() != Method::GET {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [("allow", "GET")],
            Json(json!({"detail":"Method Not Allowed"})),
        )
            .into_response();
    }
    if state.ownership.validate().is_err() {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"detail":"state ownership changed"})),
        )
            .into_response();
    }
    Json(document()).into_response()
}
