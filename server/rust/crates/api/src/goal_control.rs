//! Native thread goal controls. The manager owns both the RPC and durable
//! publication so losing an HTTP waiter cannot abandon an accepted mutation.
use crate::{
    ServiceState,
    codex_controls::{exhausted, session},
    session_creation,
    session_metadata::{error, response},
};
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_providers::codex::runtime::GoalPatch;
use agentsdock_sessions::{
    Mutation,
    registry::{Command, Result},
};
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;

mod runner;
pub(super) async fn put(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    response(change(s, &id, Some(body)).await)
}
pub(super) async fn clear(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(change(s, &id, None).await)
}

fn validate(body: &mut Value) -> Result<()> {
    if !body.is_object() {
        return Err(error(422, "expected a goal object"));
    }
    if !["status", "objective", "token_budget", "time_budget_seconds"]
        .iter()
        .any(|key| body.get(key).is_some())
    {
        return Err(error(400, "provide at least one goal field"));
    }
    for key in ["token_budget", "time_budget_seconds"] {
        if !body[key].is_null() && !body[key].as_i64().is_some_and(|v| v > 0) {
            return Err(error(422, "goal budget must be a positive integer or null"));
        }
    }
    if !body["status"].is_null()
        && !matches!(
            body["status"].as_str(),
            Some("active" | "paused" | "blocked" | "usageLimited" | "budgetLimited" | "complete")
        )
    {
        return Err(error(422, "invalid goal status"));
    }
    if !body["objective"].is_null() {
        let objective = body["objective"]
            .as_str()
            .filter(|s| s.chars().count() <= 4000 && !s.trim().is_empty())
            .ok_or_else(|| error(422, "invalid goal objective"))?;
        body["objective"] = json!(objective.trim());
    }
    Ok(())
}

fn snapshot(row: &Value, goal: Value, body: &Value) -> Value {
    if goal.is_null() {
        return json!({"goal":null,"time_budget_seconds":null,"time_budget_exhausted":false});
    }
    let old = &row["codex_goal_time_budget_seconds"];
    let limit = body.get("time_budget_seconds").unwrap_or(old);
    let keep =
        goal["objective"] == row["codex_goal"]["objective"] && limit.as_f64() <= old.as_f64();
    let candidate = json!({"codex_goal":goal,"codex_goal_time_budget_seconds":limit,
      "codex_goal_time_budget_exhausted":keep && row["codex_goal_time_budget_exhausted"]==true});
    json!({"goal":goal,"time_budget_seconds":limit,"time_budget_exhausted":exhausted(&candidate)})
}

async fn change(s: Arc<ServiceState>, id: &str, mut input: Option<Value>) -> Result<Value> {
    if let Some(body) = &mut input {
        validate(body)?
    }
    let unavailable = || error(503, "Codex app-server unavailable");
    let gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(id)
        .await?;
    let row = session(&s, id).await?;
    if row["backend"] != "codex" {
        return Err(error(409, "Codex controls require a Codex chat"));
    }
    if row["_codex_provider_pending"].is_object() || row["_codex_provider_removed"] == true {
        return Err(error(
            409,
            "Resolve the provider change before changing a goal",
        ));
    }
    let parent = agentsdock_sessions::provider_settings::restoration_parent(&row, "codex")
        .ok_or_else(|| error(409, "Start the main conversation first"))?;
    let manager = s.codex_manager.as_ref().ok_or_else(unavailable)?.clone();
    let busy = s.turn_control.is_active(id);
    let (accepted, reply) = tokio::sync::oneshot::channel();
    let work = manager
        .start_owned(id, BorrowKind::Interactive, move |lease| async move {
            execute(s, lease, gate, row, parent, busy, input, accepted).await
        })
        .await?;
    let waiting = work.wait();
    tokio::pin!(waiting);
    tokio::select! {
        biased;
        result=reply=>match result{Ok(v)=>Ok(v),Err(_)=>waiting.await},
        result=&mut waiting=>result
    }
}

async fn execute(
    s: Arc<ServiceState>,
    lease: agentsdock_execution::codex::manager::Lease,
    gate: impl Send,
    row: Arc<Value>,
    parent: String,
    busy: bool,
    input: Option<Value>,
    accepted: tokio::sync::oneshot::Sender<Value>,
) -> Result<Value> {
    let _gate = gate;
    let rt = lease.runtime()?;
    if !rt.is_thread_loaded(&parent) {
        if busy {
            return Err(error(409, "Wait for the active Codex thread to load"));
        }
        let mut params = json!({"cwd":row["cwd"],"approvalPolicy":"never","sandbox":"read-only","deferGoalContinuation":true});
        if row["model"].is_string() {
            params["model"] = row["model"].clone()
        }
        rt.resume_thread(&parent, params)
            .await
            .map_err(|_| error(503, "Codex thread could not be resumed"))?;
    }
    let failed = |_: agentsdock_providers::codex::Error| error(502, "Codex goal request failed");
    let native = rt.get_goal(&parent).await.map_err(failed)?;
    let result = if let Some(body) = input {
        let before = native.unwrap_or(Value::Null);
        if body["status"] == "active" {
            if row["archived"] == true {
                return Err(error(409, "archived chats cannot resume goals"));
            }
            if (!body["objective"].is_string() || body["objective"] == before["objective"])
                && snapshot(&row, before.clone(), &body)["time_budget_exhausted"] == true
            {
                return Err(error(
                    409,
                    "Increase or clear the time limit before resuming the goal.",
                ));
            }
            if busy
                || !crate::turn_admission::row_is_supported(&row)
                || before["status"] == "active"
            {
                return Err(error(409, "Goal resume requires an idle supported chat"));
            }
            if before.is_null() && !body["objective"].is_string() {
                return Err(error(409, "Set an objective before resuming"));
            }
            return runner::resume(s, &lease, _gate, row, parent, body, accepted).await;
        }
        let mut patch = GoalPatch {
            objective: body.get("objective").cloned(),
            status: body.get("status").cloned(),
            token_budget: body.get("token_budget").cloned(),
        };
        if before.is_null() && !body["objective"].is_string() {
            return Err(error(
                409,
                "set an objective before configuring a time limit",
            ));
        }
        if before["status"] == "active" && body["status"].is_null() {
            return Err(error(409, "Pause the goal before editing it"));
        }
        let goal = if patch.objective.is_some()
            || patch.status.is_some()
            || patch.token_budget.is_some()
        {
            // New objectives may default to active in native clients.
            if body["status"].is_null() && body["objective"].is_string() {
                patch.status = Some(json!("paused"));
            }
            rt.set_goal(&parent, patch).await.map_err(failed)?
        } else {
            before
        };
        snapshot(&row, goal, &body)
    } else {
        if native.is_some() {
            rt.clear_goal(&parent).await.map_err(failed)?;
        }
        snapshot(&row, Value::Null, &Value::Null)
    };
    save(&s, lease.session(), &row, result).await
}

async fn save(s: &ServiceState, id: &str, row: &Value, result: Value) -> Result<Value> {
    let mut mutation = Mutation::default();
    for (field, key) in [
        ("codex_goal", "goal"),
        ("codex_goal_time_budget_seconds", "time_budget_seconds"),
        ("codex_goal_time_budget_exhausted", "time_budget_exhausted"),
    ] {
        mutation.set.insert(field.into(), result[key].clone());
    }
    mutation
        .set
        .insert("updated_at".into(), json!(session_creation::timestamp()?));
    s.sessions
        .transact(
            Command::Patch {
                id: id.into(),
                mutation,
            },
            None,
        )
        .await?;
    if result["goal"] != row["codex_goal"]
        || result["time_budget_seconds"] != row["codex_goal_time_budget_seconds"]
    {
        let mut event = json!({"type":"codex_goal_cleared","backend":"codex",
                "id":uuid::Uuid::new_v4().simple().to_string(),"ts":session_creation::timestamp()?});
        if result["goal"].is_object() {
            event["type"] = json!("codex_goal_updated");
            event["goal"] = result["goal"].clone();
            event["time_budget_seconds"] = result["time_budget_seconds"].clone();
            event["time_budget_owner"] = json!("AgentsDock");
        }
        crate::turn_queue::publish(s, id, event)
            .await
            .map_err(|_| {
                error(
                    503,
                    "Goal saved but the history event could not be written. Reload the chat.",
                )
            })?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sticky_exhaustion_requires_more_time_or_a_new_objective() {
        let goal = json!({"objective":"a","timeUsedSeconds":4});
        let row = json!({"codex_goal":goal,"codex_goal_time_budget_exhausted":true,"codex_goal_time_budget_seconds":10});
        for (budget, expected) in [
            (json!(10), true),
            (json!(11), false),
            (json!(null), false),
            (json!(3), true),
        ] {
            assert_eq!(
                snapshot(&row, goal.clone(), &json!({"time_budget_seconds":budget}))["time_budget_exhausted"],
                expected
            );
        }
        assert_eq!(
            snapshot(&row, json!({"objective":"b"}), &json!({}))["time_budget_exhausted"],
            false
        );
    }
    #[test]
    fn patch_keeps_omission_distinct_from_null() {
        let mut v = json!({"objective":" test ","time_budget_seconds":null});
        validate(&mut v).unwrap();
        assert_eq!(v, json!({"objective":"test","time_budget_seconds":null}));
        for mut bad in [
            json!({}),
            json!({"objective":" "}),
            json!({"status":"bad"}),
            json!({"token_budget":0}),
            json!({"time_budget_seconds":true}),
        ] {
            assert!(validate(&mut bad).is_err());
        }
    }
}
