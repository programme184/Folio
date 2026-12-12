use serde_json::{Value, json};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Unsupported,
    UnsupportedParameter,
    AuthenticationFailed,
    ModelUnavailable,
    ConnectionFailed,
    Inconclusive,
    Failed,
}
impl Status {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ready => "ready",
            Self::Unsupported => "unsupported",
            Self::UnsupportedParameter => "unsupported_parameter",
            Self::AuthenticationFailed => "authentication_failed",
            Self::ModelUnavailable => "model_unavailable",
            Self::ConnectionFailed => "connection_failed",
            Self::Inconclusive => "inconclusive",
            Self::Failed => "failed",
        }
    }
    pub fn message(self) -> &'static str {
        match self {
            Self::Ready => {
                "Basic compatibility checked: native isolated tools and a follow-up response completed. Workspace tools, integrations and reasoning effort settings were not checked."
            }
            Self::Unsupported => {
                "The endpoint did not accept the Responses protocol required by Codex."
            }
            Self::UnsupportedParameter => {
                "The endpoint rejected a parameter required by this native Codex request. Check this model's Responses compatibility and supported settings."
            }
            Self::AuthenticationFailed => "The endpoint rejected the provider API key.",
            Self::ModelUnavailable => "The endpoint did not accept this model ID.",
            Self::ConnectionFailed => {
                "The connection test could not reach the endpoint or timed out."
            }
            Self::Inconclusive => {
                "The model did not complete the isolated tool check and follow-up. Compatibility remains unverified."
            }
            Self::Failed => {
                "The native Codex connection test did not complete. Check the endpoint, model and provider access."
            }
        }
    }
}
pub fn classify_failure(value: &Value) -> Status {
    let text = value
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| value.to_string())
        .to_lowercase();
    let has = |values: &[&str]| values.iter().any(|marker| text.contains(marker));
    if has(&[
        "401",
        "403",
        "invalid_api_key",
        "unauthorized",
        "forbidden",
        "incorrect api key",
    ]) {
        Status::AuthenticationFailed
    } else if has(&[
        "model_not_found",
        "model not found",
        "unknown model",
        "model does not exist",
    ]) {
        Status::ModelUnavailable
    } else if has(&[
        "unsupported_parameter",
        "unsupported parameter",
        "unsupported_value",
        "unknown parameter",
        "unrecognized request argument",
        "unrecognized parameter",
    ]) || (has(&[
        "reasoning.effort",
        "reasoning effort",
        "reasoning_effort",
        "reasoning.summary",
        "reasoning summary",
        "reasoning_summary",
        "tool_choice",
        "tools[",
        "tools.",
        "tool type",
        "tool format",
        "custom tool",
        "freeform",
    ]) && has(&[
        "not supported",
        "unsupported",
        "invalid parameter",
        "invalid value",
        "unknown field",
    ])) {
        Status::UnsupportedParameter
    } else if has(&[
        "405",
        "unsupported protocol",
        "/responses is not supported",
        "cannot post /v1/responses",
    ]) {
        Status::Unsupported
    } else if has(&[
        "connection refused",
        "dns error",
        "failed to lookup address",
        "connection timed out",
        "request timed out",
        "connection failed:",
        "error sending request",
    ]) {
        Status::ConnectionFailed
    } else {
        Status::Failed
    }
}
pub(super) fn from_error(error: &super::Error) -> Status {
    if error.kind == super::ErrorKind::Timeout {
        Status::ConnectionFailed
    } else {
        classify_failure(error.upstream.as_ref().unwrap_or(&json!(error.message)))
    }
}
pub fn turn_overrides(model: &str, effort: &str, summary: &str) -> Value {
    let mut value = json!({"model":model,"summary":if summary=="auto"{"auto"}else{"none"},
        "collaborationMode":{"mode":"default","settings":{"model":model,"reasoning_effort":if effort.is_empty(){Value::Null}else{json!(effort)},"developer_instructions":null}}});
    if !effort.is_empty() {
        value["effort"] = json!(effort)
    }
    value
}
pub(super) fn truth(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::String(value) => !value.is_empty(),
        Value::Array(value) => !value.is_empty(),
        Value::Object(value) => !value.is_empty(),
        Value::Number(value) => value.as_f64().is_none_or(|value| value != 0.0),
    }
}
pub(super) fn trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}
