use crate::codex::{Error, ErrorKind, credentials::NewSelection};
use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Responses,
    ChatCompletions,
    Anthropic,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Authentication {
    Bearer,
    ApiKey,
}
/// Validated explicit credentials. No environment/account discovery, Serialize
/// or key-bearing Debug. Gemini/Cursor use their own native API adapters.
pub struct Target {
    pub(super) base: String,
    pub(super) model: Option<String>,
    key: String,
    pub(super) protocol: Protocol,
    auth: Authentication,
}
impl std::fmt::Debug for Target {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EndpointTarget(<redacted>)")
    }
}
impl Target {
    pub(super) fn reflects_key(&self, value: &str) -> bool {
        value.contains(&self.key)
    }
    pub(super) fn identity(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(self.base.as_bytes());
        hash.update([0]);
        hash.update(self.key.as_bytes());
        format!("{:x}", hash.finalize())
    }
    pub(super) fn is_codex(&self) -> bool {
        self.protocol == Protocol::Responses && self.auth == Authentication::Bearer
    }
    pub fn new(
        selected: NewSelection,
        protocol: Protocol,
        auth: Authentication,
    ) -> Result<Self, Error> {
        if auth == Authentication::ApiKey && protocol != Protocol::Anthropic {
            return Err(Error::local(
                ErrorKind::Protocol,
                "this endpoint protocol requires bearer authentication",
            ));
        }
        let (base, model, key) = selected.into_endpoint_parts();
        Ok(Self {
            base,
            model,
            key,
            protocol,
            auth,
        })
    }
    pub(super) fn router(&self, credentials: bool) -> bool {
        let Some(rest) = self.base.strip_prefix("https://") else {
            return false;
        };
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        (authority == "openrouter.ai" || (!credentials && authority == "eu.openrouter.ai"))
            && ["api", "api/v1"].contains(&path)
    }
    pub(super) fn url(&self, credentials: bool) -> String {
        if self.router(credentials) {
            if credentials {
                return "https://openrouter.ai/api/v1/key".into();
            }
            return format!("{}/v1/models/user", self.base.trim_end_matches("/v1"));
        }
        let suffix = if self.protocol == Protocol::Anthropic && !self.base.ends_with("/v1") {
            "/v1/models"
        } else {
            "/models"
        };
        format!("{}{suffix}", self.base)
    }
    pub(super) fn headers(&self, authenticated: bool) -> Result<HeaderMap, ()> {
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert("anthropic-version", HeaderValue::from_static("2023-06-01"));
        if authenticated {
            let (name, value) = if self.auth == Authentication::ApiKey {
                ("x-api-key", self.key.clone())
            } else {
                (AUTHORIZATION.as_str(), format!("Bearer {}", self.key))
            };
            let mut value = HeaderValue::from_str(&value).map_err(|_| ())?;
            value.set_sensitive(true);
            headers.insert(
                reqwest::header::HeaderName::from_bytes(name.as_bytes()).map_err(|_| ())?,
                value,
            );
        }
        Ok(headers)
    }
}
