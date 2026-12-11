//! Creation rules; filesystem, catalog/native-title observations and durable
//! application effects are separate ports. No provider or interpreter access.
use crate::{Error, Result, scalar};
use serde_json::{Value, json};

pub fn backend(request: &Value, default: &str) -> Result<String> {
    let backend = scalar::or_string(&request["backend"], default).to_lowercase();
    if !["claude", "codex", "cursor", "gemini", "opencode"].contains(&backend.as_str()) {
        return Err(Error::Rule(
            400,
            "backend must be one of ['claude', 'codex', 'cursor', 'gemini', 'opencode']",
        ));
    }
    if request["ask_only"] == true && backend != "codex" {
        return Err(Error::Rule(
            409,
            "Ask mode is available for Codex chats only",
        ));
    }
    Ok(backend)
}

pub fn runtime_source(
    request: &Value,
    backend: &str,
    defaults: &Value,
    parent: &Value,
    fork: bool,
) -> Result<Value> {
    let mut source = json!({"backend":backend});
    if !defaults.is_null() {
        for key in [
            "codex_provider",
            "codex_provider_binding",
            "codex_provider_revision",
            "provider_connection",
            "provider_connection_revision",
        ] {
            source[key] = defaults[key].clone();
        }
    }
    if fork && !parent.is_null() {
        if request["codex_provider"] == "custom" {
            for key in [
                "codex_provider",
                "codex_provider_binding",
                "codex_provider_revision",
            ] {
                source[key] = parent[key].clone();
            }
        }
        if request["provider_connection"] == "custom" {
            for key in ["provider_connection", "provider_connection_revision"] {
                source[key] = parent[key].clone();
            }
        }
    }
    if backend != "gemini"
        && request["provider_connection"] == "custom"
        && !fork
        && [
            "provider_session_id",
            "session_id",
            "claude_session_id",
            "opencode_session_id",
        ]
        .iter()
        .any(|k| scalar::truth(&request[*k]))
    {
        return Err(Error::Rule(
            409,
            "Import native conversations with their native login. Create a new chat for a custom API.",
        ));
    }
    Ok(source)
}

mod identities;
mod record;
pub use identities::identities;
pub use record::record;
pub struct Context<'a> {
    pub id: &'a str,
    pub now: &'a str,
    pub backend: &'a str,
    pub cwd: &'a str,
    pub runtime: &'a Value,
    pub defaults: &'a Value,
    pub parent_id: &'a Value,
    pub provider_title: &'a Value,
    pub fork: bool,
    pub importing: bool,
    pub agent_created: bool,
    pub max_prompt_chars: usize,
}
/// Prepared provider observations are owned so an admitted transaction survives
/// cancellation of its caller. Opaque SDK objects never enter this record.
pub struct Request {
    pub request: Value,
    pub id: String,
    pub now: String,
    pub default_backend: String,
    pub cwd: String,
    pub runtime: Value,
    pub defaults: Value,
    pub parent_id: Value,
    pub provider_title: Value,
    pub fork: bool,
    pub importing: bool,
    pub agent_created: bool,
    pub max_prompt_chars: usize,
}
impl Request {
    pub fn prepare(&self, peers: &[Value]) -> Result<Value> {
        let backend = backend(&self.request, &self.default_backend)?;
        let ids = identities(&self.request, &backend, self.importing)?;
        record(
            &self.request,
            &ids,
            peers,
            &Context {
                id: &self.id,
                now: &self.now,
                backend: &backend,
                cwd: &self.cwd,
                runtime: &self.runtime,
                defaults: &self.defaults,
                parent_id: &self.parent_id,
                provider_title: &self.provider_title,
                fork: self.fork,
                importing: self.importing,
                agent_created: self.agent_created,
                max_prompt_chars: self.max_prompt_chars,
            },
        )
    }
}
pub(super) fn pick(request: &Value, key: &str, fallback: Value) -> Value {
    if scalar::truth(&request[key]) {
        request[key].clone()
    } else {
        fallback
    }
}

#[cfg(test)]
pub(crate) mod tests;
