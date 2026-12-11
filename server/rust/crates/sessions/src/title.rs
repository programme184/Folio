//! Title ownership CAS. A manual rename always wins; legacy wording never
//! grants auto-title ownership. No title-generation request is made here.
use crate::{Mutation, identity, scalar};
use serde_json::{Value, json};
pub struct Context<'a> {
    pub default_backend: &'a str,
    pub auto_titles_enabled: bool,
    pub shutting_down: bool,
    pub deleting: bool,
    pub now: &'a str,
}
pub fn accepts(session: &Value) -> bool {
    matches!(
        session["_title_source"].as_str(),
        Some("placeholder" | "prompt" | "provider" | "generated")
    ) && session["_title_auto_value"] == session["title"]
        && !scalar::truth(&session["_fork_initializing"])
        && !scalar::truth(&session["_history_import_initializing"])
}
pub fn runtime_key(session: &Value, default_backend: &str) -> Value {
    json!([
        scalar::or_string(&session["backend"], default_backend),
        identity::provider_id(session, default_backend),
        session["model"],
        if session["codex_provider"] == "custom" {
            "custom"
        } else {
            "default"
        },
        session["codex_provider_revision"],
        if scalar::truth(&session["provider_connection"]) {
            session["provider_connection"].clone()
        } else {
            json!("default")
        },
        session["provider_connection_revision"]
    ])
}
pub fn seed(text: &str, gemini: bool) -> String {
    if !gemini {
        return text.chars().take(1600).collect();
    }
    let chars: Vec<_> = text.chars().collect();
    if chars.len() <= 1600 {
        return text.into();
    }
    chars[..780].iter().collect::<String>()
        + "\n[excerpt omitted]\n"
        + &chars[chars.len() - 800..].iter().collect::<String>()
}
pub fn adopt(session: &Value, request: &Value, context: &Context<'_>) -> Option<Mutation> {
    let source = request["source"].as_str()?;
    let title = request["title"].as_str()?;
    if !matches!(source, "prompt" | "provider" | "generated")
        || title.is_empty()
        || (source == "prompt" && title == "New chat")
        || !accepts(session)
        || context.deleting
    {
        return None;
    }
    if source == "prompt" && session["_title_source"] != "placeholder" {
        return None;
    }
    if matches!(source, "provider" | "generated")
        && (!scalar::truth(&request["provider_id"])
            || scalar::or_string(&session["backend"], context.default_backend)
                != request["backend"]
            || *identity::provider_id(session, context.default_backend) != request["provider_id"])
    {
        return None;
    }
    if !request["expected_title"].is_null() && session["title"] != request["expected_title"] {
        return None;
    }
    if source == "generated" {
        let eligible = context.auto_titles_enabled
            && !context.shutting_down
            && (matches!(session["backend"].as_str(), Some("codex" | "cursor"))
                || (session["backend"] == "gemini" && session["provider_connection"] == "custom"))
            && session["auto_title_enabled"] != false
            && !scalar::truth(&session["archived"])
            && !scalar::truth(&session["parent_id"])
            && !scalar::truth(&session["fork_from"])
            && matches!(
                session["_title_source"].as_str(),
                Some("placeholder" | "prompt")
            );
        if !eligible || runtime_key(session, context.default_backend) != request["expected_runtime"]
        {
            return None;
        }
    }
    if session["title"] == title && session["_title_source"] == source {
        return None;
    }
    let mut m = Mutation::default();
    m.set.insert("title".into(), json!(title));
    m.set.insert("_title_source".into(), json!(source));
    m.set.insert("_title_auto_value".into(), json!(title));
    m.set.insert("updated_at".into(), json!(context.now));
    if source == "prompt" {
        if let Some(text) = request["prompt_seed"].as_str() {
            m.set.insert(
                "_title_seed".into(),
                json!(seed(text, session["backend"] == "gemini")),
            );
        }
    } else {
        m.remove.push("_title_seed");
    }
    Some(m)
}
