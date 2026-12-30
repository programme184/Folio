//! Inline Codex reviews share the native operation reservation and journal.
use crate::{
    ServiceState, compaction,
    session_creation::timestamp,
    session_metadata::{error, response},
    turn_queue,
};
use agentsdock_chat::delivery::Journal;
use agentsdock_execution::codex::{manager::Lease, output::Projector};
use agentsdock_sessions::registry::Result;
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    sync::{oneshot, watch},
    time::Duration,
};

pub(super) async fn post(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(input): Json<Value>,
) -> Response {
    response(match target(&input) {
        Ok(target) => compaction::start(s, &id, compaction::Operation::Review(target)).await,
        Err(e) => Err(e),
    })
}
fn target(input: &Value) -> Result<Value> {
    let t = &input["target"];
    if !t.is_object() {
        return Err(error(422, "Expected a review target"));
    }
    match input.get("delivery").map(Value::as_str) {
        None | Some(Some("inline")) => {}
        Some(Some("detached")) => {
            return Err(error(
                501,
                "Detached review requires a mapped child chat; use inline review for now",
            ));
        }
        _ => return Err(error(422, "Unknown review delivery")),
    }
    let field = |k: &str| {
        t[k].as_str()
            .is_some_and(|v| !v.trim().is_empty() && !v.contains('\0'))
    };
    let valid = match t["type"].as_str() {
        Some("uncommittedChanges") => true,
        Some("commit") => field("sha") && (t["title"].is_null() || t["title"].is_string()),
        Some("baseBranch") => field("branch"),
        Some("custom") => field("instructions"),
        _ => false,
    };
    if !valid || serde_json::to_vec(t).map_or(true, |b| b.len() > 32000) {
        return Err(error(400, "Invalid review target"));
    }
    Ok(t.clone())
}

fn unavailable() -> agentsdock_sessions::registry::Error {
    error(503, "Inline review interrupted")
}

pub(super) async fn execute(
    s: &ServiceState,
    lease: &Lease,
    thread: &str,
    run: &str,
    row: &Value,
    target: Value,
    gate: impl Send,
    send: oneshot::Sender<Value>,
    journal: &Journal,
    stop: watch::Receiver<bool>,
    shutdown: watch::Receiver<bool>,
) -> Result<bool> {
    let id = lease.session();
    let mut observe = compaction::observe(s, id, run, row);
    let turn = lease
        .runtime()?
        .review_inline(thread, target.clone())
        .await
        .map_err(|e| {
            if e.upstream.as_ref().is_some_and(|v| v["code"] == -32601) {
                error(501, "Codex CLI does not support inline review")
            } else {
                error(502, "Codex could not start inline review")
            }
        })?;
    let turn_id = turn.snapshot().map_err(|_| unavailable())?.initial_turn_id;
    let envelope = |kind: &str| -> Result<Value> {
        Ok(
            json!({"type":kind,"backend":"codex","purpose":"codex_review","provider_thread_id":thread,
            "id":uuid::Uuid::new_v4().simple().to_string(),"ts":timestamp()?,"turn_id":turn_id,
            "provider_turn_id":turn_id,"operation_id":run,"run_id":run}),
        )
    };
    let mut started = envelope("codex_review_started")?;
    started["delivery"] = json!("inline");
    started["target"] = target;
    started["message"] = json!("Codex started an inline code review.");
    if let Err(e) = turn_queue::publish(s, id, started).await {
        let _ = turn.interrupt().await;
        turn.close();
        return Err(e);
    }
    drop(gate);
    let _ = send.send(json!({"accepted":true,"operation_id":run,"turn_id":turn_id}));
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    let mut interrupted = None;
    let mut nested = None::<String>;
    let mut review_text = None;
    let mut answer = false;
    let mut projection = Projector::for_review(run.into(), thread.into(), turn_id.clone())?;
    let result:Result<Value>=async{
        loop{
            tokio::select!{
                _=tick.tick()=>{
                    if interrupted.is_none()&&(*stop.borrow()||*shutdown.borrow()){
                        interrupted=Some(tokio::time::Instant::now());
                        let _=turn.interrupt().await;
                    }
                    if interrupted.is_some_and(|t|t.elapsed()>Duration::from_secs(20)){return Err(unavailable())}
                }
                notice=turn.next()=>{
                    let notice=notice.map_err(|_|unavailable())?;
                    let p=&notice.value["params"];
                    let native=p["turnId"].as_str().or_else(||p["turn"]["id"].as_str());
                    // The CLI interrupts the nested model turn, while the
                    // outer receipt owns review text and normal completion.
                    if p["threadId"]==thread && notice.value["method"]=="turn/started" && nested.is_none(){
                        nested=native.map(str::to_owned);
                    }
                    if interrupted.is_some()&&p["threadId"]==thread&&notice.value["method"]=="turn/completed"
                       &&native.is_some()&&native==nested.as_deref()&&p["turn"]["status"]=="interrupted"{
                        return Ok(json!({"stopped":true,"status":"interrupted"}))
                    }
                    if p["threadId"]!=thread||native.is_some_and(|v|v!=turn_id){continue}
                    if notice.value["method"]=="item/completed" && p["item"]["type"]=="exitedReviewMode"{
                        review_text=p["item"]["review"].as_str().filter(|v|!v.is_empty()&&v.len()<=8*1024*1024).map(str::to_owned);
                    }
                    let ts=timestamp()?;
                    let after=serde_json::from_str(journal.tip().as_str()).map_err(|_|unavailable())?;
                    let mut effects=projection.push(notice.sequence,&notice.value,interrupted.is_some(),after,&ts)?;
                    observe(thread,&notice.value,&mut effects.durable);
                    for event in &mut effects.durable{
                        event["purpose"]=json!("codex_review");
                        answer|=event["type"]=="assistant_text";
                    }
                    let published=effects.commit(journal,&ts).await?;
                    if let Some(end)=published.terminal{return Ok(end)}
                }
            }
        }
    }.await;
    if result.is_err() {
        let _ = turn.interrupt().await;
    }
    turn.close();
    let _guard = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(id)
        .await?;
    let status = match &result {
        Ok(t) if t["stopped"] == true => "interrupted",
        Ok(t) if t["status"] == "completed" && t["error"].is_null() => "completed",
        _ => "failed",
    };
    if !answer
        && status == "completed"
        && let Some(text) = review_text
    {
        let mut event = envelope("assistant_text")?;
        event["text"] = json!(text);
        turn_queue::publish(s, id, event).await?;
    }
    let mut end = envelope("codex_review_finished")?;
    end["status"] = json!(status);
    end["message"] = json!(format!("Code review {status}."));
    end["error"] = if status == "failed" {
        json!("Codex could not complete this review.")
    } else {
        Value::Null
    };
    turn_queue::publish(s, id, end).await?;
    if let Some(sample) = s.turn_control.usage(id).filter(|v| v["run_id"] == run) {
        compaction::checkpoint(s, id, sample).await?
    }
    result.map(|_| status == "interrupted")
}

#[test]
fn review_targets_validate_type_and_required_arguments() {
    for t in [
        json!({"type":"uncommittedChanges"}),
        json!({"type":"baseBranch","branch":"main"}),
        json!({"type":"commit","sha":"abc","title":null}),
        json!({"type":"custom","instructions":"check changes"}),
    ] {
        assert_eq!(target(&json!({"target":t})).unwrap(), t);
    }
    for t in [
        json!({"type":"baseBranch"}),
        json!({"type":"commit","sha":"abc","title":false}),
        json!({"type":"custom","instructions":"  "}),
        json!({"type":"other"}),
    ] {
        assert!(target(&json!({"target":t})).is_err());
    }
}
