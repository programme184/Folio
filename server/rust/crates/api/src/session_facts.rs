//! Facts that can be proven from an untouched, unbound provider placeholder.
//! Any runtime-dependent row stays unavailable until its owner has a fact port.
use serde_json::{Value, json};
mod events;
pub(crate) use events::public_event;

pub async fn for_row(
    connection: Option<&agentsdock_execution::codex::Connections>,
    row: &Value,
    evidence: Option<bool>,
    summary: bool,
) -> Option<Value> {
    if row["_native_import"] == 1
        && evidence == Some(true)
        && matches!(
            row["latest_event_type"].as_str(),
            Some("turn_finished" | "history_imported")
        )
    {
        return imported(row);
    }
    if row["codex_provider"] != "custom"
        && !row["_codex_provider_pending"].is_object()
        && row["_codex_provider_removed"] != true
    {
        return pristine_summary(row, evidence);
    }
    let mut facts = provider_base(row, evidence)?;
    let provider = connection?
        .provider_facts(row.clone(), summary)
        .await
        .ok()?;
    for key in [
        "codex_provider_choice",
        "codex_provider_control",
        "codex_provider_catalog",
    ] {
        if let Some(value) = provider.get(key) {
            facts[key] = value.clone();
        }
    }
    Some(facts)
}

pub async fn for_state(
    state: &super::ServiceState,
    row: &Value,
    evidence: Option<bool>,
    summary: bool,
) -> Option<Value> {
    for_row(state.codex_connections.as_ref(), row, evidence, summary).await
}

fn provider_base(row: &Value, evidence: Option<bool>) -> Option<Value> {
    if row["backend"] != "codex" {
        return None;
    }
    let mut base = row.clone();
    base["codex_provider"] = json!("default");
    for key in [
        "codex_provider_binding",
        "_codex_provider_binding",
        "codex_provider_revision",
        "_codex_provider_pending",
        "_codex_provider_pending_reason",
        "_codex_provider_removed",
    ] {
        base.as_object_mut()?.remove(key);
    }
    pristine_summary(&base, evidence)
}

pub fn pristine_summary(row: &Value, event_file: Option<bool>) -> Option<Value> {
    let map = row.as_object()?;
    let backend = row["backend"].as_str()?;
    if !["codex", "claude", "cursor", "opencode", "gemini"].contains(&backend)
        || row["id"].as_str().is_none_or(str::is_empty)
        || row["sort_order"].is_null()
        || !matches!(row["codex_provider"].as_str(), None | Some("default"))
        || !matches!(row["provider_connection"].as_str(), None | Some("default"))
    {
        return None;
    }
    // No source history, pending handoff, provider process or alert can be
    // inferred from the registry. Admit only records without those claims.
    for key in [
        "session_id",
        "codex_thread_id",
        "claude_session_id",
        "cursor_session_id",
        "opencode_session_id",
        "gemini_session_id",
        "_codex_provider_pending",
        "_codex_provider_removed",
        "_codex_subagent_limit_applied",
        "_emergency_alerts",
        "codex_goal",
        "_codex_provider_binding",
        "codex_provider_revision",
        "provider_connection_revision",
        "claude_goal",
        "gemini_native_history",
        "_codex_provider_pending_reason",
        "parent_id",
        "fork_from",
        "latest_agent_event_at",
        "latest_agent_event_type",
        "unread_notification_level",
        "latest_notification_level",
        "_fork_initializing",
        "_history_import_initializing",
    ] {
        if map
            .get(key)
            .is_some_and(|value| !value.is_null() && *value != false)
        {
            return None;
        }
    }
    // Fresh user-created placeholders carry this dismissal capability even
    // before any client has dismissed them. A stored dismissal needs its
    // revision check, so leave that case unavailable.
    if !row["_empty_chat_cleanup"].is_null()
        && !super::placeholder::valid(&row["_empty_chat_cleanup"])
    {
        return None;
    }
    if map
        .get("latest_non_job_agent_event_seq")
        .is_some_and(|value| value != 0 && !value.is_null())
    {
        return None;
    }
    for key in ["latest_agent_event_seq", "last_read_agent_event_seq"] {
        if !row[key].is_null()
            && row[key]
                .as_u64()
                .is_none_or(|seq| seq > row["latest_event_seq"].as_u64().unwrap_or(0))
        {
            return None;
        }
    }
    let has_creation_event = row["latest_event_seq"].as_u64().is_some_and(|seq| seq >= 1)
        && matches!(
            row["latest_event_type"].as_str(),
            Some("session_created" | "backend_changed")
        )
        && event_file == Some(true);
    let no_event = (row["latest_event_seq"].is_null() || row["latest_event_seq"] == 0)
        && event_file == Some(false);
    if !has_creation_event && !no_event {
        return None;
    }
    if has_creation_event {
        if row["_non_job_agent_event_checkpoint_seq"] != 0
            && row["_non_job_agent_event_checkpoint_seq"] != 1
            && !row["_non_job_agent_event_checkpoint_seq"].is_null()
        {
            return None;
        }
    } else if !row["latest_event_type"].is_null()
        || !row["latest_event_at"].is_null()
        || !row["_non_job_agent_event_checkpoint_seq"].is_null()
            && row["_non_job_agent_event_checkpoint_seq"] != 0
        || !row["_non_job_agent_event_journal"].is_null()
    {
        return None;
    }
    if !row["codex_thread_status"].is_null()
        && row["codex_thread_status"] != json!({"type":"notLoaded"})
    {
        return None;
    }
    for key in [
        "backend_locked",
        "memory_forked",
        "memory_seed_used",
        "codex_needs_user_action",
        "claude_needs_user_action",
    ] {
        if row[key] == true {
            return None;
        }
    }
    for key in [
        "codex_pending_interaction_count",
        "claude_pending_interaction_count",
    ] {
        if map
            .get(key)
            .is_some_and(|value| value != 0 && !value.is_null())
        {
            return None;
        }
    }
    baseline(row, backend)
}

/// A freshly imported, closed transcript has no active runtime. Require the
/// native identity and its backend-specific binding to agree.
pub(super) fn imported(row: &Value) -> Option<Value> {
    let backend = row["backend"].as_str()?;
    let field = match backend {
        "codex" => "codex_thread_id",
        "claude" => "claude_session_id",
        "gemini" => "gemini_session_id",
        "cursor" => "cursor_session_id",
        _ => return None,
    };
    if !row["session_id"].is_string()
        || row[field] != row["session_id"]
        || row["codex_provider"] != "default"
        || row["provider_connection"] != "default"
        || row["backend_locked"] != true
    {
        return None;
    }
    baseline(row, backend)
}
fn baseline(row: &Value, backend: &str) -> Option<Value> {
    let mut facts = json!({
        "unread_recovery_pending":false,
        "maintenance":{},
        "subagent_control":{"supported":true,"scope":"chat","mode":"native_concurrent",
            "applies_to":"automatically_when_idle","reason":null,
            "message":"Saved changes apply automatically when this chat and its subagents are idle. Current work continues with its existing limit.",
            "requested_limit":row["subagent_limit"],"effective_limit":null,"application_state":"next_start"},
        "provider_jobs_access":row.get("provider_jobs_access").filter(|v| !v.is_null()).cloned().unwrap_or(json!("full")),
        "claude_stop_fence_pending":false,
        "codex_goal_time_budget_exhausted":super::codex_controls::exhausted(row),
        "codex_provider_choice":"default",
        "codex_provider_control":{
            "pending":false,"pending_reason":null,
            "requested_provider":"default","active_provider":"default",
            "requested_model":row["model"],"requested_effort":row["effort"],
            "requested_catalog":null,"requested_base_url":null,"active_base_url":null
        },
        "emergency_alert":null,"emergency_count":0
    });
    if backend != "codex" {
        facts.as_object_mut()?.remove("codex_provider_control");
        facts["subagent_control"] = if backend == "claude" {
            // No native Claude diagnostics owner has supplied version evidence.
            // Never infer this capability from a Codex installation or tests.
            json!({"supported":false,"scope":"chat","mode":"native_concurrent",
                "applies_to":"next_idle_provider_start","reason":"claude_version_unknown",
                "message":"Per-chat subagent limits require a detected Claude Code version of 2.1.217 or newer. Refresh provider status after updating Claude."})
        } else {
            json!({"supported":false,"scope":"chat","mode":"native_concurrent",
                "applies_to":"new_or_reloaded_threads","reason":"unsupported_backend",
                "message":"This provider does not support a per-chat subagent limit."})
        };
    }
    Some(facts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_undismissed_placeholder_and_rejects_runtime_evidence() {
        let row = json!({"id":"chat","backend":"codex","title":"New chat",
            "sort_order":1000,"_empty_chat_cleanup":{"version":1,"dismissed_by":{}}});
        assert!(pristine_summary(&row, Some(false)).is_some());
        let mut dismissed = row.clone();
        dismissed["_empty_chat_cleanup"]["dismissed_by"] = json!({"client":"revision"});
        assert!(pristine_summary(&dismissed, Some(false)).is_none());
        let mut with_event = row.clone();
        with_event["latest_event_seq"] = json!(1);
        assert!(pristine_summary(&with_event, Some(false)).is_none());
        with_event["latest_event_type"] = json!("session_created");
        assert!(pristine_summary(&with_event, Some(true)).is_some());
        let mut with_thread = row;
        with_thread["codex_thread_id"] = json!("native-thread");
        assert!(pristine_summary(&with_thread, Some(false)).is_none());
    }
}
