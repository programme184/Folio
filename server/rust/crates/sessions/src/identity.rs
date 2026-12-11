//! Provider identity and the first-turn backend fence.
use crate::{Error, Mutation, Result, scalar};
use serde_json::{Value, json};
/// Shared bounded local-provider identifier contract for creation and restart.
pub fn bounded_provider_identifier(text: &str) -> Option<&str> {
    let text = scalar::trim(text);
    (!text.is_empty()
        && text.len() <= 256
        && text.as_bytes()[0].is_ascii_alphanumeric()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)))
    .then_some(text)
}
pub fn provider_id<'a>(session: &'a Value, default_backend: &str) -> &'a Value {
    let backend = scalar::or_string(&session["backend"], default_backend).to_lowercase();
    let key = match backend.as_str() {
        "claude" => "claude_session_id",
        "codex" => "codex_thread_id",
        "cursor" => "cursor_session_id",
        "opencode" => "opencode_session_id",
        "gemini" => "gemini_session_id",
        _ => "session_id",
    };
    if scalar::truth(&session[key]) {
        &session[key]
    } else {
        &session["session_id"]
    }
}
pub fn backend_locked_with<E>(
    locked: bool,
    mut identity: impl FnMut(&str) -> std::result::Result<String, E>,
) -> std::result::Result<bool, E> {
    if locked {
        return Ok(true);
    }
    for key in [
        "session_id",
        "claude_session_id",
        "codex_thread_id",
        "cursor_session_id",
        "opencode_session_id",
    ] {
        if !scalar::trim(&identity(key)?).is_empty() {
            return Ok(true);
        }
    }
    Ok(false)
}
pub fn backend_locked(session: &Value) -> bool {
    backend_locked_with(scalar::truth(&session["backend_locked"]), |key| {
        Ok::<_, std::convert::Infallible>(scalar::or_string(&session[key], ""))
    })
    .expect("infallible value access")
}
pub fn mark_backend_started(
    session: &Value,
    backend: &str,
    default_backend: &str,
    now: &str,
) -> Result<Mutation> {
    let expected = scalar::trim(if backend.is_empty() {
        default_backend
    } else {
        backend
    })
    .to_lowercase();
    let current =
        scalar::trim(&scalar::or_string(&session["backend"], default_backend)).to_lowercase();
    if current != expected {
        return Err(Error::Rule(
            409,
            "the chat backend changed before the turn could be accepted; retry the message",
        ));
    }
    let mut mutation = Mutation::default();
    if !scalar::truth(&session["backend_locked"]) {
        mutation.set.insert("backend_locked".into(), json!(true));
        mutation.set.insert("updated_at".into(), json!(now));
    }
    Ok(mutation)
}
