//! Explicit Codex compaction has no user prompt and no synthetic assistant turn.
use crate::{
    ServiceState,
    codex_controls::session,
    session_creation::timestamp,
    session_metadata::{error, response},
    turn_queue,
};
use agentsdock_execution::codex::{idle::BorrowKind, runs::Stop};
use agentsdock_providers::codex::runtime::Turn;
use agentsdock_sessions::{
    Mutation,
    provider_settings::restoration_parent,
    registry::{Command, Result},
};
use axum::{
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::{
    sync::watch,
    time::{Duration, Instant},
};

pub(super) async fn post(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(start(s, &id, Operation::Compact).await)
}

fn unavailable() -> agentsdock_sessions::registry::Error {
    error(503, "Codex compaction unavailable")
}
pub(super) enum Operation {
    Compact,
    Review(Value),
    Shell(String),
}
pub(super) async fn start(s: Arc<ServiceState>, id: &str, operation: Operation) -> Result<Value> {
    let gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(id)
        .await?;
    let row = session(&s, id).await?;
    if !crate::turn_admission::row_is_supported(&row) || s.turn_control.is_active(id) {
        return Err(error(
            409,
            "This operation requires an idle supported Codex chat",
        ));
    }
    let thread = restoration_parent(&row, "codex")
        .ok_or_else(|| error(409, "Start a conversation first"))?;
    let snap = crate::native_turn_events::snapshot_under_gate(&s, id, 0)
        .await
        .ok_or_else(unavailable)?;
    let queue = turn_queue::fold(&snap.events)?;
    if queue.busy || !queue.pending.is_empty() {
        return Err(error(
            409,
            "Finish queued work before starting this operation",
        ));
    }
    let manager = s.codex_manager.clone().ok_or_else(unavailable)?;
    let shutdown = manager.stopping();
    let (send, reply) = tokio::sync::oneshot::channel();
    let work=manager.start_owned(id,BorrowKind::Interactive,move|lease|async move{
        let id=lease.session();
        let rt=lease.runtime()?;
        if !rt.is_thread_loaded(&thread){
            let mut params=json!({"cwd":row["cwd"],"approvalPolicy":"never","sandbox":"read-only","deferGoalContinuation":true,"excludeTurns":true});
            if row["model"].is_string(){params["model"]=row["model"].clone()}
            crate::subagents::configure(&s,&row,&mut params)?;
            rt.resume_thread(&thread,params).await.map_err(|_|unavailable())?;
        }
        let activity=rt.local_activity();
        if activity.active.contains(&thread)||activity.active_goals.contains(&thread){return Err(error(409,"Codex thread is busy"))}
        let journal=agentsdock_chat::delivery::Journal::open(s.ownership.clone(),id.into()).await.map_err(|_|unavailable())?;
        let run=format!("codexop_{}",uuid::Uuid::new_v4().simple());
        let (stop,stopped)=Stop::channel();
        let (settled,outcome)=watch::channel(None);
        s.turn_control.insert(id.into(),run.clone(),vec![],stop,outcome,journal.clone());
        crate::native_turn_events::observe(s.events.clone(),id.into(),&journal);
        let result=match operation{
            Operation::Review(target)=>crate::review::execute(&s,&lease,&thread,&run,&row,target,gate,send,&journal,stopped,shutdown).await,
            Operation::Shell(command)=>crate::shell::execute(&s,&lease,&thread,&run,command,gate,send,stopped,shutdown).await,
            Operation::Compact=>async{
            let turn=rt.compact_owned(&thread).await.map_err(|e|{
                if e.upstream.as_ref().is_some_and(|v|v["code"] == -32601){error(501,"Codex CLI does not support compaction")}else{error(502,"Codex compaction request failed")}
            })?;
            let mut event=json!({"type":"codex_compaction_started","backend":"codex","id":uuid::Uuid::new_v4().simple().to_string(),"ts":timestamp()?,"run_id":run,"operation_id":run,"thread_id":thread,"token_usage_before":row["codex_token_usage_snapshot"],"message":"Codex started compacting this thread's context."});
            turn_queue::publish(&s,id,event.clone()).await?;
            drop(gate);
            let _=send.send(json!({"accepted":true,"operation_id":run}));
            let terminal=consume(&turn,&thread,observe(&s,id,&run,&row),stopped,shutdown).await;
            if terminal.is_err(){let _=turn.interrupt().await;}
            turn.close();
            let _gate=s.turn_receipts.as_ref().ok_or_else(unavailable)?.lifecycle(id).await?;
            let (status,turn_id)=terminal.as_ref().cloned().unwrap_or(("failed",Value::Null));
            let after=s.turn_control.usage(id).filter(|sample|sample["turn_id"]==turn_id && sample["run_id"]==run).unwrap_or_default();
            event["id"]=json!(uuid::Uuid::new_v4().simple().to_string());
            event["type"]=json!("codex_compaction_completed");
            event["ts"]=json!(timestamp()?);
            event["turn_id"]=turn_id;
            event["status"]=json!(status);
            event["message"]=json!(format!("Context compaction {status}."));
            event["error"]=if status=="failed"{json!("Codex could not compact this thread.")}else{Value::Null};
            event["token_usage_after"]=after.clone();
            turn_queue::publish(&s,id,event).await?;
            if status=="completed"{
                let mut mutation=Mutation::default();
                mutation.set.insert("codex_compaction_count".into(),json!(row["codex_compaction_count"].as_u64().unwrap_or_default().saturating_add(1)));
                s.sessions.transact(Command::Patch{id:id.into(),mutation},None).await?;
            }
            if after.is_object(){
                checkpoint(&s,id,after).await?;
            }
            terminal.map(|_|status=="interrupted")
        }.await};
        let closed=journal.close().await.map_err(|_|unavailable());
        let result=closed.and(result);
        settled.send_replace(Some(result.clone()));
        s.turn_control.finish(id,&run);
        if matches!(result,Ok(false)){turn_queue::wake(s.clone(),id.into())}
        result
    }).await?;
    match reply.await {
        Ok(v) => Ok(v),
        Err(_) => {
            work.wait().await?;
            Err(unavailable())
        }
    }
}

async fn consume(
    turn: &Turn,
    thread: &str,
    mut observe: agentsdock_execution::codex::runs::NoticeObserver,
    stop: watch::Receiver<bool>,
    shutdown: watch::Receiver<bool>,
) -> Result<(&'static str, Value)> {
    let mut clock = tokio::time::interval(Duration::from_millis(200));
    let mut deadline = Instant::now() + Duration::from_secs(600);
    let mut interrupted = false;
    let mut current = String::new();
    loop {
        tokio::select! {
            _=clock.tick()=>{
                if Instant::now()>=deadline{return Err(unavailable())}
                if !interrupted&&(*stop.borrow()||*shutdown.borrow())&&!current.is_empty(){
                    interrupted=true;
                    deadline=Instant::now()+Duration::from_secs(20);
                    let _=turn.interrupt().await;
                }
            }
            event=turn.next()=>{
                let value=event.map_err(|_|unavailable())?.value;
                let params=&value["params"];
                if params["threadId"]!=thread{continue}
                // Explicit requests own a single event pair. Ignore any nested
                // automatic item edges while still forwarding usage samples.
                observe(thread,&value,&mut Vec::new());
                let id=params["turn"]["id"].as_str().or_else(||params["turnId"].as_str()).unwrap_or_default();
                match value["method"].as_str(){
                    Some("turn/started") if !id.is_empty()&&current.is_empty()=>current=id.into(),
                    Some("turn/completed") if !current.is_empty()&&id==current=>{
                        let status=match params["turn"]["status"].as_str(){Some("completed")=>"completed",Some("interrupted")=>"interrupted",_=>"failed"};
                        return Ok((status,json!(id)))
                    }
                    _=>{}
                }
            }
        }
    }
}

fn usage_snapshot(raw: &Value, thread: &str, turn: &str, run: &str) -> Option<Value> {
    if !raw.is_object() || serde_json::to_vec(raw).ok()?.len() > 4000 {
        return None;
    }
    let last = &raw["last"];
    let tokens = last["totalTokens"].as_u64()?;
    let window = raw["modelContextWindow"].as_u64();
    let effective = window
        .filter(|v| *v > 0)
        .map(|v| v.saturating_sub(12000).max(1));
    let percent = effective.map(|v| {
        ((tokens.saturating_sub(12000) as f64 * 10000. / v as f64).round() / 100.).min(100.)
    });
    let mut result = json!({"thread_id":thread,"provider_session_id":thread,"turn_id":turn,"run_id":run,"snapshot_at":timestamp().ok()?,"token_usage":raw,"total_tokens":tokens,"cumulative_total_tokens":raw["total"]["totalTokens"].as_u64(),"raw_context_tokens":tokens,"context_tokens":tokens,"raw_context_window":window,"context_window":window,"baseline_tokens":12000,"effective_context_window":effective,"context_percent":percent,"context_usage_state":"available"});
    for (name, key) in [
        ("input_tokens", "inputTokens"),
        ("cached_input_tokens", "cachedInputTokens"),
        ("cache_write_input_tokens", "cacheWriteInputTokens"),
        ("output_tokens", "outputTokens"),
        ("reasoning_output_tokens", "reasoningOutputTokens"),
    ] {
        result[name] = json!(last[key].as_u64());
    }
    result.as_object_mut()?.retain(|_, v| !v.is_null());
    Some(result)
}
pub(super) fn count(row: &Value, events: &[Value]) -> u64 {
    let observed = events
        .iter()
        .rev()
        .take_while(|e| e["type"] != "codex_thread_rotated")
        .filter(|e| e["type"] == "codex_compaction_completed" && e["status"] == "completed")
        .count() as u64;
    row["codex_compaction_count"]
        .as_u64()
        .unwrap_or_default()
        .max(observed)
}
pub(super) async fn record_terminal(
    s: &ServiceState,
    id: &str,
    run: &str,
    result: &Value,
) -> Result<()> {
    let Some(snapshot) = s.turn_control.usage(id).filter(|v| {
        v["run_id"] == run
            && v["thread_id"] == result["thread"]
            && v["turn_id"] == result["terminal"]["provider_turn_id"]
    }) else {
        return Ok(());
    };
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(id)
        .await?;
    checkpoint(s, id, snapshot).await
}

pub(super) async fn checkpoint(s: &ServiceState, id: &str, mut snapshot: Value) -> Result<()> {
    let current = session(s, id).await?;
    if current["backend"] != "codex"
        || restoration_parent(&current, "codex").as_deref() != snapshot["thread_id"].as_str()
    {
        return Ok(());
    }
    let generation = current["_context_usage_generation"]
        .as_u64()
        .unwrap_or_default()
        .saturating_add(1)
        .max(snapshot["usage_generation"].as_u64().unwrap_or_default());
    snapshot["usage_generation"] = json!(generation);
    if current["model"].is_string() {
        snapshot["model"] = current["model"].clone();
    }
    let mut mutation = Mutation::default();
    mutation
        .set
        .insert("_context_usage_generation".into(), json!(generation));
    mutation
        .set
        .insert("context_usage_state".into(), json!("available"));
    mutation
        .set
        .insert("context_usage_snapshot".into(), snapshot.clone());
    mutation
        .set
        .insert("codex_token_usage".into(), snapshot["token_usage"].clone());
    mutation
        .set
        .insert("codex_token_usage_snapshot".into(), snapshot);
    s.sessions
        .transact(
            Command::Patch {
                id: id.into(),
                mutation,
            },
            None,
        )
        .await?;
    Ok(())
}

pub(super) fn observe(
    s: &ServiceState,
    id: &str,
    run: &str,
    row: &Value,
) -> agentsdock_execution::codex::runs::NoticeObserver {
    let mut tracker = Tracker {
        latest: row["codex_token_usage_snapshot"].clone(),
        generation: row["_context_usage_generation"]
            .as_u64()
            .unwrap_or_default(),
        ..Default::default()
    };
    let controls = s.turn_control.clone();
    let hub = s.events.clone();
    let (id, run, model) = (id.to_owned(), run.to_owned(), row["model"].clone());
    Box::new(move |thread, notice, events| {
        if let Some(mut sample) = tracker.push(thread, &run, notice, events) {
            if model.is_string() {
                sample["model"] = model.clone();
            }
            if controls.update_usage(&id, &run, &sample) {
                hub.publish(json!({"session_id":id,"type":"provider_runtime_changed","runtime":"context_usage",
                  "ephemeral":true,"backend":"codex","context_usage_state":"available","provider_session_id":thread,
                  "usage_generation":tracker.generation,"context_usage_snapshot":sample,"context_usage":sample}));
            }
        }
    })
}

#[derive(Default)]
struct Tracker {
    turn: String,
    generation: u64,
    latest: Value,
    pending: std::collections::BTreeMap<String, Value>,
    finished: std::collections::BTreeSet<String>,
}
impl Tracker {
    fn push(
        &mut self,
        thread: &str,
        run: &str,
        notice: &Value,
        events: &mut Vec<Value>,
    ) -> Option<Value> {
        let method = notice["method"].as_str()?;
        let p = &notice["params"];
        if p["threadId"] != thread {
            return None;
        }
        let turn = p["turnId"]
            .as_str()
            .or_else(|| p["turn"]["id"].as_str())
            .filter(|s| !s.is_empty() && s.len() <= 512)?;
        if method == "turn/started" && self.turn.is_empty() {
            self.turn = turn.to_owned();
        }
        if self.turn != turn {
            return None;
        }
        if method == "thread/tokenUsage/updated" {
            let mut sample = usage_snapshot(&p["tokenUsage"], thread, turn, run)?;
            self.generation = self.generation.saturating_add(1);
            sample["usage_generation"] = json!(self.generation);
            self.latest = sample.clone();
            return Some(sample);
        }
        if method == "turn/completed" {
            let status = match p["turn"]["status"].as_str() {
                Some("interrupted") => "interrupted",
                Some("completed") => "completed",
                _ => "failed",
            };
            for (item, before) in std::mem::take(&mut self.pending) {
                events.push(self.event(thread, run, &item, status, before));
            }
            self.turn.clear();
            self.finished.clear();
            return None;
        }
        if !matches!(method, "item/started" | "item/completed")
            || p["item"]["type"] != "contextCompaction"
        {
            return None;
        }
        let item = p["itemId"]
            .as_str()
            .or_else(|| p["item"]["id"].as_str())
            .filter(|v| !v.is_empty() && v.len() <= 512)?;
        if self.finished.contains(item)
            || self.finished.len() + self.pending.len() >= 1024 && !self.pending.contains_key(item)
        {
            return None;
        }
        let prior = if self.latest["thread_id"] == thread {
            self.latest.clone()
        } else {
            Value::Null
        };
        if method == "item/started" {
            if !self.pending.contains_key(item) {
                self.pending.insert(item.to_owned(), prior.clone());
                events.push(self.event(thread, run, item, "in_progress", prior));
            }
        } else {
            let before = self.pending.remove(item).unwrap_or(prior);
            self.finished.insert(item.to_owned());
            events.push(self.event(thread, run, item, "completed", before));
        }
        None
    }
    fn event(&self, thread: &str, run: &str, item: &str, status: &str, before: Value) -> Value {
        let start = status == "in_progress";
        let mut event = json!({"type":if start{"codex_compaction_started"}else{"codex_compaction_completed"},
          "backend":"codex","run_id":run,"compaction_id":format!("native:{thread}:{}:{item}",self.turn),
          "thread_id":thread,"turn_id":self.turn,"item_id":item,"status":status,"token_usage_before":before,
          "message":if start{"Codex started automatic context compaction.".to_owned()}else{format!("Automatic context compaction {status}.")}});
        if !start
            && self.latest["turn_id"] == self.turn
            && self.latest["thread_id"] == thread
            && self.latest != before
        {
            event["token_usage_after"] = self.latest.clone();
        }
        event
    }
}

#[test]
fn automatic_compaction_ignores_replay_and_foreign_usage() {
    let mut tracker = Tracker::default();
    let mut events = vec![];
    let mut push = |method: &str, thread: &str, n: u64| {
        tracker.push("t","run",&json!({"method":method,"params":{"threadId":thread,"turnId":"one","item":{"type":"contextCompaction","id":"c"},"tokenUsage":{"last":{"totalTokens":n}}}}),&mut events)
    };
    push("turn/started", "t", 0);
    push("thread/tokenUsage/updated", "t", 18000);
    push("item/started", "t", 0);
    push("item/started", "t", 0);
    push("thread/tokenUsage/updated", "other", 1);
    push("thread/tokenUsage/updated", "t", 13000);
    push("item/completed", "t", 0);
    push("item/started", "t", 0);
    push("item/completed", "t", 0);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["compaction_id"], "native:t:one:c");
    assert_eq!(events[1]["token_usage_before"]["total_tokens"], 18000);
    assert_eq!(events[1]["token_usage_after"]["total_tokens"], 13000);
    assert_eq!(tracker.generation, 2);
}
#[test]
fn occupancy_counts_last_instead_of_cumulative_usage() {
    let raw = json!({"last":{"totalTokens":17000},"total":{"totalTokens":400000},"modelContextWindow":32000});
    let usage = usage_snapshot(&raw, "thread", "turn", "run").unwrap();
    assert_eq!(usage["context_percent"], 25.0);
    assert_eq!(usage["cumulative_total_tokens"], 400000);
}
