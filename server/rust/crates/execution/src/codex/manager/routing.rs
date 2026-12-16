use super::*;
use agentsdock_providers::codex::persistence::Binding;
use serde_json::{Value, json};
pub(super) fn check(row: &Value, backend: &str) -> Result<()> {
    let selected = row["backend"]
        .as_str()
        .filter(|s| !s.is_empty())
        .unwrap_or(backend);
    if !selected.eq_ignore_ascii_case("codex") {
        return Err(error(400, "native manager requires a Codex session"));
    }
    if row["id"].as_str().is_none_or(|id| id.is_empty()) {
        return Err(error(409, "native session identity is invalid"));
    }
    Ok(())
}
pub(super) fn scope(row: &Value) -> Result<Binding> {
    if row["codex_provider"] == "custom" {
        if agentsdock_sessions::scalar::truth(&row["_codex_provider_removed"]) {
            return Err(error(409, "this native custom connection was removed"));
        }
        let scope=Binding::parse(&json!({"binding":row["codex_provider_binding"],"credential_id":row["codex_provider_revision"]}))
            .map_err(|_|error(409,"native session scope is invalid"))?;
        if scope == Binding::normal() {
            return Err(error(
                409,
                "native custom selection requires a pinned credential scope",
            ));
        }
        Ok(scope)
    } else {
        Ok(Binding::normal())
    }
}
pub(super) fn anchor(row: &Value) -> Value {
    json!([
        agentsdock_sessions::provider_settings::restoration_anchor(row),
        row["codex_provider"],
        row["codex_provider_revision"],
        row["codex_provider_binding"],
        row["_codex_provider_removed"]
    ])
}
pub(super) fn thread(row: &Value, backend: &str) -> Option<String> {
    agentsdock_sessions::provider_settings::restoration_parent(row, backend)
}
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Key {
    pub(super) identity: agentsdock_providers::codex::credentials::RouteIdentity,
    thread: Option<String>,
}
pub(super) fn key(
    identity: agentsdock_providers::codex::credentials::RouteIdentity,
    thread: Option<&str>,
) -> Key {
    Key {
        identity,
        thread: thread.map(str::to_owned),
    }
}
