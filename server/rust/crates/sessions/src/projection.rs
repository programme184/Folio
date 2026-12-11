//! Wire projection whitelist: private authorization/runtime fields never leak.
//! Runtime observations are explicit data ports, not callbacks into a provider.
use crate::{Error, Result, identity, scalar};
use serde_json::{Map, Value, json};
pub const DETAIL_FIELDS: &[&str] = &[
    "auto_title_enabled",
    "system_prompt",
    "session_id",
    "claude_session_id",
    "codex_thread_id",
    "cursor_session_id",
    "opencode_session_id",
    "gemini_session_id",
    "claude_permission_mode",
    "cursor_permission_mode",
    "opencode_permission_mode",
    "gemini_permission_mode",
    "gemini_permission_modes",
    "codex_approval_policy",
    "codex_sandbox_mode",
    "codex_permission_profile",
    "codex_approvals_reviewer",
    "provider_jobs_access",
    "codex_goal",
    "codex_goal_time_budget_seconds",
];
pub const BASE_FIELDS: &[&str] = &[
    "id",
    "title",
    "folder",
    "cwd",
    "backend",
    "ask_only",
    "model",
    "effort",
    "codex_provider",
    "codex_thread_status",
    "codex_pending_interaction_count",
    "codex_needs_user_action",
    "claude_pending_interaction_count",
    "claude_needs_user_action",
    "parent_id",
    "fork_from",
    "memory_forked",
    "memory_seed_used",
    "pinned",
    "pinned_at",
    "archived",
    "archived_at",
    "sort_order",
    "created_at",
    "updated_at",
    "latest_event_seq",
    "latest_event_at",
    "latest_event_type",
    "latest_agent_event_seq",
    "latest_agent_event_at",
    "latest_agent_event_type",
    "last_read_agent_event_seq",
    "last_read_agent_event_at",
    "manual_unread",
];

use std::collections::BTreeSet;
#[derive(Clone)]
pub enum Source {
    Session(&'static str),
    SessionOrDefault(&'static str, &'static str),
    Fact(&'static str),
    Goal(&'static str),
    Control(&'static str),
    Constant(Value),
}
#[derive(Clone)]
pub struct Field {
    pub name: &'static str,
    pub source: Source,
}
pub struct Plan {
    pub fields: Vec<Field>,
    pub maps: Vec<(&'static str, Vec<Field>)>,
}
/// Only field presence and compact observations enter the planner. Large prompts
/// and arbitrary integer objects can be transferred by reference by an adapter.
pub struct Metadata {
    pub present: BTreeSet<String>,
    pub ask_only: bool,
    pub unread_recovery_pending: bool,
    pub maintenance_present: bool,
    pub subagent_positive: bool,
    pub control_supported: bool,
    pub control_applies_to: String,
    pub control_application_state: bool,
    pub control_requested: bool,
    pub backend_locked: bool,
    pub new_chat_title: bool,
    pub facts_present: BTreeSet<String>,
    pub emergency_present: bool,
}
fn field(name: &'static str, source: Source) -> Field {
    Field { name, source }
}
pub fn plan(meta: &Metadata, summary: bool) -> Plan {
    let has = |k: &str| meta.present.contains(k);
    let mut fields: Vec<_> = BASE_FIELDS
        .iter()
        .chain(if summary {
            [].as_slice()
        } else {
            DETAIL_FIELDS
        })
        .map(|k| field(k, Source::Session(k)))
        .collect();
    let mut maps = vec![];
    if summary && !meta.ask_only {
        fields.retain(|f| f.name != "ask_only");
    }
    let counter = "latest_non_job_agent_event_seq";
    if !summary
        || meta.unread_recovery_pending
        || has(counter)
        || has("_non_job_agent_event_checkpoint_seq")
    {
        fields.push(field(
            counter,
            if !meta.unread_recovery_pending && has("_non_job_agent_event_checkpoint_seq") {
                Source::Session(counter)
            } else {
                Source::Constant(Value::Null)
            },
        ));
    }
    for k in [
        "unread_notification_level",
        "unread_notification_seq",
        "latest_notification_level",
        "latest_notification_message",
    ] {
        if !summary || has(k) {
            fields.push(field(k, Source::Session(k)));
        }
    }
    if summary && has("latest_notification_level") {
        for k in ["unread_notification_level", "unread_notification_seq"] {
            if !has(k) {
                fields.push(field(k, Source::Constant(Value::Null)));
            }
        }
    }
    if !summary || meta.maintenance_present {
        maps.push((
            "history_maintenance",
            ["status", "reason", "retry_at"]
                .into_iter()
                .map(|k| field(k, Source::Fact(k)))
                .collect(),
        ));
    }
    if !summary || has("subagent_limit") {
        fields.push(field(
            "subagent_limit",
            if meta.subagent_positive {
                Source::Session("subagent_limit")
            } else {
                Source::Constant(Value::Null)
            },
        ));
    }
    if summary {
        let mut controls = vec![field("supported", Source::Control("supported"))];
        if !["new_or_reloaded_threads", "automatically_when_idle"]
            .contains(&meta.control_applies_to.as_str())
        {
            controls.push(field("applies_to", Source::Control("applies_to")));
        }
        if meta.control_application_state
            && (has("subagent_limit")
                || meta.control_requested
                || has("_codex_subagent_limit_applied"))
        {
            for k in [
                "applies_to",
                "application_state",
                "requested_limit",
                "effective_limit",
            ] {
                controls.push(field(k, Source::Control(k)));
            }
        }
        if !meta.control_supported {
            for k in ["reason", "message"] {
                controls.push(field(k, Source::Control(k)));
            }
        }
        maps.push(("subagent_limit_control", controls));
    } else {
        fields.push(field(
            "subagent_limit_control",
            Source::Fact("subagent_control"),
        ));
    }
    fields.push(field(
        "backend_locked",
        Source::Constant(json!(meta.backend_locked)),
    ));
    if meta.new_chat_title && !meta.backend_locked {
        fields.push(field(
            "empty_chat_cleanup",
            Source::Constant(json!("client-v1")),
        ));
    }
    if let Some(f) = fields.iter_mut().find(|f| f.name == "codex_provider") {
        f.source = Source::Fact("codex_provider_choice");
    }
    if summary && has("codex_goal") {
        fields.push(field("codex_goal_status", Source::Goal("status")));
        fields.push(field("codex_goal_updated_at", Source::Goal("updatedAt")));
    }
    if !summary || has("provider_connection") {
        fields.push(field(
            "provider_connection",
            Source::SessionOrDefault("provider_connection", "default"),
        ));
    }
    for k in [
        "provider_connection_catalog",
        "codex_provider_control",
        "codex_provider_catalog",
    ] {
        if meta.facts_present.contains(k) {
            fields.push(field(k, Source::Fact(k)));
        }
    }
    if !summary || meta.emergency_present {
        fields.push(field("emergency_alert", Source::Fact("emergency_alert")));
        fields.push(field(
            "unacknowledged_emergency_count",
            Source::Fact("emergency_count"),
        ));
    }
    if !summary {
        for k in [
            "provider_jobs_access",
            "claude_stop_fence_pending",
            "codex_goal_time_budget_exhausted",
        ] {
            if let Some(f) = fields.iter_mut().find(|f| f.name == k) {
                f.source = Source::Fact(k);
            } else {
                fields.push(field(k, Source::Fact(k)));
            }
        }
    }
    Plan { fields, maps }
}
fn positive(v: &Value) -> bool {
    matches!(v,Value::Number(n) if {let s=n.to_string();!s.contains(['.','e','E','-'])&&s.chars().any(|c|c!='0')})
}
fn metadata(session: &Value, facts: &Value) -> Result<Metadata> {
    let raw = session
        .as_object()
        .ok_or(Error::Invalid("Session must be an object"))?;
    let facts_map = facts
        .as_object()
        .ok_or(Error::Invalid("Session facts must be an object"))?;
    let control = &facts["subagent_control"];
    if !control.is_object() {
        return Err(Error::Invalid("Actual subagent control facts required"));
    }
    let metadata = Metadata {
        present: raw.keys().cloned().collect(),
        ask_only: session["ask_only"] == true,
        unread_recovery_pending: scalar::truth(&facts["unread_recovery_pending"]),
        maintenance_present: scalar::truth(&facts["maintenance"]),
        subagent_positive: positive(&session["subagent_limit"]),
        control_supported: scalar::truth(&control["supported"]),
        control_applies_to: control["applies_to"].as_str().unwrap_or("").into(),
        control_application_state: control
            .as_object()
            .is_some_and(|v| v.contains_key("application_state")),
        control_requested: !control["requested_limit"].is_null(),
        backend_locked: identity::backend_locked(session),
        new_chat_title: session["title"] == "New chat",
        facts_present: facts_map.keys().cloned().collect(),
        emergency_present: !facts["emergency_alert"].is_null(),
    };
    Ok(metadata)
}
pub fn public_session(session: &Value, facts: &Value, summary: bool) -> Result<Value> {
    let metadata = metadata(session, facts)?;
    let plan = plan(&metadata, summary);
    let resolve = |source: &Source, maintenance: bool| match source {
        Source::Session(k) => session[*k].clone(),
        Source::SessionOrDefault(k, fallback) => {
            if scalar::truth(&session[*k]) {
                session[*k].clone()
            } else {
                json!(fallback)
            }
        }
        Source::Goal(k) => session["codex_goal"][*k].clone(),
        Source::Control(k) => facts["subagent_control"][*k].clone(),
        Source::Fact(k) => {
            if maintenance {
                facts["maintenance"][*k].clone()
            } else {
                facts[*k].clone()
            }
        }
        Source::Constant(v) => v.clone(),
    };
    let mut out = Map::new();
    for f in plan.fields {
        out.insert(f.name.into(), resolve(&f.source, false));
    }
    for (name, fields) in plan.maps {
        let mut map = Map::new();
        for f in fields {
            map.insert(
                f.name.into(),
                resolve(&f.source, name == "history_maintenance"),
            );
        }
        out.insert(name.into(), Value::Object(map));
    }
    Ok(Value::Object(out))
}

/// Borrowed HTTP serializer. Large strings/cursors stay in the source registry;
/// constructing a response never clones prompts or provider catalogs.
pub struct WireSession<'a> {
    session: &'a Value,
    facts: &'a Value,
    plan: Plan,
}
pub fn wire<'a>(session: &'a Value, facts: &'a Value, summary: bool) -> Result<WireSession<'a>> {
    Ok(WireSession {
        session,
        facts,
        plan: plan(&metadata(session, facts)?, summary),
    })
}
enum Resolved<'a> {
    Json(&'a Value),
    Text(&'a str),
}
impl serde::Serialize for Resolved<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        match self {
            Self::Json(v) => v.serialize(serializer),
            Self::Text(v) => serializer.serialize_str(v),
        }
    }
}
fn borrowed<'a>(
    source: &'a Source,
    session: &'a Value,
    facts: &'a Value,
    maintenance: bool,
) -> Resolved<'a> {
    match source {
        Source::Session(k) => Resolved::Json(&session[*k]),
        Source::SessionOrDefault(k, default) => {
            if scalar::truth(&session[*k]) {
                Resolved::Json(&session[*k])
            } else {
                Resolved::Text(default)
            }
        }
        Source::Goal(k) => Resolved::Json(&session["codex_goal"][*k]),
        Source::Control(k) => Resolved::Json(&facts["subagent_control"][*k]),
        Source::Fact(k) => Resolved::Json(if maintenance {
            &facts["maintenance"][*k]
        } else {
            &facts[*k]
        }),
        Source::Constant(v) => Resolved::Json(v),
    }
}
struct WireMap<'a> {
    session: &'a Value,
    facts: &'a Value,
    fields: &'a [Field],
    maintenance: bool,
}
impl serde::Serialize for WireMap<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map = serializer.serialize_map(Some(self.fields.len()))?;
        for f in self.fields {
            map.serialize_entry(
                f.name,
                &borrowed(&f.source, self.session, self.facts, self.maintenance),
            )?;
        }
        map.end()
    }
}
impl serde::Serialize for WireSession<'_> {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        let mut map =
            serializer.serialize_map(Some(self.plan.fields.len() + self.plan.maps.len()))?;
        for f in &self.plan.fields {
            map.serialize_entry(
                f.name,
                &borrowed(&f.source, self.session, self.facts, false),
            )?;
        }
        for (name, fields) in &self.plan.maps {
            map.serialize_entry(
                name,
                &WireMap {
                    session: self.session,
                    facts: self.facts,
                    fields,
                    maintenance: *name == "history_maintenance",
                },
            )?;
        }
        map.end()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn borrowed_wire_preserves_projection_and_has_unique_keys() {
        let session = json!({"id":"wire","backend":"codex","system_prompt":"sensitive".repeat(20000),"provider_jobs_access":"blocked","_private_authority":"never expose"});
        let facts = json!({"subagent_control":{"supported":true,"applies_to":"automatically_when_idle"},"codex_provider_choice":"default","emergency_alert":null,"emergency_count":0,"provider_jobs_access":"full","maintenance":{}});
        for summary in [false, true] {
            let wire = wire(&session, &facts, summary).unwrap();
            let text = serde_json::to_string(&wire).unwrap();
            let actual: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(actual, public_session(&session, &facts, summary).unwrap());
            assert!(!text.contains("never expose"));
            assert_eq!(text.matches("\"codex_provider\":").count(), 1);
            if !summary {
                assert_eq!(text.matches("\"provider_jobs_access\":").count(), 1);
            }
        }
    }
}
