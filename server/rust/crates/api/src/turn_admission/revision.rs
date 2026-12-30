//! Keep edits anchored to the original turn. Only a follow-up reaches Codex.
use super::*;
use crate::{native_turn_events, session_creation, session_metadata, turn_queue};

pub async fn patch(
    State(s): State<Arc<ServiceState>>,
    Path((id, target)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    session_metadata::response(
        tokio::spawn(revise(s, id, target, body))
            .await
            .map_err(|_| error(503, "Prompt revision interrupted"))
            .and_then(|r| r),
    )
}
fn editable(e: &Value) -> bool {
    e["type"] == "turn_started"
        && e["purpose"].is_null()
        && e["shared_chat_id"].is_null()
        && e["provider_generated"] != true
        && e["prompt_revision_reply"] != true
}
async fn revise(
    s: Arc<ServiceState>,
    id: String,
    target: String,
    mut body: Value,
) -> Result<Value, Error> {
    let fields = body
        .as_object()
        .ok_or_else(|| error(422, "Expected a prompt revision"))?;
    if fields.keys().any(|k| {
        !matches!(
            k.as_str(),
            "prompt" | "file_ids" | "client_capabilities" | "chat_references" | "team_references"
        )
    }) {
        return Err(error(422, "Unexpected prompt revision field"));
    }
    let text = body["prompt"]
        .as_str()
        .filter(|p| !p.contains('\0') && p.chars().count() <= 100000)
        .ok_or_else(|| error(422, "Invalid prompt"))?
        .to_owned();
    let reply =
        !text.trim().is_empty() || body["file_ids"].as_array().is_some_and(|v| !v.is_empty());
    body["client_request_id"] = json!(uuid::Uuid::new_v4().simple().to_string());
    let mut request = normalize(body, true)?;
    request["prompt_revision_reply"] = json!(true);
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(|| error(503, "Prompt revision unavailable"))?
        .lifecycle(&id)
        .await?;
    if !s.sessions.snapshot().await?.records.contains_key(&id) {
        return Err(error(404, "session not found"));
    }
    let snap = native_turn_events::snapshot_under_gate(&s, &id, 0)
        .await
        .ok_or_else(|| error(409, "Chat unavailable for editing"))?;
    validate_preferences(&snap.row, &request)?;
    crate::inbox::references::plan(&s, &id, &request, reply).await?;
    let original = snap
        .events
        .iter()
        .find(|e| e["id"] == target && editable(e))
        .ok_or_else(|| error(409, "No editable user message at this event"))?;
    for key in request["file_ids"].as_array().into_iter().flatten() {
        if !crate::workspace::files::owns(&snap.events, &id, key.as_str().unwrap_or("")) {
            return Err(error(404, "Attachment not found in session"));
        }
    }
    let queue = turn_queue::fold(&snap.events)?;
    let proof=turn_queue::publish(&s,&id,json!({
        "type":"prompt_revised","id":uuid::Uuid::new_v4().simple().to_string(),"ts":session_creation::timestamp()?,
        "run_id":original["run_id"],"backend":original["backend"],"replaces_prompt_event_id":target,
        "replaces_prompt_event_seq":original["seq"],"replaces_prompt_event_ts":original["ts"],
        "replaces_prompt_run_id":original["run_id"],"replaces_prompt_backend":original["backend"],
        "prompt":text,"file_ids":request["file_ids"],"chat_references":request["chat_references"],"team_references":[]
    })).await?;
    let event = proof
        .iter()
        .next()
        .ok_or_else(|| error(503, "Prompt revision unavailable"))?;
    if reply {
        if queue.busy || s.turn_control.is_active(&id) || !queue.pending.is_empty() {
            turn_queue::enqueue(&s, &id, &queue, &request, &snap.row).await?;
            turn_queue::wake(s.clone(), id);
        } else {
            launch(s.clone(), &id, &snap.row, &request, None).await?;
        }
    }
    Ok(json!({"event":event,"reply_started":reply}))
}
