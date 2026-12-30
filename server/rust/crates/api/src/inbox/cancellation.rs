//! One queue identity is retired only after its ledger transition commits.
use super::*;
use crate::{native_turn_events, session_creation::timestamp, turn_queue};
use agentsdock_cross_chat as ledger;
use axum::{Json, http::StatusCode, response::IntoResponse};
use uuid::Uuid;
const PURPOSE: &str = "cross_chat_handoff_delivery";
const KEYS: [&str; 3] = [
    "cross_chat_envelope_id",
    "cross_chat_exchange_id",
    "cross_chat_exchange_leg_id",
];
pub(crate) const FIELDS: &[&str] = &[
    "message",
    "exchange_id",
    "cross_chat_exchange_id",
    "exchange_status",
    "exchange_max_legs",
    "exchange_used_legs",
    "exchange_remaining_legs",
    "exchange_expires_at",
    "exchange_error_code",
    "exchange_authorization_kind",
    "exchange_authorization_route_id",
    "exchange_initial_action",
    "requester_session_id",
    "responder_session_id",
    "requester_title",
    "responder_title",
    "exchange_leg_id",
    "cross_chat_exchange_leg_id",
    "exchange_leg_status",
    "exchange_leg_kind",
    "exchange_direction",
    "exchange_expects_reply",
    "exchange_ordinal",
    "source_session_id",
    "target_session_id",
    "source_title",
    "target_title",
    "queued_id",
    "queue_position",
    "target_run_id",
    "handoff_preview",
    "handoff_body_chars",
    "handoff_body_sha256",
    "handoff_body_truncated",
];
fn id(v: &Value) -> Result<&str> {
    v.as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| unavailable(()))
}
fn identity(item: &Value) -> Value {
    if item.is_array() {
        json!({"cross_chat_exchange_id":item[0]["id"],"cross_chat_exchange_leg_id":item[1]["id"]})
    } else {
        json!({"cross_chat_envelope_id":item["id"]})
    }
}
fn matches(entry: &Value, queued: &str, expected: &Value) -> bool {
    entry["queued_id"] == queued
        && entry["purpose"] == PURPOSE
        && KEYS.iter().all(|&k| entry[k] == expected[k])
}
fn base(kind: &str, msg: &str) -> Result<Value> {
    Ok(
        json!({"type":kind,"message":msg,"backend":"codex","id":Uuid::new_v4().simple().to_string(),"ts":timestamp()?}),
    )
}
fn lifecycle(item: &Value, owner: &str, rows: &Records) -> Result<Vec<Value>> {
    let label = |v: &Value| {
        rows.get(v.as_str().unwrap_or(""))
            .map(|r| title(r))
            .unwrap_or_else(|| "Untitled chat".into())
    };
    let preview = |e: &mut Value, r: &Value| {
        let body = r["body"].as_str().unwrap_or("");
        let len = body.chars().count();
        e["handoff_preview"] = json!(body.chars().take(4096).collect::<String>());
        e["handoff_body_chars"] = json!(len);
        e["handoff_body_sha256"] = json!(format!("{:x}", Sha256::digest(body.as_bytes())));
        e["handoff_body_truncated"] = json!(len > 4096);
        for (k, t) in [
            ("source_session_id", "source_title"),
            ("target_session_id", "target_title"),
        ] {
            e[k] = r[k].clone();
            e[t] = json!(label(&r[k]));
        }
        for k in ["queued_id", "queue_position", "target_run_id"] {
            e[k] = r[k].clone()
        }
    };
    if !item.is_array() {
        let public = handoff::envelope(item, rows, true);
        let paired = public["conversation_mode"] == "async_route_v1";
        let mut e = base(
            if paired {
                "chat_conversation_message_cancelled"
            } else {
                "cross_chat_handoff_cancelled"
            },
            "Cross-chat delivery was cancelled before target execution.",
        )?;
        e["handoff_id"] = item["id"].clone();
        e["cross_chat_envelope_id"] = item["id"].clone();
        e["handoff_status"] = json!("cancelled");
        e["handoff_action"] = item["action"].clone();
        e["handoff_authorization_kind"] = item["authorization_kind"].clone();
        e["handoff_authorization_route_id"] = item["authorization_route_id"].clone();
        for k in [
            "kind",
            "action",
            "message_id",
            "conversation_mode",
            "conversation_id",
        ] {
            e[k] = public[k].clone()
        }
        preview(&mut e, item);
        return Ok(vec![e]);
    }
    let (x, l) = (&item[0], &item[1]);
    let mut fields = json!({"exchange_id":x["id"],"cross_chat_exchange_id":x["id"],"requester_session_id":x["requester_session_id"],"responder_session_id":x["responder_session_id"],
        "requester_title":label(&x["requester_session_id"]),"responder_title":label(&x["responder_session_id"]),
        "exchange_remaining_legs":x["max_legs"].as_u64().unwrap_or(0).saturating_sub(x["used_legs"].as_u64().unwrap_or(0))});
    for k in [
        "status",
        "max_legs",
        "used_legs",
        "expires_at",
        "error_code",
        "authorization_kind",
        "authorization_route_id",
        "initial_action",
    ] {
        fields[format!("exchange_{k}")] = x[k].clone()
    }
    let mut events = vec![];
    if l["status"] == "cancelled" {
        let mut e = base(
            "cross_chat_exchange_leg_cancelled",
            "Cross-chat exchange delivery was cancelled before target execution.",
        )?;
        e.as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        e["exchange_leg_id"] = l["id"].clone();
        e["cross_chat_exchange_leg_id"] = l["id"].clone();
        e["exchange_leg_status"] = l["status"].clone();
        e["exchange_leg_kind"] = l["kind"].clone();
        e["exchange_direction"] = json!(if l["source_session_id"] == owner {
            "outgoing"
        } else {
            "incoming"
        });
        e["exchange_expects_reply"] = json!(truth(&l["expects_reply"]));
        e["exchange_ordinal"] = l["ordinal"].clone();
        preview(&mut e, l);
        events.push(e)
    }
    if x["status"] == "cancelled" {
        let mut e = base(
            "cross_chat_exchange_cancelled",
            x["error"]
                .as_str()
                .unwrap_or("Cross-chat exchange was cancelled."),
        )?;
        e.as_object_mut()
            .unwrap()
            .extend(fields.as_object_mut().unwrap().clone());
        events.push(e)
    }
    Ok(events)
}
async fn flush(s: &Arc<ServiceState>, item: Value) -> Result<usize> {
    let receipts = s.turn_receipts.as_ref().ok_or_else(|| unavailable(()))?;
    let (owners, delivery) = if item.is_array() {
        (
            [
                id(&item[0]["requester_session_id"])?,
                id(&item[0]["responder_session_id"])?,
            ],
            &item[1],
        )
    } else {
        (
            [
                id(&item["source_session_id"])?,
                id(&item["target_session_id"])?,
            ],
            &item,
        )
    };
    let mut remaining = 0;
    for owner in owners {
        let _gate = receipts.lifecycle(owner).await?;
        let rows = s.sessions.snapshot().await?.records;
        if !rows.contains_key(owner) {
            continue;
        }
        let snap = native_turn_events::snapshot_under_gate(s, owner, 0)
            .await
            .ok_or_else(|| unavailable(()))?;
        if delivery["target_session_id"] == owner {
            if let Some(run) = delivery["target_run_id"]
                .as_str()
                .filter(|_| delivery["status"] == "running")
                && snap.events.iter().any(|e| {
                    e["type"] == "turn_started"
                        && e["run_id"] == run
                        && e["cross_chat_exchange_id"] == item[0]["id"]
                        && e["cross_chat_exchange_leg_id"] == delivery["id"]
                })
            {
                s.turn_control.stop_exact(owner, run);
            }
            let queue = turn_queue::fold(&snap.events)?;
            remaining = queue.pending.len();
            let expected = identity(&item);
            if let Some(queued) = delivery["queued_id"].as_str()
                && queue.pending.iter().any(|q| matches(q, queued, &expected))
            {
                remaining -= 1;
                let skipped = delivery["error"] == "queued target delivery was skipped by the user";
                let mut evt = base(
                    "turn_unqueued",
                    if skipped {
                        "Skipped queued cross-chat delivery."
                    } else {
                        "Cancelled queued cross-chat delivery."
                    },
                )?;
                if skipped {
                    evt["reason"] = json!("cross_chat_delivery_skipped")
                }
                evt.as_object_mut()
                    .unwrap()
                    .extend(expected.as_object().unwrap().clone());
                evt["purpose"] = json!(PURPOSE);
                evt["queued_id"] = json!(queued);
                evt["remaining"] = json!(remaining);
                evt["target_session_id"] = json!(owner);
                evt["source_session_id"] = delivery["source_session_id"].clone();
                turn_queue::publish(s, owner, evt).await?;
            }
        }
        for event in lifecycle(&item, owner, &rows)? {
            if !snap
                .events
                .iter()
                .any(|e| e["type"] == event["type"] && KEYS.iter().all(|&k| e[k] == event[k]))
            {
                turn_queue::publish(s, owner, event).await?;
            }
        }
    }
    deletion::with_db(s, move |db| {
        ledger::acknowledge_cancellation(db, &item).map_err(unavailable)
    })
    .await?;
    Ok(remaining)
}
pub(super) async fn recover(s: &Arc<ServiceState>) -> Result<()> {
    let pending = deletion::with_db(s, |db| {
        ledger::pending_cancellations(db).map_err(unavailable)
    })
    .await?;
    for item in pending {
        if flush(s, item).await.is_err() {
            eprintln!("Cross-chat cancellation pending recovery")
        }
    }
    Ok(())
}
fn conflict() -> Error {
    error(409, "cross_chat_delivery_not_queued")
}
async fn commit(s: &Arc<ServiceState>, args: Value) -> Result<Value> {
    let now = timestamp()?;
    deletion::with_db(s, move |db| {
        ledger::cancel_delivery(db, &args, &now).map_err(unavailable)
    })
    .await
}
pub(super) async fn queued(
    s: &Arc<ServiceState>,
    target: &str,
    queued: &str,
    expected: &Value,
) -> Result<Value> {
    let gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(|| unavailable(()))?
        .lifecycle(target)
        .await?;
    if !s.sessions.snapshot().await?.records.contains_key(target) {
        return Err(error(404, "session not found"));
    }
    let snap = native_turn_events::snapshot_under_gate(s, target, 0)
        .await
        .ok_or_else(|| unavailable(()))?;
    if !turn_queue::fold(&snap.events)?
        .pending
        .iter()
        .any(|q| matches(q, queued, expected))
    {
        return Err(conflict());
    }
    let item=commit(s,json!({"target_session_id":target,"queued_id":queued,"envelope_id":expected[KEYS[0]],"exchange_id":expected[KEYS[1]],"leg_id":expected[KEYS[2]],"error":if expected["cancel"]==true{"cancelled before target execution"}else{"queued target delivery was skipped by the user"},"error_code":"cancelled_by_user"})).await?;
    if item.is_null() {
        return Err(conflict());
    }
    drop(gate);
    let remaining = flush(s, item).await?;
    Ok(
        json!({"ok":true,"skipped":true,"queued_id":queued,"remaining":remaining,"cross_chat_envelope_id":expected[KEYS[0]],"cross_chat_exchange_id":expected[KEYS[1]],"cross_chat_exchange_leg_id":expected[KEYS[2]]}),
    )
}
pub(crate) async fn skip(
    State(s): State<Arc<ServiceState>>,
    Path((target, key)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    let valid = body.as_object().is_some_and(|m| {
        m.iter().all(|(k, v)| {
            KEYS.contains(&k.as_str())
                && (v.is_null()
                    || v.as_str()
                        .is_some_and(|t| !t.is_empty() && t.chars().count() <= 128))
        })
    });
    let [one, x, l] = KEYS.map(|k| body[k].is_string());
    if !valid || one == x || x != l {
        return response(Err(error(422, "Expected one exact delivery identity")));
    }
    let queued_id = key.clone();
    let result = tokio::spawn(async move { queued(&s, &target, &key, &body).await })
        .await
        .unwrap_or_else(|_| Err(unavailable(())));
    if result
        .as_ref()
        .is_err_and(|e| e.message == "cross_chat_delivery_not_queued")
    {
        return (StatusCode::CONFLICT,Json(json!({"detail":{"code":"cross_chat_delivery_not_queued","message":"Delivery changed or already started. Refresh before retrying.","queued_id":queued_id}}))).into_response();
    }
    response(result)
}
pub(crate) async fn cancel_exchange(
    State(s): State<Arc<ServiceState>>,
    Path(key): Path<String>,
) -> Response {
    response(tokio::spawn(async move{
        let item=commit(&s,json!({"exchange_id":key,"status":"cancelled","error_code":"cancelled_by_user","error":"exchange was cancelled by the user"})).await?;
        if item.is_null(){return Err(error(404,"cross-chat exchange was not found"))}
        if item[0]["status"]=="cancelled"&&item[0]["error_code"]=="cancelled_by_user"{flush(&s,item).await?;}
        handoff::read_exchange(&s,key).await
    }).await.unwrap_or_else(|_|Err(unavailable(()))))
}
