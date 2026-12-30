//! Desktop Codex controls. Local goal reads need no provider process.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_sessions::registry::Error;
use axum::{
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) fn exhausted(row: &Value) -> bool {
    let goal = &row["codex_goal"];
    goal.is_object()
        && row["codex_goal_time_budget_seconds"]
            .as_f64()
            .is_some_and(|limit| {
                limit > 0.
                    && (row["codex_goal_time_budget_exhausted"] == true
                        || goal["timeUsedSeconds"].as_f64().unwrap_or(0.) >= limit)
            })
}

pub(super) async fn session(state: &ServiceState, id: &str) -> Result<Arc<Value>, Error> {
    state
        .sessions
        .snapshot()
        .await?
        .records
        .get(id)
        .cloned()
        .ok_or_else(|| error(404, "session not found"))
}
pub(super) async fn goal(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    response(session(&state,&id).await.map(|row|json!({"enabled":true,"goal":row["codex_goal"],"time_budget_seconds":row["codex_goal_time_budget_seconds"],"time_budget_exhausted":exhausted(&row)})))
}

pub(super) async fn profiles(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    response(inspect(&state, &id).await)
}

async fn inspect(state: &ServiceState, id: &str) -> Result<Value, Error> {
    let unavailable = || error(503, "Codex app-server unavailable");
    let receipts = state.turn_receipts.as_ref().ok_or_else(unavailable)?;
    let _gate = receipts.lifecycle(id).await?;
    let row = session(state, id).await?;
    if row["backend"] != "codex" {
        return Err(error(409, "Codex controls require a Codex chat"));
    }
    if state.turn_control.is_active(id) {
        return Err(error(409, "wait for the active Codex turn to finish"));
    }
    let cwd = row["cwd"]
        .as_str()
        .filter(|s| std::path::Path::new(s).is_dir())
        .ok_or_else(|| error(400, "Working directory unavailable"))?;
    let manager = state.codex_manager.as_ref().ok_or_else(unavailable)?;
    let lease = manager
        .acquire(id, BorrowKind::Maintenance)
        .await
        .map_err(|_| unavailable())?;
    let runtime = lease.runtime().map_err(|_| unavailable())?;
    if let Some(profiles) = state.codex_observations.cached(lease.generation(), cwd) {
        return Ok(json!({"profiles":profiles}));
    }
    let profiles = runtime
        .list_permission_profiles(Some(cwd), None)
        .await
        .map_err(|_| error(502, "Codex permission profile lookup failed"))?;
    state
        .codex_observations
        .remember(lease.generation(), cwd, &profiles);
    Ok(json!({"profiles":profiles}))
}

#[test]
fn goal_budget_matches_persisted_and_observed_limits() {
    let mut row = json!({"codex_goal":{"timeUsedSeconds":1.5},"codex_goal_time_budget_seconds":2});
    assert!(!exhausted(&row));
    row["codex_goal_time_budget_seconds"] = json!(1.5);
    assert!(exhausted(&row));
    row["codex_goal"]["timeUsedSeconds"] = json!(false);
    assert!(!exhausted(&row));
    row["codex_goal_time_budget_exhausted"] = json!(true);
    assert!(exhausted(&row));
    for bad in [json!(true), json!(0), json!(-1), Value::Null] {
        row["codex_goal_time_budget_seconds"] = bad;
        assert!(!exhausted(&row));
    }
}

pub(super) enum Background {
    Inspect,
    List,
    Terminate(String),
    Clean,
}
pub(super) async fn list(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(background(&s, &id, Background::List).await)
}
pub(super) async fn terminate(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    let Some(pid) = body["process_id"]
        .as_str()
        .filter(|s| (1..=240).contains(&s.chars().count()) && !s.trim().is_empty())
    else {
        return response(Err(error(422, "Invalid process_id")));
    };
    if body["confirmed"] != true {
        return response(Err(error(
            400,
            "Stopping a background terminal requires explicit confirmed=true",
        )));
    }
    response(background(&s, &id, Background::Terminate(pid.into())).await)
}
pub(super) async fn clean(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    axum::Json(body): axum::Json<Value>,
) -> Response {
    if body["confirmed"] != true {
        return response(Err(error(
            400,
            "Stopping all background terminals requires explicit confirmed=true",
        )));
    }
    response(background(&s, &id, Background::Clean).await)
}

pub(super) async fn background(
    state: &ServiceState,
    id: &str,
    action: Background,
) -> Result<Value, Error> {
    let unavailable = || error(503, "Codex app-server unavailable");
    let gate = state
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(id)
        .await?;
    let row = session(state, id).await?;
    if row["backend"] != "codex" {
        return Err(error(409, "Codex controls require a Codex chat"));
    }
    let manager = state.codex_manager.as_ref().ok_or_else(unavailable)?;
    let parent = agentsdock_sessions::provider_settings::restoration_parent(&row, "codex")
        .ok_or_else(|| error(409, "Start the main conversation first"))?;
    let active = state.turn_control.is_active(id);
    let work=manager.start_owned(id,BorrowKind::Interactive,move|lease|async move{
        let _gate=gate;
        let runtime=lease.runtime()?;
        if !runtime.is_thread_loaded(&parent){
            if active || matches!(action,Background::Inspect){return Err(error(409,"Wait for the active Codex thread to load"))}
            let mut params=json!({"cwd":row["cwd"],"approvalPolicy":"never","sandbox":"read-only","deferGoalContinuation":true});
            if row["model"].is_string(){params["model"]=row["model"].clone()}
            runtime.resume_thread(&parent,params).await.map_err(|_|error(503,"Codex thread could not be resumed"))?;
        }
        let failed=|_|error(502,"Codex background terminal request failed");
        match action{
            Background::List|Background::Inspect=>match runtime.list_background_terminals(&parent,None).await{
                Ok(terminals)=>Ok(json!({"supported":true,"terminals":terminals})),
                Err(e) if matches!(e.upstream.as_ref().and_then(|v|v["code"].as_i64()),Some(-32600|-32601))=>Ok(json!({"supported":false,"terminals":[]})),
                Err(e)=>Err(failed(e))
            },
            Background::Terminate(process)=>{
                let stopped=runtime.terminate_background_terminal(&parent,&process).await.map_err(failed)?;
                Ok(json!({"terminated":stopped}))
            }
            Background::Clean=>{
                let mut targets=vec![parent.clone()];
                if row["_codex_provider_pending"].is_object(){
                    for child in runtime.list_descendant_threads(&parent,100).await.map_err(failed)?{
                        if let Some(t)=child["id"].as_str().filter(|v|!v.is_empty()) && child["status"]["type"]!="notLoaded" && !targets.iter().any(|s|s==t){
                           targets.push(t.into())
                        }
                    }
                }
                for t in targets{
                    if t==parent||!runtime.list_background_terminals(&t,None).await.map_err(failed)?.is_empty(){
                        runtime.clean_background_terminals(&t).await.map_err(failed)?;
                    }
                }
                Ok(json!({"cleaned":true}))
            }
        }
    }).await?;
    let result = work.wait().await?;
    if let Some(value) = result["supported"].as_bool() {
        state.codex_observations.background(value)
    }
    Ok(result)
}
