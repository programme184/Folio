//! Initial record projection with no inherited cross-chat authority.
use super::{Context, pick};
use crate::{Error, Result, ordering, policy, scalar};
use serde_json::{Value, json};
pub fn record(request: &Value, ids: &Value, peers: &[Value], c: &Context<'_>) -> Result<Value> {
    if c.id.is_empty() {
        return Err(Error::Invalid("Session must have an id"));
    }
    let active = &ids["active_provider_id"];
    let automatic = scalar::truth(&ids["automatic_title"]);
    let provider_title = scalar::truth(c.provider_title);
    let title = if provider_title {
        c.provider_title.clone()
    } else if scalar::truth(&request["title"]) {
        request["title"].clone()
    } else if scalar::truth(active) {
        ids["resume_placeholder"].clone()
    } else {
        json!("New chat")
    };
    let archived = scalar::truth(&request["archived"]);
    let pinned = scalar::truth(&request["pinned"]) && !archived;
    let gemini_history = c.backend == "gemini" && scalar::truth(&ids["provider_id"]);
    let opencode_history = c.backend == "opencode" && scalar::truth(&ids["opencode_session_id"]);
    let mut row = json!({
        "id":c.id,"title":title,"auto_title_enabled":request["auto_title_enabled"] != false,
        "_title_source":if provider_title {"provider"} else if automatic {"placeholder"} else {"manual"},
        "_title_auto_value":if automatic {title.clone()} else {Value::Null},
        "folder":pick(request,"folder",json!("General")),"cwd":c.cwd,"backend":c.backend,
        "ask_only":scalar::truth(&request["ask_only"]),
        "codex_provider":c.runtime["codex_provider"],"codex_provider_binding":c.runtime["codex_provider_binding"],
        "codex_provider_revision":c.runtime["codex_provider_revision"],"provider_connection":c.runtime["provider_connection"],
        "provider_connection_revision":c.runtime["provider_connection_revision"],"model":c.runtime["model"],"effort":c.runtime["effort"],
        "system_prompt":policy::system_prompt(&request["system_prompt"],c.max_prompt_chars)?,
        "session_id":active,"claude_session_id":ids["claude_session_id"],"codex_thread_id":ids["codex_thread_id"],
        "cursor_session_id":ids["cursor_session_id"],"opencode_session_id":ids["opencode_session_id"],
        "gemini_session_id":if c.backend == "gemini" {ids["provider_id"].clone()} else {Value::Null},
        "gemini_native_history":gemini_history,"gemini_session_cwd":if gemini_history {json!(c.cwd)} else {Value::Null},
        "opencode_session_cwd":if opencode_history {json!(c.cwd)} else {Value::Null},
        "backend_locked":scalar::truth(active),
        "provider_cross_chat_routes":[],"provider_cross_chat_route_audit":[],
        "claude_pending_interaction_count":0,"claude_needs_user_action":false,
        "parent_id":c.parent_id,"fork_from":null,
        "pinned":pinned,"pinned_at":if pinned {json!(c.now)} else {Value::Null},
        "archived":archived,"archived_at":if archived {json!(c.now)} else {Value::Null},
        "created_at":c.now,"updated_at":c.now
    });
    for key in [
        "claude_permission_mode",
        "cursor_permission_mode",
        "opencode_permission_mode",
        "codex_approval_policy",
        "codex_sandbox_mode",
        "codex_approvals_reviewer",
        "provider_jobs_access",
    ] {
        row[key] = pick(request, key, c.defaults[key].clone());
    }
    row["gemini_permission_mode"] = pick(request, "gemini_permission_mode", json!("default"));
    let profile = pick(
        request,
        "codex_permission_profile",
        c.defaults["codex_permission_profile"].clone(),
    );
    let text = if scalar::truth(&profile) {
        scalar::string(&profile)
    } else {
        String::new()
    };
    row["codex_permission_profile"] = if scalar::trim(&text).is_empty() {
        c.defaults["codex_permission_profile"].clone()
    } else {
        json!(scalar::trim(&text))
    };
    if !scalar::truth(active)
        && !scalar::truth(c.parent_id)
        && !c.agent_created
        && title == "New chat"
    {
        row["_empty_chat_cleanup"] = json!({"version":1,"dismissed_by":{}});
    }
    if !request["subagent_limit"].is_null() {
        row["subagent_limit"] = request["subagent_limit"].clone();
    }
    if c.fork || c.importing {
        row["_fork_initializing"] = json!(true);
    }
    if c.importing {
        row["_history_import_initializing"] = json!(true);
    }
    row["sort_order"] = json!(ordering::top_order(peers, &ordering::section(&row), None));
    Ok(row)
}
