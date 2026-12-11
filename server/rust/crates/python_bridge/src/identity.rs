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
