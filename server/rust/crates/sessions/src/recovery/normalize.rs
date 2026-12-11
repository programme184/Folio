//! Pure startup projection. Coercion/presence observations are data ports so a
//! compatibility host can preserve its native scalar/equality/object semantics.
use crate::{Error, Result, identity, scalar};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Deserialize)]
pub struct Observation {
    pub backend: String,
    pub text: BTreeMap<String, String>,
    pub gemini_permission_missing: bool,
    pub cursor_identity_present: bool,
    pub null_defaults: Vec<String>,
    pub profile_missing: bool,
    pub goal_active: bool,
    pub terminal_marker_present: bool,
    pub provider_id: String,
    pub session_id: String,
}
pub struct Context<'a> {
    pub defaults: &'a Value,
    pub effort_aliases: &'a Value,
    pub efforts: &'a Value,
    pub now: &'a str,
}
pub struct Request {
    pub observation: Observation,
    pub defaults: Value,
    pub effort_aliases: Value,
    pub efforts: Value,
    pub now: String,
}
impl Request {
    pub fn plan(&self) -> Result<Plan> {
        plan(
            &self.observation,
            &Context {
                defaults: &self.defaults,
                effort_aliases: &self.effort_aliases,
                efforts: &self.efforts,
                now: &self.now,
            },
        )
    }
}
#[derive(Serialize)]
pub struct Assignment {
    pub key: &'static str,
    pub value: Value,
    pub force: bool,
}
#[derive(Default, Serialize)]
pub struct Plan {
    pub assignments: Vec<Assignment>,
    pub before_route_count: usize,
    pub remove_before: Vec<&'static str>,
    pub remove_after: Vec<&'static str>,
    pub pause_goal: bool,
    pub index: Option<(String, String)>,
    pub dropped_effort: bool,
}
impl Plan {
    /// Apply only the native record projection. Grant reconciliation and
    /// provider/file cleanup are separate application transactions.
    pub fn apply(&self, row: &mut Value) -> Result<bool> {
        if !row.is_object() || (self.pause_goal && !row["codex_goal"].is_object()) {
            return Err(Error::Invalid(
                "Restart projection no longer matches the record",
            ));
        }
        let mut changed = false;
        for (i, assignment) in self.assignments.iter().enumerate() {
            if i == self.before_route_count {
                changed = self.remove(row, &self.remove_before) || changed;
            }
            if assignment.key == "_codex_goal_reconciliation_required" && self.pause_goal {
                row["codex_goal"]["status"] = json!("paused");
            }
            let current = &row[assignment.key];
            // Python compares numeric 0 and False equal. These are the only
            // numeric constants in restart resets; preserve their exact old
            // stored representation when the host would not rewrite it.
            let equivalent = current == &assignment.value
                || match (&assignment.value, current) {
                    (Value::Bool(false), Value::Number(n)) => n.as_f64() == Some(0.0),
                    (Value::Number(n), Value::Bool(false)) => n.as_i64() == Some(0),
                    (Value::Number(n), Value::Number(m)) if n.as_i64() == Some(0) => {
                        m.as_f64() == Some(0.0)
                    }
                    _ => false,
                };
            if assignment.force || !equivalent {
                row[assignment.key] = assignment.value.clone();
                changed = true;
            }
        }
        if self.before_route_count == self.assignments.len() {
            changed = self.remove(row, &self.remove_before) || changed;
        }
        changed = self.remove(row, &self.remove_after) || changed;
        Ok(changed)
    }
    fn remove(&self, row: &mut Value, keys: &[&str]) -> bool {
        let map = row.as_object_mut().expect("validated restart object");
        let mut changed = false;
        for key in keys {
            changed = map.remove(*key).is_some() || changed;
        }
        changed
    }
}
fn assign(plan: &mut Plan, key: &'static str, value: Value, force: bool) {
    plan.assignments.push(Assignment { key, value, force });
}
pub fn plan(o: &Observation, c: &Context<'_>) -> Result<Plan> {
    let mut plan = Plan::default();
    let backend = scalar::trim(&o.backend).to_lowercase();
    let text = |key: &str| {
        o.text
            .get(key)
            .map(String::as_str)
            .ok_or(Error::Invalid("Missing restart scalar observation"))
    };
    if o.gemini_permission_missing {
        assign(&mut plan, "gemini_permission_mode", json!("default"), true);
    }
    for key in [
        "claude_permission_mode",
        "cursor_permission_mode",
        "opencode_permission_mode",
    ] {
        let value = scalar::trim(text(key)?);
        let valid = crate::policy::allowed(key).contains(&value);
        assign(
            &mut plan,
            key,
            if valid {
                json!(value)
            } else {
                c.defaults[key].clone()
            },
            false,
        );
    }
    if backend == "cursor" && o.cursor_identity_present {
        let value = identity::bounded_provider_identifier(text("cursor_identity")?);
        let valid = value.is_some();
        for key in ["cursor_session_id", "session_id"] {
            assign(
                &mut plan,
                key,
                if let Some(value) = value {
                    json!(value)
                } else {
                    Value::Null
                },
                false,
            );
        }
        if !valid {
            plan.remove_before
                .extend(["cursor_instruction_hash", "cursor_instruction_version"]);
        }
    }
    let jobs = scalar::trim(text("provider_jobs_access")?).to_lowercase();
    assign(
        &mut plan,
        "provider_jobs_access",
        if ["full", "read_only", "blocked"].contains(&jobs.as_str()) {
            json!(jobs)
        } else {
            c.defaults["provider_jobs_access"].clone()
        },
        false,
    );
    plan.before_route_count = plan.assignments.len();
    for key in [
        "codex_approval_policy",
        "codex_sandbox_mode",
        "codex_approvals_reviewer",
    ] {
        if o.null_defaults.iter().any(|v| v == key) {
            assign(&mut plan, key, c.defaults[key].clone(), true);
        }
    }
    if o.profile_missing {
        assign(
            &mut plan,
            "codex_permission_profile",
            c.defaults["codex_permission_profile"].clone(),
            true,
        );
    }
    let effort = scalar::trim(text("effort")?).to_lowercase();
    let effort = if effort.is_empty() || backend == "gemini" {
        Value::Null
    } else if backend == "codex" {
        let normalized = c
            .effort_aliases
            .get(&effort)
            .and_then(Value::as_str)
            .unwrap_or(&effort);
        if c.efforts
            .as_array()
            .is_some_and(|v| v.iter().any(|v| v == normalized))
        {
            json!(normalized)
        } else {
            plan.dropped_effort = true;
            Value::Null
        }
    } else {
        json!(effort)
    };
    assign(&mut plan, "effort", effort, false);
    if backend == "claude" {
        assign(
            &mut plan,
            "claude_pending_interaction_count",
            json!(0),
            false,
        );
        assign(&mut plan, "claude_needs_user_action", json!(false), false);
    }
    if backend == "codex" {
        if !o.provider_id.is_empty() {
            plan.index = Some((o.provider_id.clone(), o.session_id.clone()));
        }
        assign(
            &mut plan,
            "codex_thread_status",
            json!({"type":"notLoaded"}),
            false,
        );
        assign(
            &mut plan,
            "codex_pending_interaction_count",
            json!(0),
            false,
        );
        assign(&mut plan, "codex_needs_user_action", json!(false), false);
        if o.goal_active {
            plan.pause_goal = true;
            assign(
                &mut plan,
                "_codex_goal_reconciliation_required",
                json!({
                "thread_id":if o.provider_id.is_empty() {Value::Null} else {json!(o.provider_id)},
                "recorded_at":c.now,"reason":"AgentsServer restarted without a live run owner."}),
                true,
            );
        }
        if o.terminal_marker_present {
            plan.remove_after.push("_codex_token_usage_terminal");
        }
    }
    Ok(plan)
}
