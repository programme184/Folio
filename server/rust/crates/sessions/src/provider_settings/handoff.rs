use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Observations under the session lifecycle boundary. Task ownership, the
/// ignored caller and live descendant discovery remain application concerns.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Activity {
    pub turn_tasks: bool,
    pub active_turn: bool,
    pub maintenance: bool,
    pub side_question: bool,
    pub live_subagents: bool,
}

/// Keep the native writer attached through all forms of in-flight work.
/// The first reason is user-visible; preserve the existing precedence.
pub fn pending_reason(row: &Value, activity: &Activity) -> Option<&'static str> {
    [
        (activity.turn_tasks, "turn_tasks"),
        (activity.active_turn, "active_turn"),
        (activity.maintenance, "maintenance"),
        (row["codex_goal"]["status"] == "active", "active_goal"),
        (activity.side_question, "side_question"),
        (activity.live_subagents, "live_subagents"),
    ]
    .into_iter()
    .find_map(|(blocked, reason)| blocked.then_some(reason))
}
