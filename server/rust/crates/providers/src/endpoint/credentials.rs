use super::{Target, transport};
use std::time::Duration;
/// Non-serializable evidence, private identity, no public constructor. Checking
/// a key does not verify a model, tools, reasoning or SDK compatibility.
pub struct Report {
    status: Status,
    identity: String,
    codex: bool,
}
impl std::fmt::Debug for Report {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredentialReport(<redacted>)")
    }
}
impl Report {
    pub fn status(&self) -> Status {
        self.status
    }
    pub fn verifies_codex(&self, input: &crate::codex::credentials::NewSelection) -> bool {
        self.codex && self.status == Status::Verified && self.identity == input.catalog_key()
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Verified,
    AuthenticationFailed,
    RateLimited,
    ModelRequired,
    ConnectionFailed,
    InvalidResponse,
}
impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::AuthenticationFailed => "authentication_failed",
            Self::RateLimited => "rate_limited",
            Self::ModelRequired => "model_required",
            Self::ConnectionFailed => "connection_failed",
            Self::InvalidResponse => "invalid_response",
        }
    }
}
pub(super) async fn run(client: &reqwest::Client, target: &Target) -> Report {
    let status = tokio::time::timeout(Duration::from_secs(20), send(client, target))
        .await
        .unwrap_or(Status::ConnectionFailed);
    Report {
        status,
        identity: target.identity(),
        codex: target.is_codex(),
    }
}
async fn send(client: &reqwest::Client, target: &Target) -> Status {
    let Ok(headers) = target.headers(true) else {
        return Status::ConnectionFailed;
    };
    let Ok(response) = client.get(target.url(true)).headers(headers).send().await else {
        return Status::ConnectionFailed;
    };
    match response.status().as_u16() {
        200 => {}
        401 | 403 => return Status::AuthenticationFailed,
        429 => return Status::RateLimited,
        404 | 405 => return Status::ModelRequired,
        _ => return Status::ConnectionFailed,
    }
    let mut budget = 2 * 1024 * 1024;
    let payload = match transport::body(response, &mut budget).await {
        Ok(payload) => payload,
        Err(transport::BodyError::Invalid) => return Status::InvalidResponse,
        Err(transport::BodyError::Network) => return Status::ConnectionFailed,
    };
    let data = &payload["data"];
    if target.router(true) {
        return if data.is_object() && data["label"].is_string() {
            Status::Verified
        } else {
            Status::InvalidResponse
        };
    }
    if !data.as_array().is_some_and(|items| {
        items
            .iter()
            .all(|item| item.is_object() && item["id"].is_string())
    }) {
        return Status::InvalidResponse;
    }
    // No previous authenticated/default headers or cookie store on this client.
    let Ok(headers) = target.headers(false) else {
        return Status::ConnectionFailed;
    };
    match client.get(target.url(true)).headers(headers).send().await {
        Ok(public) if [401, 403].contains(&public.status().as_u16()) => Status::Verified,
        Ok(_) => Status::ModelRequired,
        Err(_) => Status::ConnectionFailed,
    }
}
