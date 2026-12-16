//! Native-ID-preserving generation preparation. No rollout/database rewriting,
//! thread creation, provider binding publication or credential persistence.
mod configuration;
mod normal;
mod startup;
#[cfg(test)]
mod tests;
use super::{Error, Resolved, Result, Selection};
use crate::codex::persistence::Binding;
use crate::codex::{Client, Config};
pub use normal::NativeSnapshot;
/// Constructed from a validated private selection; never caller JSON or an
/// asserted connectivity flag. Holds the key until native ephemeral login.
pub struct PreparedRoute {
    config: Config,
    expected: Expected,
    auth: Authentication,
    authority: Binding,
    identity: Option<[u8; 32]>,
    thread: Option<String>,
    provider: String,
    version: Option<String>,
}
impl std::fmt::Debug for PreparedRoute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedNativeRoute(<redacted>)")
    }
}
/// The configured live process has passed native configuration/account checks.
/// A separate application lifecycle proof is still required before resume.
pub struct StartedRoute {
    client: Client,
    evidence: RouteEvidence,
}
#[derive(Clone)]
pub struct RouteEvidence {
    authority: Binding,
    identity: Option<[u8; 32]>,
    thread: Option<String>,
    provider: String,
}
impl RouteEvidence {
    pub fn route_identity(&self) -> super::RouteIdentity {
        super::RouteIdentity(self.identity)
    }
    pub fn authority(&self) -> &Binding {
        &self.authority
    }
    pub fn thread(&self) -> Option<&str> {
        self.thread.as_deref()
    }
    pub fn provider(&self) -> &str {
        &self.provider
    }
    pub(super) fn matches(&self, selected: &Resolved) -> bool {
        selected.authority() == self.authority()
            && selected.selection().and_then(Selection::route_identity) == self.identity
    }
}
enum Expected {
    Builtin {
        base: String,
    },
    Custom {
        provider: String,
        base: String,
    },
    Normal {
        provider: String,
        definition: Option<serde_json::Value>,
    },
}
enum Authentication {
    ApiKey(String),
    Environment,
    Native,
}
impl StartedRoute {
    pub fn evidence(&self) -> &RouteEvidence {
        &self.evidence
    }
    pub fn client(&self) -> &Client {
        &self.client
    }
    pub fn into_client(self) -> Client {
        self.client
    }
    pub async fn close(&self) {
        self.client.close().await;
    }
}
impl Selection {
    /// Retain a thread's built-in OpenAI ID while using this exact custom
    /// Responses endpoint/key. Native account login is process-memory only.
    fn prepare_openai_route(&self, config: Config) -> Result<PreparedRoute> {
        Ok(PreparedRoute {
            config: configuration::custom_openai(
                config,
                &self.base_url,
                self.model.as_deref(),
                &self.key,
            )?,
            expected: Expected::Builtin {
                base: self.base_url.clone(),
            },
            auth: Authentication::ApiKey(self.key.clone()),
            authority: self.binding(),
            identity: self.route_identity(),
            thread: None,
            provider: "openai".into(),
            version: None,
        })
    }
}

impl Selection {
    pub(super) fn route_identity(&self) -> Option<[u8; 32]> {
        use sha2::{Digest, Sha256};
        Some(
            Sha256::digest(
                serde_json::to_vec(&serde_json::json!([
                    self.base_url,
                    self.key,
                    self.model,
                    self.credential
                ]))
                .expect("validated native route identity"),
            )
            .into(),
        )
    }
}
impl super::Store {
    /// Admission after publication requires the committed thread binding, not
    /// merely a still-valid credential. Read both under one directory guard.
    pub fn validate_bound_route(&self, evidence: &RouteEvidence) -> Result<()> {
        self.resolve_bound_route(evidence).map(|_| ())
    }
    pub fn resolve_bound_route(&self, evidence: &RouteEvidence) -> Result<Resolved> {
        let thread = evidence.thread().ok_or(super::unavailable())?;
        self.ledger.provider_store(|root| {
            let value = super::store::read(root, &crate::codex::persistence::binding_name(thread))?
                .ok_or(super::original_unavailable())?;
            let binding = Binding::parse(&value).map_err(|_| super::unavailable())?;
            let selected = super::store::resolve(root, binding)?;
            if !evidence.matches(&selected) {
                return Err(Error {
                    status: 409,
                    message: "The prepared native route does not own the committed thread binding.",
                });
            }
            Ok(selected)
        })
    }
    pub fn validate_route(&self, evidence: &RouteEvidence) -> Result<()> {
        let selected = self.for_binding(evidence.authority())?;
        if !evidence.matches(&selected) {
            return Err(Error {
                status: 409,
                message: "The prepared native route credentials changed.",
            });
        }
        Ok(())
    }
}
