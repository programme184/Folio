//! Native FIFO derived from the same committed journal as send receipts.
use super::{ServiceState, native_turn_events, session_creation, turn_admission};
use agentsdock_chat::delivery::{Events, Journal};
use agentsdock_execution::receipts::Acceptance;
use agentsdock_sessions::registry::Error;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{future::Future, pin::Pin, sync::Arc};

const LIMIT: usize = 64;

#[derive(Default)]
pub(crate) struct Queue {
    pub pending: Vec<Value>,
    pub busy: bool,
    pub paused: bool,
}
pub(crate) fn event_type(event: &Value) -> bool {
    matches!(
        event["type"].as_str(),
        Some("turn_queued" | "turn_unqueued" | "turn_queue_updated" | "turn_queue_reordered")
    )
}
pub(crate) fn fold(events: &[Value]) -> Result<Queue, Error> {
    let mut queue = Queue::default();
    for event in events {
        if event["forked"] == true {
            continue;
        }
        let id = &event["queued_id"];
        match event["type"].as_str() {
            Some("turn_queued") => {
                if queue.pending.len() == LIMIT
                    || id.as_str().is_none_or(str::is_empty)
                    || event["client_request_id"]
                        .as_str()
                        .is_none_or(str::is_empty)
                    || !event["prompt"].is_string()
                    || event["position"].as_u64() != Some(queue.pending.len() as u64 + 1)
                    || queue
                        .pending
                        .iter()
                        .any(|queued| queued["queued_id"] == *id)
                {
                    return Err(error(503, "native queue journal requires recovery"));
                }
                queue.pending.push(event.clone());
            }
            Some("turn_queue_updated") => {
                let item = queue
                    .pending
                    .iter_mut()
                    .find(|item| item["queued_id"] == *id)
                    .ok_or_else(|| error(503, "native queue edit identity is uncertain"))?;
                let revision = item["message_revision"].as_u64().unwrap_or(0);
                if revision.checked_add(1) != event["message_revision"].as_u64()
                    || !turn_admission::valid_prompt(&event["prompt"])
                {
                    return Err(error(503, "native queue edit revision is uncertain"));
                }
                item["prompt"] = event["prompt"].clone();
                item["chat_references"] = event["chat_references"].clone();
                item["chat_route_revision"] = event["chat_route_revision"].clone();
                item["message_revision"] = event["message_revision"].clone();
            }
            Some("turn_queue_reordered") => {
                let positions = event["positions"]
                    .as_array()
                    .filter(|p| p.len() == queue.pending.len())
                    .ok_or_else(|| error(503, "native queue order is uncertain"))?;
                let mut ordered = Vec::with_capacity(positions.len());
                for (index, position) in positions.iter().enumerate() {
                    let old = queue
                        .pending
                        .iter()
                        .position(|item| item["queued_id"] == position["queued_id"])
                        .ok_or_else(|| error(503, "native queue order identity is uncertain"))?;
                    if position["position"].as_u64() != Some(index as u64 + 1) {
                        return Err(error(503, "native queue positions are uncertain"));
                    }
                    ordered.push(queue.pending.remove(old));
                }
                queue.pending = ordered;
            }
            Some("turn_started" | "turn_unqueued") => {
                if !id.is_null() {
                    let Some(index) = queue
                        .pending
                        .iter()
                        .position(|queued| queued["queued_id"] == *id)
                    else {
                        return Err(error(503, "native queue ownership is uncertain"));
                    };
                    if event["type"] == "turn_started"
                        && event["client_request_id"] != queue.pending[index]["client_request_id"]
                    {
                        return Err(error(503, "native queue launch identity differs"));
                    }
                    queue.pending.remove(index);
                }
                if event["type"] == "turn_started" {
                    queue.busy = true;
                    queue.paused = false;
                }
            }
            Some("turn_finished") => {
                queue.busy = false;
                queue.paused = event["stopped"] == true
                    && event["recovered_after_restart"] != true
                    && event["interrupted_by_shutdown"] != true;
            }
            _ => {}
        }
    }
    Ok(queue)
}

impl Queue {
    pub(crate) fn public(&self) -> Vec<Value> {
        self.pending.iter().enumerate().map(|(index, event)| json!({
            "queued_id":event["queued_id"],"position":index+1,"prompt":event["prompt"],"file_ids":event["file_ids"],
            "backend":event["backend"],"model":event["model"],"effort":event["effort"],
            "queued_at":event["ts"],"paused":self.paused,"chat_references":event["chat_references"],
            "message_revision":event["message_revision"].as_u64().unwrap_or(0),
        })).collect()
    }
}

fn error(status: u16, message: &str) -> Error {
    Error {
        status,
        message: message.into(),
    }
}

/// Requires the same chat lifecycle gate as receipt admission. Prefer the
/// live writer; a just-finished writer can be reopened without input replay.
pub(crate) async fn publish(state: &ServiceState, id: &str, event: Value) -> Result<Events, Error> {
    publish_batch(state, id, vec![event]).await
}
pub(crate) async fn publish_batch(
    state: &ServiceState,
    id: &str,
    mut events: Vec<Value>,
) -> Result<Events, Error> {
    // Both live delivery and cold replay require a backend on every native
    // application event, including alerts emitted between provider turns.
    for event in &mut events {
        let fields = event
            .as_object_mut()
            .ok_or_else(|| error(422, "Invalid native event"))?;
        fields.entry("backend").or_insert_with(|| json!("codex"));
    }
    if let Some(journal) = state.turn_control.journal(id) {
        match journal.append_wait(events.clone()).await {
            Ok(receipt) => {
                return receipt
                    .wait()
                    .await
                    .map_err(|_| error(503, "native queue write requires recovery"));
            }
            Err(agentsdock_chat::delivery::Error::Closed) => {}
            Err(_) => return Err(error(503, "native queue write unavailable")),
        }
    }
    let journal = Journal::open(state.ownership.clone(), id.into())
        .await
        .map_err(|_| error(503, "native queue journal unavailable"))?;
    native_turn_events::observe(state.events.clone(), id.into(), &journal);
    let result = async {
        journal
            .append_wait(events)
            .await
            .map_err(|_| error(503, "native queue write unavailable"))?
            .wait()
            .await
            .map_err(|_| error(503, "native queue write requires recovery"))
    }
    .await;
    journal
        .close()
        .await
        .map_err(|_| error(503, "native queue journal requires recovery"))?;
    result
}

pub(crate) async fn enqueue(
    state: &ServiceState,
    id: &str,
    queue: &Queue,
    request: &Value,
    row: &Value,
) -> Result<Acceptance, Error> {
    if queue.pending.len() >= LIMIT {
        return Err(error(409, "native queue is full"));
    }
    let queued = uuid::Uuid::new_v4().simple().to_string();
    let position = queue.pending.len() + 1;
    let plan = crate::inbox::references::plan(state, id, request, true).await?;
    let routes = &plan.selected;
    let proof = publish(state, id, json!({
        "type":"turn_queued","backend":row["backend"],"id":uuid::Uuid::new_v4().simple().to_string(),
        "ts":session_creation::timestamp()?,"queued_id":queued,"position":position,
        "skill_selection":request["skill_selection"],"chat_references":request["chat_references"],"chat_route_revision":crate::inbox::references::revision(&routes),
        "purpose":request["purpose"],
        "prompt_revision_reply":request["prompt_revision_reply"]==true,
        "client_request_id":request["client_request_id"],"prompt":request["prompt"],"file_ids":request["file_ids"],
        "model":row["model"],"effort":row["effort"]
    })).await?;
    if let Err(cause) = plan.commit(state).await {
        publish(state,id,json!({"type":"turn_unqueued","backend":"codex",
            "id":uuid::Uuid::new_v4().simple().to_string(),"ts":session_creation::timestamp()?,"queued_id":queued})).await?;
        return Err(cause);
    }
    Ok(Acceptance::new(
        json!({"queued":true,"queued_id":queued,"position":position}),
        proof,
    ))
}

pub(crate) fn wake(state: Arc<ServiceState>, id: String) {
    tokio::spawn(promote(state, id, None));
}

/// Before admitting HTTP requests, settle runs whose application owner died.
/// This records a local interruption, without claiming that Codex completed
/// the turn, changing its native identity, or submitting its prompt again.
pub async fn recover_started(state: &ServiceState) {
    let Some(receipts) = state.turn_receipts.as_ref() else {
        return;
    };
    let Ok(rows) = state.sessions.snapshot().await else {
        return;
    };
    for (id, row) in rows.records.iter() {
        if !native_turn_events::enabled(state, row)
            || (row["backend"] == "codex" && !row["session_id"].is_string())
        {
            continue;
        }
        let recovered = async {
            let _gate = receipts.lifecycle(id).await?;
            let snap = native_turn_events::snapshot_under_gate(state, id, 0)
                .await
                .ok_or_else(|| error(503, "native restart journal is unavailable"))?;
            if !fold(&snap.events)?.busy {
                return Ok(false);
            }
            let started = snap
                .events
                .iter()
                .rev()
                .find(|event| event["type"] == "turn_started")
                .ok_or_else(|| error(503, "native restart run is unavailable"))?;
            publish(
                state,
                id,
                json!({
                    "type": "turn_finished",
                    "backend": started["backend"],
                    "transport": started["transport"],
                    "id": uuid::Uuid::new_v4().simple().to_string(),
                    "ts": session_creation::timestamp()?,
                    "run_id": started["run_id"],
                    "provider_thread_id": started["provider_thread_id"],
                    "stopped": true,
                    "recovered_after_restart": true,
                }),
            )
            .await?;
            Ok::<_, Error>(true)
        }
        .await;
        match recovered {
            Ok(true) => native_turn_events::persist_agent_tip(state, id).await,
            Ok(false) => {}
            Err(failure) => eprintln!(
                "Native restart recovery for {id} remains pending: {}",
                failure.message
            ),
        }
    }
}

pub fn resume(state: Arc<ServiceState>) {
    if state.turn_receipts.is_none() {
        return;
    }
    tokio::spawn(async move {
        let Ok(snapshot) = state.sessions.snapshot().await else {
            return;
        };
        for (id, row) in snapshot.records.iter() {
            if state.events.closed() {
                break;
            }
            if native_turn_events::enabled(&state, row)
                && (row["backend"] != "codex" || row["session_id"].is_string())
            {
                let _ = promote(state.clone(), id.clone(), None).await;
            }
        }
    });
}

fn promote(
    state: Arc<ServiceState>,
    id: String,
    requested: Option<String>,
) -> Pin<Box<dyn Future<Output = Result<Option<Value>, Error>> + Send>> {
    Box::pin(async move {
        let _gate = state.control.barrier.read().await;
        if state.events.closed() || state.control.restarting() {
            return Err(error(503, "native queue is shutting down"));
        }
        let receipts = state
            .turn_receipts
            .as_ref()
            .ok_or_else(|| error(503, "native queue unavailable"))?;
        let _gate = receipts.lifecycle(&id).await?;
        if state.events.closed() {
            return Err(error(503, "native queue is shutting down"));
        }
        let mut snap = native_turn_events::snapshot_under_gate(&state, &id, 0)
            .await
            .ok_or_else(|| error(503, "native queue journal unavailable"))?;
        let mut queue = fold(&snap.events)?;
        // A provider delivery requires its own ledger claim. Never promote
        // its body as a user prompt, including after a crash or Run Now.
        if queue
            .pending
            .iter()
            .find(|item| requested.as_ref().is_none_or(|k| item["queued_id"] == *k))
            .is_some_and(is_delivery)
        {
            return Err(error(409, "Cross-chat delivery requires its ledger owner"));
        }
        let mut interrupted = false;
        if queue.busy || state.turn_control.is_active(&id) {
            let Some(target) = &requested else {
                return Ok(None);
            };
            if !queue
                .pending
                .iter()
                .any(|item| item["queued_id"] == target.as_str())
            {
                return Err(error(404, "queued turn not found"));
            }
            interrupted = state.turn_control.interrupt_for_queue(&id).await?;
            snap = native_turn_events::snapshot_under_gate(&state, &id, 0)
                .await
                .ok_or_else(|| error(503, "native queue journal unavailable after Stop"))?;
            queue = fold(&snap.events)?;
            if queue.busy {
                return Err(error(409, "the previous run still requires recovery"));
            }
        }
        let item = if let Some(requested) = requested {
            Some(
                queue
                    .pending
                    .iter()
                    .find(|item| item["queued_id"] == requested)
                    .ok_or_else(|| error(404, "queued turn not found"))?,
            )
        } else if !queue.paused {
            queue.pending.first()
        } else {
            None
        };
        let Some(item) = item else {
            if !queue.paused && queue.pending.is_empty() {
                crate::inbox::wake::idle(&state, &id, &snap.row, &snap.events).await?;
            }
            return Ok(None);
        };
        if is_delivery(item) {
            return Err(error(409, "Cross-chat delivery requires its ledger owner"));
        }
        let (_, mut result) = turn_admission::launch(
            state.clone(),
            &id,
            &snap.row,
            item,
            item["queued_id"].as_str(),
        )
        .await?;
        result["ok"] = json!(true);
        result["queued_id"] = item["queued_id"].clone();
        result["interrupted"] = json!(interrupted);
        Ok(Some(result))
    })
}

fn is_delivery(item: &Value) -> bool {
    item["purpose"] == "cross_chat_handoff_delivery"
        || item["cross_chat_envelope_id"].is_string()
        || item["cross_chat_exchange_id"].is_string()
}
fn response(result: Result<Value, Error>) -> Response {
    match result {
        Ok(body) => Json(body).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":e.message})),
        )
            .into_response(),
    }
}

pub async fn run_now(
    State(state): State<Arc<ServiceState>>,
    Path((id, queued)): Path<(String, String)>,
) -> Response {
    response(
        tokio::spawn(promote(state, id, Some(queued)))
            .await
            .unwrap_or_else(|_| Err(error(503, "native queue worker stopped")))
            .and_then(|value| value.ok_or_else(|| error(409, "queued turn not started"))),
    )
}

pub async fn remove(
    State(state): State<Arc<ServiceState>>,
    Path((id, queued)): Path<(String, String)>,
) -> Response {
    async fn execute(state: &ServiceState, id: &str, queued: &str) -> Result<Value, Error> {
        let receipts = state
            .turn_receipts
            .as_ref()
            .ok_or_else(|| error(503, "native queue unavailable"))?;
        let _gate = receipts.lifecycle(id).await?;
        let snap = native_turn_events::snapshot_under_gate(state, id, 0)
            .await
            .ok_or_else(|| error(503, "native queue journal unavailable"))?;
        let queue = fold(&snap.events)?;
        if queue
            .pending
            .iter()
            .any(|q| q["queued_id"] == queued && is_delivery(q))
        {
            return Err(error(409, "Use Skip for a cross-chat delivery"));
        }
        if !queue.pending.iter().any(|item| item["queued_id"] == queued) {
            return Err(error(404, "queued turn not found"));
        }
        publish(state, id, json!({
            "type":"turn_unqueued","backend":"codex","id":uuid::Uuid::new_v4().simple().to_string(),
            "ts":session_creation::timestamp()?,"queued_id":queued
        })).await?;
        Ok(json!({"ok":true,"queued_id":queued}))
    }
    response(
        tokio::spawn(async move { execute(&state, &id, &queued).await })
            .await
            .unwrap_or_else(|_| Err(error(503, "native queue worker stopped"))),
    )
}

pub async fn edit(
    State(state): State<Arc<ServiceState>>,
    Path((id, queued)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    update(state, id, queued, body, false).await
}

pub async fn reorder(
    State(state): State<Arc<ServiceState>>,
    Path((id, queued)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    update(state, id, queued, body, true).await
}

async fn update(
    state: Arc<ServiceState>,
    id: String,
    queued: String,
    body: Value,
    reorder: bool,
) -> Response {
    response(tokio::spawn(async move {
        let receipts = state.turn_receipts.as_ref().ok_or_else(|| error(503, "native queue unavailable"))?;
        let _gate = receipts.lifecycle(&id).await?;
        let snap = native_turn_events::snapshot_under_gate(&state, &id, 0).await
            .ok_or_else(|| error(503, "native queue journal unavailable"))?;
        let queue = fold(&snap.events)?;
        let index = queue.pending.iter().position(|item| item["queued_id"] == queued)
            .ok_or_else(|| error(404, "queued turn not found"))?;
        if is_delivery(&queue.pending[index]){return Err(error(409,"Cross-chat deliveries cannot be edited or moved"))}
        let fields = body.as_object().ok_or_else(|| error(422, "invalid queue update"))?;
        let mut authorization = crate::inbox::references::Plan::default();
        let mut event = if reorder {
            if fields.keys().any(|key| !["direction","expected_adjacent_queued_id"].contains(&key.as_str())) {
                return Err(error(422,"invalid queue move"));
            }
            let other = match body["direction"].as_str() {
                Some("up") => index.checked_sub(1),
                Some("down") => Some(index + 1).filter(|i| *i < queue.pending.len()),
                _ => return Err(error(422,"invalid queue move direction")),
            }.ok_or_else(|| error(409,"queued turn cannot move further"))?;
            if body.get("expected_adjacent_queued_id").is_some_and(|expected| expected != &queue.pending[other]["queued_id"]) {
                return Err(error(409,"the queue changed before this move"));
            }
            let mut ordered: Vec<_> = queue.pending.iter().map(|item| &item["queued_id"]).collect();
            ordered.swap(index, other);
            let positions: Vec<_> = ordered.into_iter().enumerate().map(|(i, id)| json!({"queued_id":id,"position":i+1})).collect();
            json!({"type":"turn_queue_reordered","positions":positions})
        } else {
            if fields.iter().any(|(key, value)| match key.as_str() {
                "prompt" | "expected_message_revision" => false,
                "chat_references"=>!value.is_array(),
                "file_ids" | "team_references" => !value.as_array().is_some_and(Vec::is_empty),
                "client_capabilities" => !value.as_array().is_some_and(|values| values.len() <= 16 && values.iter().all(Value::is_string)),
                _ => true,
            }) || !turn_admission::valid_prompt(&body["prompt"]) {
                return Err(error(422,"native queue edit supports ordinary text only"));
            }
            let previous=&queue.pending[index];
            if !previous["purpose"].is_null() && body["chat_references"].as_array().is_some_and(|a|!a.is_empty()){
                return Err(error(409,"Only regular queued messages accept chat mentions"));
            }
            authorization=crate::inbox::references::plan(&state,&id,&body,true).await?;
            let routes=&authorization.selected;
            let revision = queue.pending[index]["message_revision"].as_u64().unwrap_or(0);
            if let Some(expected) = fields.get("expected_message_revision") {
                if expected.as_u64().is_none() {
                    return Err(error(422,"invalid queue message revision"));
                }
                if expected.as_u64() != Some(revision) {
                    return Err(error(409,"the queued message changed before this edit"));
                }
            }
            if revision > u64::MAX-2 { return Err(error(503,"native queue revision exhausted")); }
            json!({"type":"turn_queue_updated","queued_id":queued,"prompt":body["prompt"],"chat_references":body["chat_references"],"chat_route_revision":crate::inbox::references::revision(routes),
                   "message_revision":revision.checked_add(1).ok_or_else(|| error(503,"native queue revision exhausted"))?})
        };
        event["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
        event["ts"] = json!(session_creation::timestamp()?);
        event["backend"] = json!("codex");
        publish(&state, &id, event).await?;
        if let Err(cause)=authorization.commit(&state).await {
            // Restore the prior text and pinned grants without rewinding the revision counter.
            let old=&queue.pending[index];
            publish(&state,&id,json!({"type":"turn_queue_updated","backend":"codex",
                "id":uuid::Uuid::new_v4().simple().to_string(),"ts":session_creation::timestamp()?,
                "queued_id":queued,"message_revision":old["message_revision"].as_u64().unwrap_or(0)+2,
                "prompt":old["prompt"],"chat_references":old["chat_references"],
                "chat_route_revision":old["chat_route_revision"]})).await?;
            return Err(cause);
        }
        Ok(json!({"ok":true,"queued_id":queued}))
    }).await.unwrap_or_else(|_| Err(error(503, "native queue worker stopped"))))
}
