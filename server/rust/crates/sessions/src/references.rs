//! Active and parked native identities; no SDK or filesystem effects.
use crate::scalar;
use serde_json::Value;
pub fn codex_ids(record: &Value, default_backend: &str) -> Vec<String> {
    let parked = scalar::or_string(&record["codex_thread_id"], "");
    let backend = scalar::or_string(&record["backend"], default_backend);
    let active = if scalar::trim(&backend).to_lowercase() == "codex" {
        scalar::or_string(&record["session_id"], "")
    } else {
        String::new()
    };
    let mut ids = Vec::with_capacity(2);
    for id in [&parked, &active] {
        let id = scalar::trim(id);
        if !id.is_empty() && !ids.iter().any(|current| current == id) {
            ids.push(id.to_owned());
        }
    }
    ids
}
pub fn codex(record: &Value, thread: &str, default_backend: &str) -> bool {
    // Empty is relevant only to legacy helper callers; durable ledgers reject
    // empty IDs before reaching application adoption/recovery.
    if thread.is_empty() {
        let parked = scalar::or_string(&record["codex_thread_id"], "");
        let backend = scalar::or_string(&record["backend"], default_backend);
        let active = if scalar::trim(&backend).to_lowercase() == "codex" {
            scalar::or_string(&record["session_id"], "")
        } else {
            String::new()
        };
        return scalar::trim(&parked).is_empty() || scalar::trim(&active).is_empty();
    }
    codex_ids(record, default_backend)
        .iter()
        .any(|id| id == thread)
}
pub fn committed_codex(record: &Value, thread: &str, default_backend: &str) -> bool {
    record.is_object()
        && !scalar::truth(&record["_fork_initializing"])
        && codex(record, thread, default_backend)
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn active_parked_and_staged_identities_follow_legacy_ownership() {
        assert!(committed_codex(
            &json!({"backend":"claude","codex_thread_id":" parked "}),
            "parked",
            "codex"
        ));
        assert!(!committed_codex(
            &json!({"backend":"claude","session_id":"parked"}),
            "parked",
            "codex"
        ));
        assert!(committed_codex(
            &json!({"backend":" CODEX ","session_id":" active "}),
            "active",
            "claude"
        ));
        assert!(committed_codex(&json!({"session_id":123}), "123", "codex"));
        assert!(committed_codex(
            &json!({"session_id":"old"}),
            "old",
            "codex"
        ));
        assert!(!committed_codex(
            &json!({"session_id":"old"}),
            "old",
            "claude"
        ));
        assert!(!committed_codex(
            &json!({"codex_thread_id":"staged","_fork_initializing":1}),
            "staged",
            "codex"
        ));
    }
}
