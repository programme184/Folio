//! Own the stream before goal/set can start autonomous native turns.
use super::*;
use agentsdock_chat::delivery::Journal;
use agentsdock_execution::codex::{manager::Lease, output::Projector, runs::Stop};
use agentsdock_providers::codex::runtime::{Runtime, Turn};
use tokio::{
    sync::{oneshot, watch},
    time::{Duration, Instant},
};

fn unavailable() -> agentsdock_sessions::registry::Error {
    error(503, "Native goal requires reconciliation")
}
async fn pause(rt: &Runtime, parent: &str) -> Result<Value> {
    let current = rt
        .get_goal(parent)
        .await
        .map_err(|_| unavailable())?
        .unwrap_or_default();
    if current["status"] != "active" {
        return Ok(current);
    }
    rt.set_goal(
        parent,
        GoalPatch {
            status: Some(json!("paused")),
            ..Default::default()
        },
    )
    .await
    .map_err(|_| unavailable())
}

pub(super) async fn resume(
    s: Arc<ServiceState>,
    lease: &Lease,
    gate: impl Send,
    row: Arc<Value>,
    parent: String,
    body: Value,
    accepted: oneshot::Sender<Value>,
) -> Result<Value> {
    let id = lease.session();
    let rt = lease.runtime()?;
    let snapshot = crate::native_turn_events::snapshot_under_gate(&s, id, 0)
        .await
        .ok_or_else(unavailable)?;
    let queue = crate::turn_queue::fold(&snapshot.events)?;
    if queue.busy || !queue.pending.is_empty() || rt.local_activity().active.contains(&parent) {
        return Err(error(409, "Finish queued work before resuming a goal"));
    }
    let cwd = std::path::PathBuf::from(row["cwd"].as_str().unwrap_or_default());
    if !cwd.is_absolute()
        || !tokio::task::spawn_blocking(move || {
            cwd.is_dir()
                && cwd
                    .canonicalize()
                    .is_ok_and(|p| crate::session_creation::session_path(p) == cwd)
        })
        .await
        .unwrap_or(false)
    {
        return Err(error(409, "Working directory unavailable"));
    }
    let mut shutdown = s.codex_manager.as_ref().ok_or_else(unavailable)?.stopping();
    let run = format!("run_codexgoal_{}", uuid::Uuid::new_v4().simple());
    let journal = Journal::open(s.ownership.clone(), id.into())
        .await
        .map_err(|_| unavailable())?;
    let (stop, mut stopped) = Stop::channel();
    let (settled, outcome) = watch::channel(None);
    s.turn_control.insert(
        id.into(),
        run.clone(),
        vec![],
        stop,
        outcome,
        journal.clone(),
    );
    crate::native_turn_events::observe(s.events.clone(), id.into(), &journal);
    let mut started = false;
    let mut released = false;
    let mut gate = Some(gate);
    let result=async{
        crate::turn_queue::publish(&s,id,json!({"type":"turn_started","backend":"codex","transport":"app-server","purpose":"codex_goal_resume","run_id":run,"client_request_id":run,"provider_thread_id":parent,"id":uuid::Uuid::new_v4().simple().to_string(),"ts":session_creation::timestamp()?,"model":row["model"],"effort":row["effort"]})).await?;
        started=true;
        if *stopped.borrow()||*shutdown.borrow(){return Err(error(409,"Goal stopped before activation"))}
        let dispatched=Instant::now();
        let patch=GoalPatch {
            objective:body.get("objective").cloned(),
            status:Some(json!("active")),
            token_budget:body.get("token_budget").cloned(),
        };
        let mut start=rt.begin_goal_resume(&parent,patch,Some(Duration::from_secs(15))).map_err(|_|unavailable())?;
        let turn=start.turn();
        let execution=async{
            let goal=start.accept().await.map_err(|_|error(502,"Codex did not confirm goal activation"))?;
            let saved=save(&s,id,&row,super::snapshot(&row,goal,&body)).await?;
            drop(gate.take());
            released=true;
            let _=accepted.send(saved.clone());
            let observer=crate::compaction::observe(&s,id,&run,&row);
            let end=consume(rt,&turn,&parent,&run,&journal,&saved,dispatched,&mut stopped,&mut shutdown,observer).await?;
            Ok((saved,end))
        }.await;
        if execution.is_err(){
            let _=pause(rt,&parent).await;
            if turn.snapshot().is_ok_and(|v|!v.completed&&!v.turn_id.is_empty()){let _=turn.interrupt().await;}
        }
        turn.close();
        execution
    }.await;
    drop(gate.take());
    let finish=async{
        if started{
            let _gate=s.turn_receipts.as_ref().ok_or_else(unavailable)?.lifecycle(id).await?;
            let current=session(&s,id).await?;
            let mut event=json!({"type":"turn_finished","backend":"codex","transport":"app-server","purpose":"codex_goal_resume","run_id":run,"provider_thread_id":parent,"id":uuid::Uuid::new_v4().simple().to_string(),"ts":session_creation::timestamp()?,"stopped":false,"exit_code":1});
            let native=rt.get_goal(&parent).await.map_err(|_|unavailable())?.unwrap_or_default();
            let mut final_state=super::snapshot(&current,native,&Value::Null);
            if let Ok((_,end))=&result{
                for k in ["result_text","provider_turn_id","provider_initial_turn_id","stopped","exit_code"]{event[k]=end[k].clone();}
                if end["expired"]==true && final_state["goal"].is_object(){final_state["time_budget_exhausted"]=json!(true)}
            }
            save(&s,id,&current,final_state).await?;
            crate::turn_queue::publish(&s,id,event).await?;
            if let Some(sample)=s.turn_control.usage(id).filter(|v|v["run_id"]==run){
                let _=crate::compaction::checkpoint(&s,id,sample).await;
            }
        }
        Ok::<_,agentsdock_sessions::registry::Error>(())
    }.await;
    let closed = journal.close().await.map_err(|_| unavailable());
    let result = finish.and(closed).and(result);
    let status = result
        .as_ref()
        .map(|(_, end)| end["stopped"] == true)
        .map_err(Clone::clone);
    settled.send_replace(Some(status.clone()));
    s.turn_control.finish(id, &run);
    if released {
        crate::native_turn_events::persist_agent_tip(&s, id).await;
    }
    if matches!(status, Ok(false)) {
        crate::turn_queue::wake(s.clone(), id.into());
    }
    result.map(|(saved, _)| saved)
}

async fn consume(
    rt: &Runtime,
    turn: &Turn,
    parent: &str,
    run: &str,
    journal: &Journal,
    saved: &Value,
    start: Instant,
    stopped: &mut watch::Receiver<bool>,
    shutdown: &mut watch::Receiver<bool>,
    mut observe: agentsdock_execution::codex::runs::NoticeObserver,
) -> Result<Value> {
    let mut projection = Projector::new(run.to_owned(), parent.to_owned())?;
    let remaining = saved["time_budget_seconds"].as_u64().map(|v| {
        Duration::from_secs(
            v.saturating_sub(saved["goal"]["timeUsedSeconds"].as_u64().unwrap_or(0)),
        )
    });
    let mut tick = tokio::time::interval(Duration::from_millis(200));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut terminal = Value::Null;
    let mut stopping = None;
    let mut expired = false;
    let mut interrupted = String::new();
    let mut last_check = start;
    let mut inactive = false;
    loop {
        tokio::select! {
            notice=turn.next()=>{
                let notice=notice.map_err(|_|unavailable())?;
                let ts=session_creation::timestamp()?;
                let after=serde_json::from_str(journal.tip().as_str()).map_err(|_|unavailable())?;
                let mut effects=projection.push(notice.sequence,&notice.value,stopping.is_some(),after,&ts)?;
                observe(parent,&notice.value,&mut effects.durable);
                let effects=effects.commit(journal,&ts).await?;
                if let Some(end)=effects.terminal{terminal=end;}
            }
            _=tick.tick()=>{
                let snap=turn.snapshot().map_err(|_|unavailable())?;
                if stopping.is_none(){
                    expired=remaining.is_some_and(|v|start.elapsed()>=v);
                    if expired||*stopped.borrow()||*shutdown.borrow(){
                        pause(rt,parent).await?;
                        stopping=Some(Instant::now());
                        inactive=true;
                    }else if last_check.elapsed()>=Duration::from_secs(1)||(!terminal.is_null()&&snap.completed){
                        let current=rt.get_goal(parent).await.map_err(|_|unavailable())?.unwrap_or_default();
                        inactive=current["status"]!="active";
                        // A separate goal edit can pause or clear the objective
                        // while the model still has an outstanding response.
                        if inactive && !snap.completed && (current.is_null() || current["status"]=="paused"){
                            stopping=Some(Instant::now());
                        }
                        last_check=Instant::now();
                    }
                }
                if let Some(since)=stopping{
                    if since.elapsed()>Duration::from_secs(20){return Err(unavailable())}
                    if !snap.completed && !snap.turn_id.is_empty() && interrupted!=snap.turn_id{
                        interrupted=snap.turn_id.clone();
                        let _=turn.interrupt().await;
                    }
                }
                if inactive && ((snap.completed&&!terminal.is_null()&&terminal["provider_turn_id"]==snap.turn_id)||snap.turn_id.is_empty()){
                    let stopped=stopping.is_some()||terminal["stopped"]==true;
                    return Ok(json!({"stopped":stopped,"expired":expired,"exit_code":if stopped{Value::Null}else if terminal["status"]=="failed"{json!(1)}else{json!(0)},"provider_turn_id":terminal["provider_turn_id"],"provider_initial_turn_id":snap.initial_turn_id,"result_text":terminal["result_text"]}))
                }
            }
        }
    }
}
