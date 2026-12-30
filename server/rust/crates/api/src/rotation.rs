//! Keep the Folio timeline while detaching an idle native Codex thread.
use super::{
    ServiceState,
    codex_controls::session,
    codex_runtime,
    native_turn_events::snapshot_under_gate,
    session_metadata::{error, response},
    turn_queue,
};
use agentsdock_sessions::{
    Mutation,
    provider_settings::restoration_parent,
    registry::{Command, Result},
};
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;

pub(super) async fn post(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    input: Option<Json<Value>>,
) -> Response {
    let body = input.map(|v| v.0).unwrap_or(Value::Null);
    response(
        tokio::spawn(rotate(s, id, body))
            .await
            .map_err(|_| error(503, "Rotation interrupted"))
            .and_then(|v| v),
    )
}
async fn rotate(s: Arc<ServiceState>, id: String, body: Value) -> Result<Value> {
    if !(body.is_null() || body.is_object())
        || !body["reason"].is_null()
            && !body["reason"]
                .as_str()
                .is_some_and(|v| v.chars().count() <= 500)
        || body.get("summary").is_some_and(|v| !v.is_boolean())
    {
        return Err(error(
            422,
            "Expected a boolean summary and a reason of at most 500 characters",
        ));
    }
    let reason = body["reason"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let summary = body["summary"] != false;
    let unavailable = || error(503, "Codex app-server unavailable");
    s.ownership.validate().map_err(|_| unavailable())?;
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(&id)
        .await?;
    let row = session(&s, &id).await?;
    if row["backend"] != "codex"
        || row["archived"] == true
        || s.turn_control.is_active(&id)
        || row["_codex_provider_pending"].is_object()
        || row["_codex_creation_pending"] == true
    {
        return Err(error(409, "Wait for an idle Codex chat before rotating"));
    }
    let manager = s.codex_manager.as_ref().ok_or_else(unavailable)?;
    let thread = restoration_parent(&row, "codex");
    if let Some(pending) = row.get("_codex_rotation_pending") {
        finish(&s, &id, pending).await?;
    } else if let Some(t) = thread.as_deref() {
        let snap = snapshot_under_gate(&s, &id, 0)
            .await
            .ok_or_else(|| error(409, "Chat journal unavailable"))?;
        let q = turn_queue::fold(&snap.events)?;
        if q.busy || !q.pending.is_empty() {
            return Err(error(409, "Wait for pending messages before rotating"));
        }
        let at = super::session_creation::timestamp()?;
        let handoff = reason
            .map(|r| format!("The user started a fresh Codex thread. Reason: {r}"))
            .unwrap_or_else(|| {
                "The user started a fresh Codex thread to leave an oversized one.".into()
            });
        let seed = summary.then(|| super::fork_memory::build(&row, t, &handoff, &snap.events));
        let hygiene = super::local_sessions::hygiene::snapshot(&s, &row, Some(t)).await;
        let count = super::compaction::count(&row, &snap.events);
        let mut history: Vec<_> = row["codex_rotated_threads"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| e.is_object())
            .cloned()
            .collect();
        history.push(json!({"thread_id":t,"rotated_at":at,"reason":reason,"rollout_bytes":hygiene["rollout_bytes"],"compaction_count":count}));
        history.drain(..history.len().saturating_sub(32));
        let context = if summary {
            " seeded with a handoff summary of this conversation."
        } else {
            " without carrying over provider context."
        };
        let why = reason.map(|v| format!(" Reason: {v}")).unwrap_or_default();
        let event = json!({"type":"codex_thread_rotated","id":uuid::Uuid::new_v4().simple().to_string(),"ts":at,"backend":"codex","old_thread_id":t,"reason":reason,"compaction_count":count,"rollout_bytes":hygiene["rollout_bytes"],"summary_included":summary,"message":format!("Started a fresh Codex thread. The next message opens a new provider thread{context}{why}")});
        let pending =
            json!({"after":snap.events.last().ok_or_else(unavailable)?["seq"],"event":event});
        let mut m = Mutation::default();
        m.remove.extend([
            "codex_instruction_hash",
            "codex_instruction_version",
            "codex_thread_status",
            "codex_compaction_count",
            "codex_thread_started_at",
            "_codex_hygiene_warned",
            "_active_codex_compactions",
            "codex_token_usage",
            "codex_token_usage_snapshot",
            "context_usage_snapshot",
        ]);
        let mut set = json!({"session_id":null,"codex_thread_id":null,"memory_seed":seed,"memory_seed_used":false,"codex_rotated_threads":history,"updated_at":at,"_codex_rotation_pending":pending,"context_usage_state":"cleared","_context_usage_generation":row["_context_usage_generation"].as_u64().unwrap_or_default().saturating_add(1)});
        if summary {
            set["memory_forked"] = json!(true);
            set["memory_fork_reason"] = json!(handoff)
        }
        if row["codex_goal"]["status"] == "active" {
            set["codex_goal"] = row["codex_goal"].clone();
            set["codex_goal"]["status"] = json!("paused")
        }
        m.set.extend(set.as_object().unwrap().clone());
        codex_runtime::unload(&s, &id, &row).await?;
        manager.rotate_idle(&id, &row, m).await?;
        finish(&s, &id, &pending).await?;
    }
    let mut out = codex_runtime::inspect(&s, &id, false).await?;
    if thread.is_some() || row["_codex_rotation_pending"].is_object() {
        s.events.publish(json!({"type":"provider_runtime_changed","runtime":"context_usage","session_id":id,"ephemeral":true,"backend":"codex","provider_session_id":null,"context_usage_state":"cleared","context_usage_snapshot":null,"context_usage":null,"usage_generation":out["usage_generation"]}));
    }
    out["rotated"] = json!(thread.is_some());
    out["rotated_thread_id"] = json!(thread);
    Ok(out)
}

// The registry and journal have independent commits. If interrupted, retry
// only the missing append at the recorded position, never a second rotation.
async fn finish(s: &ServiceState, id: &str, pending: &Value) -> Result<()> {
    let failure = || error(503, "Rotation history requires recovery");
    let after = pending["after"].as_u64().ok_or_else(failure)?;
    let event = &pending["event"];
    let journal = agentsdock_chat::delivery::Journal::open(s.ownership.clone(), id.into())
        .await
        .map_err(|_| failure())?;
    let tip = journal.tip().as_str().parse::<u64>().ok();
    journal.close().await.map_err(|_| failure())?;
    if tip == Some(after) {
        turn_queue::publish(s, id, event.clone()).await?;
    } else if !snapshot_under_gate(s, id, after).await.is_some_and(|v| {
        v.events
            .first()
            .is_some_and(|e| e["type"] == "codex_thread_rotated" && e["id"] == event["id"])
    }) {
        return Err(failure());
    }
    let mut m = Mutation::default();
    m.remove.push("_codex_rotation_pending");
    s.sessions
        .transact(
            Command::Patch {
                id: id.into(),
                mutation: m,
            },
            None,
        )
        .await?;
    Ok(())
}
