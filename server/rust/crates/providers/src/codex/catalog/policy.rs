use super::{Error, unavailable};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub fn models_without_reasoning_defaults(payload: &Value) -> Result<Value, Error> {
    let models = payload["models"]
        .as_array()
        .filter(|models| !models.is_empty() && models.len() <= 512)
        .ok_or_else(unavailable)?;
    let mut seen = BTreeSet::new();
    let mut corrected = Vec::with_capacity(models.len());
    for model in models {
        let mut row = model.as_object().cloned().ok_or_else(unavailable)?;
        let slug = row
            .get("slug")
            .and_then(Value::as_str)
            .ok_or_else(unavailable)?;
        let slug =
            slug.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c));
        if slug.is_empty()
            || slug.len() > 256
            || !slug.bytes().all(|c| (33..=126).contains(&c))
            || !seen.insert(slug.to_owned())
        {
            return Err(unavailable());
        }
        // Preserve native identity bytes, instructions, tools and unknown
        // fields. Validation normalizes only the duplicate-detection key.
        for (key, value) in [
            ("default_reasoning_level", Value::Null),
            ("default_reasoning_summary", json!("none")),
            ("supports_reasoning_summary_parameter", json!(true)),
            ("supports_experimental_context", json!(false)),
            ("multi_agent_reasoning_effort", Value::Null),
            ("use_responses_lite", json!(false)),
        ] {
            row.insert(key.into(), value);
        }
        corrected.push(Value::Object(row));
    }
    Ok(json!({"models":corrected}))
}

fn contains(value: &Value, text: &str) -> bool {
    match value {
        Value::String(value) => value.contains(text),
        Value::Array(values) => values.iter().any(|value| value.as_str() == Some(text)),
        Value::Object(values) => values.contains_key(text),
        _ => false,
    }
}

pub fn supports_native_side_chat(schema: &Value) -> bool {
    let fork = &schema["definitions"]["ThreadForkParams"]["properties"];
    contains(&fork["ephemeral"]["type"], "boolean")
        && [
            "excludeTurns",
            "runtimeWorkspaceRoots",
            "cwd",
            "developerInstructions",
            "config",
            "sandbox",
            "approvalPolicy",
            "permissions",
            "approvalsReviewer",
        ]
        .into_iter()
        .all(|key| fork.get(key).is_some())
}

pub fn supports_empty_turn_environments(schema: &Value) -> bool {
    let environment = &schema["definitions"]["TurnStartParams"]["properties"]["environments"];
    contains(&environment["type"], "array")
        && contains(&environment["description"], "disables environment access")
}
