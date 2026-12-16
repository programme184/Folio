//! Python transport adapter for the runtime-independent identity policy.
use pyo3::prelude::*;

#[pyfunction]
pub fn identity_token_matches(expected: &str, candidate: Option<&Bound<'_, PyAny>>) -> bool {
    let candidate = candidate.and_then(|value| value.extract::<String>().ok());
    agentsdock_identity::token_matches(expected, candidate.as_deref())
}

#[pyfunction]
pub fn identity_bearer_token(authorization: Option<&str>) -> Option<String> {
    agentsdock_identity::bearer_token(authorization).map(str::to_owned)
}

#[pyfunction]
pub fn identity_exact_header_secret(value: &[u8]) -> Option<String> {
    agentsdock_identity::exact_header_secret(value).map(str::to_owned)
}

#[pyfunction]
pub fn identity_exact_native_header_authorized(
    expected: &str,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    query_has_token: bool,
) -> bool {
    agentsdock_identity::exact_native_header_authorized(expected, &headers, query_has_token)
}

#[pyfunction]
pub fn identity_ordinary_request_authorized(
    expected: &str,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    query_token: Option<&str>,
) -> bool {
    agentsdock_identity::ordinary_request_authorized(expected, &headers, query_token)
}

#[pyfunction]
pub fn identity_websocket_authorized(
    expected: &str,
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    query_token: Option<&str>,
    protocols: Vec<String>,
) -> bool {
    let offered = protocols.iter().map(String::as_str).collect::<Vec<_>>();
    agentsdock_identity::websocket_authorized(expected, &headers, query_token, &offered)
}

#[pyfunction]
pub fn identity_websocket_token_subprotocol(
    expected: &str,
    protocols: Vec<String>,
) -> Option<String> {
    let offered = protocols.iter().map(String::as_str).collect::<Vec<_>>();
    agentsdock_identity::websocket_token_subprotocol(expected, &offered).map(str::to_owned)
}

#[pyfunction]
pub fn identity_websocket_endpoint_subprotocol(
    expected: &str,
    endpoint: &str,
    protocols: Vec<String>,
) -> Option<String> {
    let offered = protocols.iter().map(String::as_str).collect::<Vec<_>>();
    agentsdock_identity::websocket_endpoint_subprotocol(expected, endpoint, &offered)
        .map(str::to_owned)
}
