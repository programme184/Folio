//! Exactly one receiver per provider generation. A request is answerable
//! only while both the original server request and the same native turn live.
use super::{
    ServiceState,
    session_creation::timestamp,
    session_metadata::{error, response},
    turn_queue,
};
use agentsdock_providers::codex::{ServerRequest, ServerRequests};
use agentsdock_sessions::registry::Result;
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};
struct Item {
    session: String,
    run: String,
    public: Value,
    request: ServerRequest,
}
#[derive(Default)]
pub(crate) struct Pending(Mutex<BTreeMap<String, Item>>);
impl Pending {
    pub(crate) fn list(&self, s: &ServiceState, id: &str) -> Vec<Value> {
        let mut map = self.0.lock().unwrap();
        map.retain(|_, v| v.request.active());
        let mut list = map
            .values()
            .filter(|v| v.session == id && s.turn_control.tool_active(id, &v.run))
            .map(|v| v.public.clone())
            .collect::<Vec<_>>();
        list.sort_by(|a, b| a["created_at"].as_str().cmp(&b["created_at"].as_str()));
        list
    }
    pub(crate) fn clear(&self, id: &str, run: &str) {
        self.0
            .lock()
            .unwrap()
            .retain(|_, v| v.session != id || v.run != run)
    }
}
pub(crate) fn listen(state: Weak<ServiceState>, mut stream: ServerRequests) {
    tokio::spawn(async move {
        while let Some(request) = stream.next().await {
            let Some(s) = state.upgrade() else { break };
            let _ = receive(&s, request).await;
        }
    });
}
fn matches(s: &ServiceState, id: &str, row: &Value, r: &ServerRequest) -> bool {
    let p = r.params();
    let (Some(thread), Some(turn)) = (p["threadId"].as_str(), p["turnId"].as_str()) else {
        return false;
    };
    row["archived"] != true
        && r.active()
        && s.codex_manager
            .as_ref()
            .is_some_and(|m| m.matches_turn(id, row, thread, turn))
}
async fn receive(s: &ServiceState, r: ServerRequest) -> Result<()> {
    // The preview's "never" approval policy must not be escalated via a dialog.
    if !matches!(
        r.method(),
        "item/tool/requestUserInput" | "mcpServer/elicitation/request"
    ) || r.params().to_string().len() > 65536
    {
        return Ok(());
    }
    let rows = s.sessions.snapshot().await?;
    let mut candidates = rows
        .records
        .iter()
        .filter(|(id, row)| matches(s, id, row, &r));
    let Some((id, _)) = candidates.next() else {
        return Ok(());
    };
    if candidates.next().is_some() {
        return Ok(());
    }
    let Some(run) = s.turn_control.current_run(id) else {
        return Ok(());
    };
    let Some(gates) = &s.turn_receipts else {
        return Ok(());
    };
    let _guard = gates.lifecycle(id).await?;
    if !s.turn_control.tool_active(id, &run)
        || !s
            .sessions
            .snapshot()
            .await?
            .records
            .get(id)
            .is_some_and(|row| matches(s, id, row, &r))
    {
        return Ok(());
    }
    let key = uuid::Uuid::new_v4().simple().to_string();
    let ts = timestamp()?;
    let p = r.params();
    let public = json!({"id":key,"session_id":id,"thread_id":p["threadId"],"turn_id":p["turnId"],"item_id":p["itemId"],"method":r.method(),"params":p,"created_at":ts,"auto_resolution_ms":null});
    let event = json!({"id":uuid::Uuid::new_v4().simple().to_string(),"ts":ts,"run_id":run,"type":"codex_interaction_requested","interaction":public});
    let pending = &s.codex_observations.pending.0;
    {
        let mut map = pending.lock().unwrap();
        map.retain(|_, v| v.request.active());
        if map.len() >= 128 {
            return Ok(());
        }
        map.insert(
            key.clone(),
            Item {
                session: id.clone(),
                run,
                request: r,
                public,
            },
        );
    }
    if let Err(e) = turn_queue::publish(s, id, event).await {
        pending.lock().unwrap().remove(&key);
        return Err(e);
    }
    Ok(())
}
fn validate(r: &ServerRequest, v: &Value) -> Result<Value> {
    let bad = || error(400, "Invalid Codex interaction response");
    let m = v.as_object().ok_or_else(bad)?;
    match r.method() {
        "item/tool/requestUserInput" if m.len() == 1 => {
            let questions = r.params()["questions"].as_array().ok_or_else(bad)?;
            let answers = v["answers"].as_object().ok_or_else(bad)?;
            for (key, answer) in answers {
                if !questions.iter().any(|q| q["id"] == key.as_str())
                    || answer.as_object().is_none_or(|a| a.len() != 1)
                    || answer["answers"].as_array().is_none_or(|a| {
                        a.len() > 20
                            || a.iter()
                                .any(|s| s.as_str().is_none_or(|t| t.chars().count() > 8000))
                    })
                {
                    return Err(bad());
                }
            }
            Ok(v.clone())
        }
        "mcpServer/elicitation/request"
            if m.keys().all(|k| matches!(k.as_str(), "action" | "content")) =>
        {
            match v["action"].as_str() {
                Some("accept") if v["content"].is_object() => Ok(v.clone()),
                Some("decline" | "cancel") => Ok(json!({"action":v["action"],"content":null})),
                _ => Err(bad()),
            }
        }
        _ => Err(bad()),
    }
}
pub(crate) async fn resolve(
    State(s): State<Arc<ServiceState>>,
    Path((id, key)): Path<(String, String)>,
    Json(b): Json<Value>,
) -> Response {
    response(
        tokio::spawn(answer(s, id, key, b))
            .await
            .unwrap_or_else(|_| Err(error(503, "Codex interaction unavailable"))),
    )
}
async fn answer(s: Arc<ServiceState>, id: String, key: String, b: Value) -> Result<Value> {
    let stale = || error(409, "Codex interaction no longer active");
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(stale)?
        .lifecycle(&id)
        .await?;
    let rows = s.sessions.snapshot().await?;
    let row = rows.records.get(&id).ok_or_else(stale)?;
    let (item, reply) = {
        let mut map = s.codex_observations.pending.0.lock().unwrap();
        let item = map
            .get(&key)
            .filter(|v| {
                v.session == id
                    && s.turn_control.tool_active(&id, &v.run)
                    && matches(&s, &id, row, &v.request)
            })
            .ok_or_else(stale)?;
        let reply = validate(&item.request, &b["response"])?;
        (map.remove(&key).ok_or_else(stale)?, reply)
    };
    let ts = timestamp()?;
    item.request.respond(reply).await.map_err(|_| stale())?;
    turn_queue::publish(&s,&id,json!({"id":uuid::Uuid::new_v4().simple().to_string(),"ts":ts,"type":"codex_interaction_resolved","interaction_id":key,"request_method":item.public["method"],"resolution":"responded","run_id":item.run})).await?;
    Ok(json!({"interaction":item.public}))
}
