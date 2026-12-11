//! Permission vocabularies and bounded session input normalization, reusable by
//! creation and update. Active provider permission capture remains per turn.
use crate::{Error, Result, scalar};
use serde_json::{Value, json};
pub const FIELDS: [&str; 8] = [
    "gemini_permission_mode",
    "claude_permission_mode",
    "codex_approval_policy",
    "codex_sandbox_mode",
    "codex_approvals_reviewer",
    "provider_jobs_access",
    "cursor_permission_mode",
    "opencode_permission_mode",
];
pub fn allowed(key: &str) -> &'static [&'static str] {
    match key {
        "gemini_permission_mode" => &["default", "autoEdit", "yolo", "plan"],
        "claude_permission_mode" => &[
            "default",
            "acceptEdits",
            "plan",
            "bypassPermissions",
            "dontAsk",
            "auto",
        ],
        "codex_approval_policy" => &["never", "on-request", "untrusted"],
        "codex_sandbox_mode" => &["read-only", "workspace-write", "danger-full-access"],
        "codex_approvals_reviewer" => &["user", "auto_review", "guardian_subagent"],
        "provider_jobs_access" => &["full", "read_only", "blocked"],
        "cursor_permission_mode" | "opencode_permission_mode" => {
            &["default", "full_access", "plan"]
        }
        _ => &[],
    }
}
pub fn catalog() -> Value {
    Value::Object(
        FIELDS
            .into_iter()
            .map(|key| (key.into(), json!(allowed(key))))
            .collect(),
    )
}
pub fn permission(key: &str, value: &Value, default: &str) -> Result<Value> {
    let text = scalar::or_string(value, default);
    let value = scalar::trim(&text);
    let allowed = allowed(key);
    if !allowed.contains(&value) {
        let mut values = allowed.to_vec();
        values.sort();
        return Err(Error::Message(
            400,
            format!(
                "{key} must be one of [{}]",
                values
                    .into_iter()
                    .map(|v| format!("'{v}'"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ));
    }
    Ok(json!(value))
}
pub fn profile(value: &Value) -> Result<Value> {
    let text = scalar::or_string(value, "");
    let value = scalar::trim(&text);
    if value.chars().count() > 240 {
        return Err(Error::Rule(
            400,
            "codex_permission_profile must be at most 240 characters",
        ));
    }
    Ok(if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    })
}
pub fn system_prompt(value: &Value, max_chars: usize) -> Result<Value> {
    let text = scalar::or_string(value, "");
    let value = scalar::trim(&text);
    if value.chars().count() > max_chars {
        return Err(Error::Message(
            400,
            format!("system prompt must be at most {max_chars} characters"),
        ));
    }
    Ok(if value.is_empty() {
        Value::Null
    } else {
        json!(value)
    })
}
pub fn subagent_limit(value: &Value, observation: &Value) -> Result<()> {
    if value.is_null() {
        return Ok(());
    }
    let positive = value.as_number().is_some_and(|n| {
        !n.to_string().contains(['.', 'e', 'E'])
            && scalar::integer(value).is_ok_and(|n| n > 0.into())
    });
    if !positive {
        return Err(Error::Rule(
            422,
            "subagent_limit must be a positive whole number or null",
        ));
    }
    if observation["supported"] != true {
        return Err(Error::Message(
            409,
            observation["message"]
                .as_str()
                .ok_or(Error::Invalid("Missing subagent control observation"))?
                .into(),
        ));
    }
    Ok(())
}
