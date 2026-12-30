//! Fork an independent conversation without transferring the parent's capabilities.
use super::{
    ServiceState,
    codex_controls::session,
    fork_memory, native_turn_events as timeline,
    session_creation::{defaults, timestamp},
    session_metadata::{error, response},
    turn_queue,
    workspace::files,
};
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_providers::codex::runtime::GoalPatch;
use agentsdock_sessions::{
    application_events as journal, creation, ordering,
    provider_settings::restoration_parent,
    registry::{Command, CommittedStep, Result},
};
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

fn unavailable() -> agentsdock_sessions::registry::Error {
    error(503, "Fork transaction requires recovery")
}
fn uid() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
pub(super) async fn post(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    response(
        tokio::spawn(run(s, id, body))
            .await
            .map_err(|_| unavailable())
            .and_then(|r| r),
    )
}
fn completed(events: &[Value], active: &Value) -> usize {
    events
        .iter()
        .take_while(|e| !active.is_string() || e["run_id"] != *active)
        .enumerate()
        .filter(|(_, e)| {
            e["type"] == "turn_finished"
                && (e["exit_code"] == 0 || e["imported"] == true)
                && e["stopped"] != true
                && e["is_error"] != true
                && e["metadata_only"] != true
                && !fork_memory::internal(e)
        })
        .map(|(i, _)| i + 1)
        .last()
        .unwrap_or(0)
}

fn copy(
    s: &ServiceState,
    parent: &str,
    child: &str,
    events: &[Value],
) -> (Vec<Value>, Vec<files::Pending>) {
    let hidden: HashSet<_> = events
        .iter()
        .filter(|e| fork_memory::internal(e))
        .filter_map(|e| e["run_id"].as_str())
        .collect();
    let mut runs = HashMap::new();
    let mut attachments = HashMap::new();
    let mut pending = Vec::new();
    let mut out = Vec::new();
    for src in events {
        if fork_memory::internal(src) || src["run_id"].as_str().is_some_and(|r| hidden.contains(r))
        {
            continue;
        }
        let mut e = src.clone();
        let map = e.as_object_mut().expect("projected journal event");
        for key in [
            "client_request_id",
            "provider_thread_id",
            "provider_turn_id",
            "provider_initial_turn_id",
            "job_id",
            "job_title",
            "job_scheduled_run_at",
            "cross_chat_envelope_id",
            "cross_chat_exchange_id",
            "cross_chat_exchange_leg_id",
            "imported",
            "chat_references",
            "team_references",
            "thread_id",
            "turn_id",
        ] {
            map.remove(key);
        }
        e["forked"] = json!(true);
        e["forked_from_session_id"] = json!(parent);
        e["forked_from_seq"] = src["seq"].clone();
        if !journal::fork_copy(&e) {
            continue;
        }
        if let Some(run) = src["run_id"].as_str() {
            e["run_id"] = json!(runs.entry(run).or_insert_with(uid))
        }
        if e["type"] == "file_uploaded" {
            let key = src["file"]["id"].as_str().unwrap_or("");
            match files::clone_attachment(s, parent, child, key) {
                Ok((file, guard)) => {
                    attachments.insert(key, file["id"].clone());
                    pending.push(guard);
                    e["file"] = file;
                }
                Err(_) => {
                    e.as_object_mut().unwrap().remove("file");
                    e["type"] = json!("artifact_error");
                    e["message"] = json!("The original attachment could not be copied.")
                }
            }
        }
        if let Some(ids) = src["file_ids"].as_array() {
            e["file_ids"] = Value::Array(
                ids.iter()
                    .filter_map(|v| attachments.get(v.as_str()?).cloned())
                    .collect(),
            );
        }
        e["session_id"] = json!(child);
        e["seq"] = json!(out.len() + 2);
        e["id"] = json!(uid());
        out.push(e)
    }
    (out, pending)
}

async fn run(s: Arc<ServiceState>, id: String, body: Value) -> Result<Value> {
    if !body.is_object() || !body["title"].is_null() && !body["title"].is_string() {
        return Err(error(422, "Invalid fork title"));
    }
    s.ownership.validate().map_err(|_| unavailable())?;
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(&id)
        .await?;
    let parent = session(&s, &id).await?;
    if parent["backend"] == "opencode" || parent["backend"] == "gemini" {
        return Err(error(
            409,
            "This provider does not support native chat forks",
        ));
    }
    if parent["backend"] != "codex"
        || parent["_codex_creation_pending"] == true
        || parent["_codex_rotation_pending"].is_object()
        || parent["_codex_provider_pending"].is_object()
        || parent["_codex_provider_removed"] == true
    {
        return Err(error(409, "Provider session unavailable for forking"));
    }
    let cwd = parent["cwd"]
        .as_str()
        .filter(|p| std::path::Path::new(p).is_dir())
        .ok_or_else(|| error(400, "Fork working directory is unavailable"))?;
    let now = timestamp()?;
    let active = s.turn_control.process_info(&id, &parent, &now);
    let running = active["active"] == true;
    let mut events = timeline::snapshot_under_gate(&s, &id, 0)
        .await
        .ok_or_else(|| error(503, "Cannot read source history for fork"))?
        .events;
    if running {
        events.truncate(completed(&events, &active["run_id"]))
    }
    let source = restoration_parent(&parent, "codex");
    let cutoff = if running && !events.is_empty() {
        let last = events.last().unwrap();
        if source.is_none() || last["provider_thread_id"].as_str() != source.as_deref() {
            return Err(error(409, "Cannot verify last completed native turn"));
        }
        Some(
            last["provider_turn_id"]
                .as_str()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| error(409, "Missing completed native turn"))?,
        )
    } else {
        None
    };
    let child = uid();
    let _child_gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(&child)
        .await?;
    let mut request = json!({});
    for k in [
        "folder",
        "backend",
        "model",
        "effort",
        "subagent_limit",
        "system_prompt",
        "claude_permission_mode",
        "cursor_permission_mode",
        "opencode_permission_mode",
        "codex_approval_policy",
        "codex_sandbox_mode",
        "codex_permission_profile",
        "codex_approvals_reviewer",
        "provider_jobs_access",
        "pinned",
        "archived",
        "ask_only",
    ] {
        request[k] = parent[k].clone()
    }
    request["title"] = json!(
        body["title"]
            .as_str()
            .filter(|t| !t.is_empty())
            .map(String::from)
            .unwrap_or_else(|| format!("Fork of {}", parent["title"].as_str().unwrap_or(&id)))
    );
    let input = creation::Request {
        request,
        id: child.clone(),
        now: now.clone(),
        default_backend: "codex".into(),
        cwd: cwd.into(),
        runtime: parent.as_ref().clone(),
        defaults: defaults(),
        parent_id: json!(id),
        provider_title: Value::Null,
        fork: true,
        importing: false,
        agent_created: false,
        max_prompt_chars: 100000,
    };
    let mut row = input
        .prepare(&[])
        .map_err(agentsdock_sessions::registry::Error::from)?;
    row.as_object_mut().unwrap().remove("_fork_initializing");
    row["_native_text_send"] = json!(1);
    if parent["codex_goal"].is_object() {
        row["codex_goal"] = parent["codex_goal"].clone();
        if row["codex_goal"]["status"] == "active" {
            row["codex_goal"]["status"] = json!("paused")
        }
        row["codex_goal_time_budget_seconds"] = parent["codex_goal_time_budget_seconds"].clone();
    }
    let manager = s.codex_manager.as_ref().ok_or_else(unavailable)?;
    let mut native = None;
    let mut fork_lease = None;
    if let Some(t) = source.as_deref().filter(|_| !running || !events.is_empty()) {
        let lease = manager.acquire(&id, BorrowKind::Request).await?;
        let rt = lease.runtime()?;
        let mut params = json!({"cwd":cwd,"approvalPolicy":"never","sandbox":"read-only","deferGoalContinuation":true,"excludeTurns":true});
        if row["model"].is_string() {
            params["model"] = row["model"].clone()
        }
        super::subagents::configure(&s, &row, &mut params)?;
        match rt.fork_thread(t, params, cutoff).await {
            Ok(thread) => {
                // The recovery ledger fences all child RPCs until the registry
                // has committed an owner. Keep the creating runtime borrowed.
                fork_lease = Some(lease);
                row["session_id"] = json!(thread);
                row["codex_thread_id"] = json!(thread);
                row["backend_locked"] = json!(true);
                native = Some(thread);
            }
            Err(f) if !f.unretired_thread_ids.is_empty() => {
                return Err(error(503, "Fork left an unretired thread"));
            }
            Err(_) if running => {
                return Err(error(
                    409,
                    "The native completed-turn fork could not be verified",
                ));
            }
            Err(_) => {}
        }
    }
    if native.is_none() && !running {
        let reason =
            "The original Codex thread could not be forked. Using bounded conversation memory.";
        row["memory_seed"] = json!(fork_memory::build(
            &parent,
            source.as_deref().unwrap_or_default(),
            reason,
            &events
        ));
        row["memory_seed_used"] = json!(false);
        row["memory_forked"] = json!(true);
        row["memory_fork_reason"] = json!(reason);
    }
    let (mut log, mut guards) = {
        let (s, id, child) = (s.clone(), id.clone(), child.clone());
        tokio::task::spawn_blocking(move || copy(&s, &id, &child, &events))
            .await
            .map_err(|_| unavailable())?
    };
    let copied = log.len();
    log.insert(
        0,
        json!({"id":uid(),"type":"session_created","ts":now,"seq":1,"session_id":child}),
    );
    let kind = if native.is_some() {
        "provider_session"
    } else {
        "history_imported"
    };
    let mut marker = json!({"id":uid(),"type":kind,"backend":"codex","forked":true,"forked_from_session_id":id,"copied_events":copied,"history_copy_error":null,"seq":copied+2,"session_id":child,"ts":now});
    if let Some(t) = &native {
        marker["provider_session_id"] = json!(t);
        marker["forked_from_provider_id"] = json!(source)
    } else {
        marker["message"] = json!(format!(
            "Forked {copied} conversation events from the parent chat."
        ))
    }
    log.push(marker);
    row["latest_event_seq"] = json!(log.len());
    row["latest_event_type"] = json!(kind);
    row["latest_event_at"] = json!(now);
    let state = s.clone();
    let expected = parent.clone();
    let receipt = s
        .sessions
        .committed_workflow(Box::new(move |snapshot| {
            Box::pin(async move {
                let rows = &snapshot.records;
                let current = rows
                    .get(expected["id"].as_str().ok_or_else(unavailable)?)
                    .ok_or_else(unavailable)?;
                if rows.contains_key(row["id"].as_str().ok_or_else(unavailable)?)
                    || [
                        "session_id",
                        "codex_thread_id",
                        "backend",
                        "cwd",
                        "codex_provider_binding",
                        "codex_provider_revision",
                        "_codex_provider_removed",
                    ]
                    .iter()
                    .any(|k| current[*k] != expected[*k])
                {
                    return Err(error(409, "Fork source changed"));
                }
                if let Some(t) = row["session_id"].as_str()
                    && rows
                        .values()
                        .any(|v| agentsdock_sessions::references::codex(v, t, "codex"))
                {
                    return Err(error(409, "Provider thread already belongs to a chat"));
                }
                let order = current["sort_order"].as_f64().unwrap_or_default();
                let next = rows
                    .values()
                    .filter(|v| ordering::section(v) == ordering::section(current))
                    .filter_map(|v| v["sort_order"].as_f64())
                    .filter(|v| *v > order)
                    .min_by(f64::total_cmp)
                    .unwrap_or(order + 2048.0);
                row["sort_order"] = json!(order + (next - order) / 2.0);
                let store = journal::Store::open(&state.state_directory)?;
                store.prepare(&snapshot, &row, &log)?;
                for guard in &mut guards {
                    guard.keep()
                }
                Ok(CommittedStep::Commit {
                    command: Command::InsertPrepared(row.clone()),
                    next: Box::new(move |snap| {
                        Box::pin(async move {
                            store.recover(&snap)?;
                            state.events.publish(log.remove(0));
                            Ok(CommittedStep::Done(row))
                        })
                    }),
                })
            })
        }))
        .await?;
    if let (Some(thread), Some(lease)) = (native, fork_lease) {
        manager.adopt_fork(&child, &thread).await?;
        let rt = lease.runtime()?;
        let row = &receipt.value;
        let goal = rt
            .get_goal(&thread)
            .await
            .map_err(|_| error(503, "Cannot inspect forked goal"))?;
        if row["codex_goal"].is_object() {
            let desired = &row["codex_goal"];
            let result = rt
                .set_goal(
                    &thread,
                    GoalPatch {
                        objective: desired.get("objective").cloned(),
                        status: desired.get("status").cloned(),
                        token_budget: desired.get("tokenBudget").cloned(),
                    },
                )
                .await
                .map_err(|_| unavailable())?;
            if result["status"] == "active" || result["objective"] != desired["objective"] {
                return Err(unavailable());
            }
            let mut mutation = agentsdock_sessions::Mutation::default();
            mutation.set.insert("codex_goal".into(), result);
            s.sessions
                .transact(
                    Command::Patch {
                        id: child.clone(),
                        mutation,
                    },
                    None,
                )
                .await?;
        } else if goal.is_some() {
            rt.clear_goal(&thread).await.map_err(|_| unavailable())?;
        }
        if rt.is_thread_loaded(&thread) {
            rt.unsubscribe_thread(&thread)
                .await
                .map_err(|_| error(503, "Cannot unload forked thread"))?;
        }
    }
    let _=turn_queue::publish(&s,&id,json!({"type":"session_forked","id":uid(),"ts":now,"child_id":child,"copied_events":copied,"history_copy_error":null})).await;
    let committed = session(&s, &child).await?;
    let public = timeline::session(&s, &committed, false, None)
        .await
        .ok_or_else(|| error(503, "Cannot project newly forked session"))?;
    let snapshot = s.sessions.snapshot().await?;
    let mut sessions = Vec::new();
    for r in ordering::sorted(snapshot.records.values().map(|v| v.as_ref())) {
        if r["_fork_initializing"] == true {
            continue;
        }
        if let Some(summary) = timeline::session(&s, r, false, None).await {
            sessions.push(summary)
        } else {
            return Ok(json!({"session":public}));
        }
    }
    Ok(json!({"session":public,"sessions":sessions}))
}
