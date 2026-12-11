//! Provider identities and creation-only automatic title recognition.
use super::pick;
use crate::{Error, Result, scalar};
use serde_json::{Value, json};
pub fn identities(request: &Value, backend: &str, importing: bool) -> Result<Value> {
    if !["claude", "codex", "cursor", "gemini", "opencode"].contains(&backend) {
        return Err(Error::Invalid("Unknown creation backend"));
    }
    let provider = pick(
        request,
        "provider_session_id",
        request["session_id"].clone(),
    );
    let mut result = json!({"provider_id": provider});
    for (owner, key) in [
        ("claude", "claude_session_id"),
        ("codex", "codex_thread_id"),
        ("cursor", "cursor_session_id"),
        ("opencode", "opencode_session_id"),
    ] {
        let mut value = pick(
            request,
            key,
            if backend == owner {
                provider.clone()
            } else {
                Value::Null
            },
        );
        if matches!(owner, "cursor" | "opencode") && scalar::truth(&value) {
            let text = scalar::string(&value);
            let text = scalar::trim(&text);
            let valid = !text.is_empty()
                && text.len() <= 256
                && text.as_bytes()[0].is_ascii_alphanumeric()
                && text
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b));
            if !valid {
                return Err(Error::Message(
                    400,
                    format!("{key} must be a bounded local provider identifier"),
                ));
            }
            value = json!(text);
        }
        result[key] = value;
    }
    let active = match backend {
        "claude" => &result["claude_session_id"],
        "codex" => &result["codex_thread_id"],
        "cursor" => &result["cursor_session_id"],
        "gemini" => &provider,
        _ => &result["opencode_session_id"],
    }
    .clone();
    let name = format!("{}{}", backend[..1].to_uppercase(), &backend[1..]);
    let placeholder = format!(
        "Resumed {name} {}",
        scalar::string(&active).chars().take(8).collect::<String>()
    );
    let automatic = !scalar::truth(&request["title"])
        || (!importing
            && (request["title"] == "New chat"
                || (scalar::truth(&active) && request["title"] == placeholder)));
    result["active_provider_id"] = active;
    result["resume_placeholder"] = json!(placeholder);
    result["automatic_title"] = json!(automatic);
    Ok(result)
}
