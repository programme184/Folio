//! Persisted native goals: omission, null and arbitrary integer budgets remain
//! distinct. No AgentsDock goal scheduler or user-visible event is synthesized.
use super::super::{Error, ErrorKind};
use super::{Runtime, protocol};
use serde_json::{Value, json};
const STATUSES: &[&str] = &[
    "active",
    "paused",
    "blocked",
    "usageLimited",
    "budgetLimited",
    "complete",
];
#[derive(Default)]
pub struct GoalPatch {
    pub objective: Option<Value>,
    pub status: Option<Value>,
    pub token_budget: Option<Value>,
}
pub(super) fn goal(value: Value, thread: &str) -> Result<Value, Error> {
    if !value.is_object()
        || value["threadId"] != thread
        || !value["objective"].is_string()
        || value["objective"] == ""
        || !value["status"]
            .as_str()
            .is_some_and(|status| STATUSES.contains(&status))
        || ["createdAt", "updatedAt", "tokensUsed", "timeUsedSeconds"]
            .iter()
            .any(|key| !protocol::integer(&value[*key]))
        || !value["tokenBudget"].is_null() && !protocol::integer(&value["tokenBudget"])
    {
        return Err(protocol::bad("native goal response is invalid"));
    }
    Ok(value)
}
impl Runtime {
    pub(super) fn goal_params(&self, thread: &str, patch: GoalPatch) -> Result<Value, Error> {
        protocol::nonempty(thread)?;
        self.claim_thread(thread)?;
        let mut params = json!({"threadId":thread});
        if let Some(objective) = patch.objective {
            if !objective.is_null() {
                let text = objective.as_str().ok_or_else(|| {
                    Error::local(
                        ErrorKind::Protocol,
                        "native goal objective must be a string or null",
                    )
                })?;
                protocol::nonempty(text)?;
                if text.chars().count() > 4000 {
                    return Err(Error::local(
                        ErrorKind::Protocol,
                        "native goal objective exceeds 4000 characters",
                    ));
                }
            }
            params["objective"] = objective;
        }
        if let Some(status) = patch.status {
            if !status.is_null() && !status.as_str().is_some_and(|s| STATUSES.contains(&s)) {
                return Err(Error::local(
                    ErrorKind::Protocol,
                    "invalid native goal status",
                ));
            }
            params["status"] = status;
        }
        if let Some(budget) = patch.token_budget {
            if !budget.is_null() && !protocol::integer(&budget) {
                return Err(Error::local(
                    ErrorKind::Protocol,
                    "native goal budget must be an integer or null",
                ));
            }
            params["tokenBudget"] = budget;
        }
        Ok(params)
    }
    pub async fn set_goal(&self, thread: &str, patch: GoalPatch) -> Result<Value, Error> {
        let params = self.goal_params(thread, patch)?;
        let result = protocol::object(
            self.request("thread/goal/set", params, None, None, None)
                .await?
                .value,
        )?;
        goal(result["goal"].clone(), thread)
    }
    pub async fn get_goal(&self, thread: &str) -> Result<Option<Value>, Error> {
        protocol::nonempty(thread)?;
        self.claim_thread(thread)?;
        let result = protocol::object(
            self.request(
                "thread/goal/get",
                json!({"threadId":thread}),
                None,
                None,
                None,
            )
            .await?
            .value,
        )?;
        if result["goal"].is_null() {
            Ok(None)
        } else {
            goal(result["goal"].clone(), thread).map(Some)
        }
    }
    pub async fn clear_goal(&self, thread: &str) -> Result<bool, Error> {
        protocol::nonempty(thread)?;
        self.claim_thread(thread)?;
        let result = protocol::object(
            self.request(
                "thread/goal/clear",
                json!({"threadId":thread}),
                None,
                None,
                None,
            )
            .await?
            .value,
        )?;
        result["cleared"]
            .as_bool()
            .ok_or_else(|| protocol::bad("native goal clear response is invalid"))
    }
}
