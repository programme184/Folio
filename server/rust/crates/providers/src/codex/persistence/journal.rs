//! Roll-forward effects: a created SDK object already exists, so recovery
//! completes its binding before publishing an abandoned-fork reference.
use super::{Binding, id, ids, update};
use serde_json::{Value, json};
use std::io;
pub const NAME: &str = "provider-fork-transaction.json";
pub struct Intent {
    pub action: String,
    pub id: String,
    pub before_binding: Option<Value>,
    pub after_binding: Option<Value>,
    pub before: Option<Value>,
    pub after: Value,
}
impl Intent {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        serde_json::to_vec(&json!({"version":1,"action":self.action,"thread_id":self.id,"binding_before":self.before_binding,"binding_after":self.after_binding,"ledger_before":self.before,"ledger_after":self.after})).map_err(io::Error::other)
    }
    pub fn parse(bytes: &[u8]) -> io::Result<Self> {
        let bad = || io::Error::other("invalid native provider fork recovery record");
        let value =
            agentsdock_contracts::json::parse(std::str::from_utf8(bytes).map_err(|_| bad())?)
                .map_err(|_| bad())?;
        let keys = [
            "version",
            "action",
            "thread_id",
            "binding_before",
            "binding_after",
            "ledger_before",
            "ledger_after",
        ];
        if value
            .as_object()
            .is_none_or(|m| m.len() != keys.len() || keys.iter().any(|key| !m.contains_key(*key)))
            || value["version"] != 1
        {
            return Err(bad());
        }
        let action = value["action"]
            .as_str()
            .filter(|action| matches!(*action, "prepare" | "resolve"))
            .ok_or_else(bad)?
            .to_owned();
        let thread = value["thread_id"].as_str().ok_or_else(bad)?.to_owned();
        id(&thread)?;
        let before_binding = value
            .get("binding_before")
            .filter(|v| !v.is_null())
            .cloned();
        let after_binding = value.get("binding_after").filter(|v| !v.is_null()).cloned();
        for binding in [&before_binding, &after_binding].into_iter().flatten() {
            Binding::parse(binding)?;
        }
        if action == "prepare"
            && (before_binding.is_some()
                || after_binding.as_ref().is_none_or(|v| {
                    Binding::parse(v).map_or(true, |binding| binding.record() != *v)
                }))
            || action == "resolve" && before_binding != after_binding
        {
            return Err(bad());
        }
        let before = value.get("ledger_before").filter(|v| !v.is_null()).cloned();
        let after = value["ledger_after"].clone();
        if let Some(before) = &before {
            ids(before)?;
        }
        ids(&after)?;
        if update(before.as_ref(), &thread, action == "prepare")? != after {
            return Err(bad());
        }
        Ok(Self {
            action,
            id: thread,
            before_binding,
            after_binding,
            before,
            after,
        })
    }
}
