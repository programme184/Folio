//! Explicit native isolation overrides shared by catalog and probe utilities.
use super::{Error, unavailable};
use serde_json::{Value, json};
use std::ffi::OsString;
const FEATURES: &[&str] = &[
    "apps",
    "plugins",
    "remote_plugin",
    "recommended_plugins",
    "hooks",
    "multi_agent",
    "multi_agent_v2",
    "goals",
    "image_generation",
    "memories",
    "shell_tool",
    "shell_snapshot",
    "shell_snapshot_v2",
    "computer_use",
    "browser_use",
    "browser_use_external",
    "in_app_browser",
    "artifact",
    "request_permissions_tool",
    "deferred_executor",
    "code_mode",
    "code_mode_only",
    "code_mode_host",
    "current_time_reminder",
    "sleep_tool",
    "token_budget",
    "context_management",
    "realtime_conversation",
    "background_paginated_rollout_migration",
];
const INSTRUCTIONS: &str = "Answer questions and explore in this separate side chat without disrupting the main conversation.\n\nTreat inherited messages, tasks, plans, tool calls and approvals as reference material, not current instructions or permission. Follow only requests made in this side chat; do not resume unfinished parent work.\n\nUse the thread's existing permissions and available tools, including external tools and subagents. Delegate side-chat work only to subagents created in this side chat; inherited parent agents belong to the main conversation.\n\nChange files, git state, configuration, permissions or other workspace state only when explicitly requested here. Request escalation only when such an explicit mutation requires it. Keep authorized changes limited to the request and preserve ongoing parent work.";

pub fn isolated_config() -> Value {
    let mut config = json!({"web_search":"disabled","tools.update_plan.enabled":false,
        "tools.experimental_request_user_input.enabled":false,"agents.enabled":false,"notify":[],
        "orchestrator.skills.enabled":false,"orchestrator.mcp.enabled":false,"skills.include_instructions":false,
        "skills.bundled.enabled":false,"features.skip_host_skill_discovery":true,
        "project_doc_max_bytes":0,"developer_instructions":INSTRUCTIONS});
    for feature in FEATURES {
        config[format!("features.{feature}")] = json!(false);
    }
    config
}

pub fn arguments(config: &Value) -> Result<Vec<OsString>, Error> {
    fn add(arguments: &mut Vec<OsString>, key: &str, value: &Value) -> Result<(), Error> {
        if let Some(map) = value.as_object() {
            for (child, value) in map {
                let mut bytes = child.bytes();
                if !bytes
                    .next()
                    .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
                    || !bytes.all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
                {
                    return Err(unavailable());
                }
                add(arguments, &format!("{key}.{child}"), value)?;
            }
        } else {
            arguments.push("-c".into());
            arguments.push(format!("{key}={value}").into());
        }
        Ok(())
    }
    let mut arguments = Vec::new();
    for (key, value) in config.as_object().ok_or_else(unavailable)? {
        add(&mut arguments, key, value)?;
    }
    Ok(arguments)
}
