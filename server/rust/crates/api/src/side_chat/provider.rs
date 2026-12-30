use super::*;
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_providers::codex::catalog;
use std::time::Duration;

pub(super) fn run(
    state: Arc<ServiceState>,
    id: String,
    parent: String,
    row: Value,
    doc: Value,
    body: Value,
    token: CancellationToken,
) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> {
    Box::pin(async move {
        let req = body["request_id"].as_str().unwrap().to_owned();
        let answer = ask(&state, &id, &parent, &row, &doc, &body, &token).await;
        let status = if token.is_cancelled() {
            "cancelled"
        } else if answer.is_ok() {
            "completed"
        } else {
            "failed"
        };
        if let Err(code) = &answer
            && !token.is_cancelled()
        {
            eprintln!("Side chat stopped at {code}");
        }
        let _ = apply(state, id, Action::Finish(req, status.into(), answer.ok())).await;
    })
}
async fn ask(
    state: &Arc<ServiceState>,
    id: &str,
    parent: &str,
    row: &Value,
    doc: &Value,
    body: &Value,
    token: &CancellationToken,
) -> std::result::Result<String, &'static str> {
    let manager = state.codex_manager.as_ref().ok_or("manager")?;
    let lease = manager
        .acquire(id, BorrowKind::SideChat)
        .await
        .map_err(|_| "lease")?;
    let runtime = lease.runtime().map_err(|_| "runtime")?;
    let (mut params, overrides) = settings(row, doc, body);
    if token.is_cancelled() {
        return Err("cancelled");
    }
    let saved = &doc["_provider_state"]["codex"];
    let thread = if saved.is_null() {
        params["ephemeral"] = json!(false);
        runtime
            .fork_thread(parent, params, None)
            .await
            .map_err(|_| "fork")?
    } else {
        let thread = saved["thread_id"]
            .as_str()
            .filter(|t| *t != parent)
            .ok_or("identity")?;
        if saved["parent_thread_id"]
            .as_str()
            .is_some_and(|p| p != parent)
        {
            return Err("parent changed");
        }
        runtime
            .resume_thread(thread, params)
            .await
            .map_err(|_| "resume")?
    };
    if thread == parent {
        return Err("isolation");
    }
    let req = body["request_id"].as_str().ok_or("request")?;
    let _ = apply(
        state.clone(),
        id.into(),
        Action::Thread(req.into(), parent.into(), thread.clone()),
    )
    .await
    .map_err(|_| "storage")?;
    if saved.is_null() {
        // Only relinquish crash recovery ownership once the new fork has
        // been durably recorded in the side chat database.
        adopt(state, row, &thread).await?;
    }
    let meta = runtime
        .read_thread(&thread, false)
        .await
        .map_err(|_| "read")?;
    if meta["ephemeral"] != false || !meta["path"].is_string() {
        return Err("persistence");
    }
    runtime.clear_goal(&thread).await.map_err(|_| "goal")?;
    if token.is_cancelled() {
        return Err("cancelled");
    }
    answer(
        runtime,
        &thread,
        body,
        overrides,
        token,
        Some((state, id, req)),
    )
    .await
}
pub(crate) fn settings(row: &Value, doc: &Value, body: &Value) -> (Value, Value) {
    let config = catalog::isolated_config();
    let mut params = json!({"cwd":row["cwd"],"approvalPolicy":"never","sandbox":"read-only",
        "developerInstructions":config["developer_instructions"],"config":config,"excludeTurns":true,"deferGoalContinuation":true});
    let mut overrides =
        json!({"cwd":row["cwd"],"approvalPolicy":"never","sandboxPolicy":{"type":"readOnly"}});
    for k in ["model", "effort"] {
        if let Some(v) = body
            .get(k)
            .or_else(|| doc.get(k))
            .or_else(|| row.get(k))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            overrides[k] = json!(v);
            if k == "model" {
                params[k] = json!(v);
            }
        }
    }
    (params, overrides)
}
pub(crate) async fn answer(
    runtime: &agentsdock_providers::codex::runtime::Runtime,
    thread: &str,
    body: &Value,
    overrides: Value,
    token: &CancellationToken,
    progress: Option<(&Arc<ServiceState>, &str, &str)>,
) -> std::result::Result<String, &'static str> {
    let mut pending = runtime
        .begin_turn(
            thread,
            vec![json!({"type":"text","text":body["question"]})],
            overrides,
            true,
            None,
        )
        .map_err(|_| "start")?;
    let turn = pending.accept().await.map_err(|_| "accept")?;
    let result = async {
        let mut answer = String::new();
        let mut activity = Vec::new();
        let mut last = None;
        let turn_id = turn.snapshot().map_err(|_| "snapshot")?.turn_id;
        loop {
            let notification = tokio::select! {
                _=token.cancelled()=>{
                    let _=tokio::time::timeout(Duration::from_secs(10),turn.interrupt()).await;
                    return Err("cancelled")
                },
                event=turn.next()=>event.map_err(|_|"stream")?
            };
            let event = &notification.value;
            let params = &event["params"];
            if params["threadId"] != thread {
                continue;
            }
            if let Some((state, id, req)) = progress
                && params["turnId"] == turn_id
                && update(&mut activity, event)
                && (event["method"] == "item/completed"
                    || last.is_none_or(|t: std::time::Instant| {
                        t.elapsed() >= Duration::from_millis(120)
                    }))
            {
                let _ = apply(
                    state.clone(),
                    id.into(),
                    Action::Progress(req.into(), json!(activity)),
                )
                .await;
                last = Some(std::time::Instant::now());
            }
            match event["method"].as_str() {
                Some("item/completed") if params["turnId"] == turn_id => {
                    let item = &params["item"];
                    if item["type"] == "agentMessage"
                        && item["phase"] != "commentary"
                        && let Some(text) = item["text"].as_str()
                    {
                        answer = text.into();
                    }
                }
                Some("turn/completed") if params["turn"]["id"] == turn_id => {
                    if params["turn"]["status"] != "completed" || answer.trim().is_empty() {
                        return Err("completion");
                    }
                    return Ok(answer);
                }
                _ => (),
            }
        }
    }
    .await;
    turn.close();
    result
}

// Preserve item order and replace streamed fragments with the authoritative
// completed item. Only display text emitted by the native client.
fn update(items: &mut Vec<Value>, event: &Value) -> bool {
    let p = &event["params"];
    let item = &p["item"];
    let Some(id) = item["id"]
        .as_str()
        .or_else(|| p["itemId"].as_str())
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let completed = event["method"] == "item/completed";
    let (kind, text) = match event["method"].as_str() {
        Some("item/started" | "item/completed") => match item["type"].as_str() {
            Some("agentMessage") => (
                if item["phase"] == "commentary" {
                    "commentary"
                } else {
                    "answer"
                },
                item["text"].as_str().unwrap_or_default().to_owned(),
            ),
            Some("reasoning") => (
                "reasoning_summary",
                item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            Some("commandExecution") => (
                "tool",
                item["command"].as_str().unwrap_or_default().to_owned(),
            ),
            _ => return false,
        },
        Some("item/agentMessage/delta") => {
            ("answer", p["delta"].as_str().unwrap_or_default().to_owned())
        }
        Some("item/reasoning/summaryTextDelta") => (
            "reasoning_summary",
            p["delta"].as_str().unwrap_or_default().to_owned(),
        ),
        _ => return false,
    };
    if let Some(old) = items.iter_mut().find(|v| v["id"] == id) {
        if completed {
            old["kind"] = json!(kind);
            old["status"] = json!("completed");
            if !text.is_empty() {
                old["text"] = json!(text);
            }
        } else if let Value::String(s) = &mut old["text"] {
            s.push_str(&text);
        }
    } else {
        items.push(json!({"id":id,"kind":kind,"text":text,"status":if completed{"completed"}else{"running"}}));
    }
    true
}
#[test]
fn native_items_preserve_order_and_replace_deltas() {
    let mut items = vec![];
    for event in [
        json!({"method":"item/reasoning/summaryTextDelta","params":{"itemId":"r","delta":"summary"}}),
        json!({"method":"item/started","params":{"item":{"type":"agentMessage","phase":"commentary","id":"a"}}}),
        json!({"method":"item/agentMessage/delta","params":{"itemId":"a","delta":"work"}}),
        json!({"method":"item/completed","params":{"item":{"type":"agentMessage","phase":"commentary","id":"a","text":"working"}}}),
    ] {
        assert!(update(&mut items, &event));
    }
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["text"], "summary");
    assert_eq!(items[1]["kind"], "commentary");
    assert_eq!(items[1]["text"], "working");
}
pub(super) async fn adopt(
    state: &ServiceState,
    row: &Value,
    thread: &str,
) -> std::result::Result<(), &'static str> {
    use agentsdock_providers::codex::persistence::Binding;
    let scope = if row["codex_provider"] == "custom" {
        Binding::parse(&json!({"binding":row["codex_provider_binding"],"credential_id":row["codex_provider_revision"]})).map_err(|_|"binding")?
    } else {
        Binding::normal()
    };
    let ledger = state
        .codex_connections
        .as_ref()
        .ok_or("store")?
        .store()
        .persistence_ledger();
    let fork = thread.to_owned();
    if !tokio::task::spawn_blocking(move || ledger.resolve(&fork, &scope))
        .await
        .map_err(|_| "ledger")?
        .map_err(|_| "resolve")?
    {
        return Err("adoption");
    }
    Ok(())
}
