//! Rebuild active alerts from durable lifecycle events, including retried acknowledgements.
use super::{
    ServiceState, native_turn_events as timeline,
    session_creation::timestamp,
    session_metadata::{error, response},
    turn_queue,
};
use agentsdock_sessions::{
    Mutation,
    registry::{Command, Result},
};
use axum::{
    Json,
    extract::{Path, State},
    response::Response,
};
use serde_json::{Value, json};
use std::sync::Arc;

fn unavailable() -> agentsdock_sessions::registry::Error {
    error(503, "Emergency alert journal unavailable")
}
fn active(events: &[Value]) -> Vec<(u64, Value)> {
    let mut out = Vec::<(u64, Value)>::new();
    for e in events {
        let id = &e["emergency_alert_id"];
        if !id.is_string() {
            continue;
        }
        match e["type"].as_str() {
            Some("emergency_alert_raised")
                if e["emergency_alert"]["id"] == *id
                    && e["emergency_alert"]["status"] == "active" =>
            {
                if !out.iter().any(|(_, a)| a["id"] == *id) {
                    out.push((e["seq"].as_u64().unwrap_or(0), e["emergency_alert"].clone()))
                }
            }
            Some("emergency_alert_acknowledged") => out.retain(|(_, a)| a["id"] != *id),
            _ => {}
        }
    }
    out
}
pub(super) async fn acknowledge(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    response(
        tokio::spawn(ack(s, id, body))
            .await
            .map_err(|_| unavailable())
            .and_then(|r| r),
    )
}
async fn ack(s: Arc<ServiceState>, id: String, body: Value) -> Result<Value> {
    let invalid = || error(422, "Provide exactly one emergency alert boundary");
    if body.as_object().is_none_or(|m| {
        m.keys()
            .any(|k| !matches!(k.as_str(), "expected_alert_id" | "through_alert_id"))
    }) {
        return Err(invalid());
    }
    let (boundary, batch) = match (&body["expected_alert_id"], &body["through_alert_id"]) {
        (Value::String(t), Value::Null) => (t, false),
        (Value::Null, Value::String(t)) => (t, true),
        _ => return Err(invalid()),
    };
    if !boundary.strip_prefix("emergency_").is_some_and(|v| {
        v.len() == 32
            && v.bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }) {
        return Err(invalid());
    }
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(&id)
        .await?;
    super::codex_controls::session(&s, &id).await?;
    let snap = timeline::snapshot_under_gate(&s, &id, 0)
        .await
        .ok_or_else(unavailable)?;
    let seq = snap
        .events
        .iter()
        .find(|e| {
            e["type"] == "emergency_alert_raised" && e["emergency_alert_id"] == boundary.as_str()
        })
        .and_then(|e| e["seq"].as_u64())
        .ok_or_else(|| error(409, "Emergency alert boundary not found"))?;
    let mut remaining = Vec::new();
    let mut events = Vec::new();
    for (at, a) in active(&snap.events) {
        if (batch && at <= seq) || a["id"] == boundary.as_str() {
            events.push(json!({"id":uuid::Uuid::new_v4().simple().to_string(),"ts":timestamp()?,"type":"emergency_alert_acknowledged","emergency_alert_id":a["id"],"message":"Emergency acknowledged by the user."}))
        } else {
            remaining.push(a)
        }
    }
    let count = events.len();
    let mut tip = snap.events.last().cloned();
    if count > 0 {
        tip = turn_queue::publish_batch(&s, &id, events)
            .await?
            .last()
            .cloned()
    }
    let mut mutation = Mutation::default();
    mutation.set.insert(
        "emergency_alert".into(),
        remaining.last().cloned().unwrap_or_default(),
    );
    mutation
        .set
        .insert("_emergency_alerts".into(), Value::Array(remaining));
    s.sessions
        .transact(
            Command::Patch {
                id: id.clone(),
                mutation,
            },
            None,
        )
        .await?;
    let row = super::codex_controls::session(&s, &id).await?;
    let public = timeline::session(&s, &row, false, tip.as_ref())
        .await
        .ok_or_else(unavailable)?;
    s.events
        .publish(json!({"type":"_emergency_projection","chat":id}));
    let mut result = json!({"session":public,"acknowledged":count>0});
    if batch {
        result["acknowledged_count"] = json!(count)
    }
    Ok(result)
}
pub(crate) async fn summary(s: &ServiceState, id: &str) -> Option<Value> {
    let snap = timeline::snapshot(s, id, 0).await?;
    let alerts = active(&snap.events);
    let mut public = timeline::session(s, &snap.row, true, snap.events.last()).await?;
    public["emergency_alert"] = alerts.last().map(|v| v.1.clone()).unwrap_or_default();
    public["unacknowledged_emergency_count"] = json!(alerts.len());
    Some(public)
}

pub(crate) async fn notify(
    s: &ServiceState,
    owner: &super::inbox::mcp::Scope,
    b: &Value,
    raw: bool,
) -> Result<Value> {
    use sha2::{Digest, Sha256};
    use unicode_general_category::{GeneralCategory::*, get_general_category};
    let bad = || error(422, "Invalid notification");
    if b.as_object().is_none_or(|m| {
        m.keys()
            .any(|k| k != "message" && k != "request_id" && (raw || k != "level"))
    }) {
        return Err(bad());
    }
    let key = b["request_id"]
        .as_str()
        .filter(|v| {
            (8..=128).contains(&v.len())
                && v.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
        })
        .ok_or_else(bad)?;
    let level = if raw {
        "emergency"
    } else {
        b["level"]
            .as_str()
            .filter(|v| matches!(*v, "normal" | "important" | "emergency"))
            .ok_or_else(bad)?
    };
    let urgent = level == "emergency";
    let message = b["message"]
        .as_str()
        .filter(|m| m.chars().count() <= 500)
        .ok_or_else(bad)?
        .split(|c: char| {
            c.is_whitespace()
                || matches!(
                    get_general_category(c),
                    Control | Format | PrivateUse | Surrogate | Unassigned
                )
        })
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if message.is_empty() {
        return Err(bad());
    }
    let id = &owner.id;
    let run = &owner.run;
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(id)
        .await?;
    let snap = timeline::snapshot_under_gate(s, id, 0)
        .await
        .ok_or_else(unavailable)?;
    owner.current(s, &s.sessions.snapshot().await?.records)?;
    let mut pending: Vec<_> = active(&snap.events).into_iter().map(|v| v.1).collect();
    let (kind, field, max) = if urgent {
        ("emergency_alert_raised", "emergency_request_id", 3)
    } else {
        ("agent_notification", "notification_request_id", 5)
    };
    let seen = snap
        .events
        .iter()
        .filter(|e| e["type"] == kind && e["run_id"] == run.as_str());
    let prior = seen.clone().find(|e| e[field] == key);
    let event = if let Some(e) = prior {
        if e["message"] != message || (!urgent && e["notification_level"] != level) {
            return Err(error(
                409,
                "Request ID already used for another notification",
            ));
        }
        e.clone()
    } else {
        if seen.count() >= max || urgent && pending.len() >= 32 {
            return Err(error(429, "Notification limit reached"));
        }
        let ts = timestamp()?;
        let mut e = json!({"id":uuid::Uuid::new_v4().simple().to_string(),"type":kind,"message":message,"ts":ts,"run_id":run});
        e[field] = json!(key);
        if urgent {
            let server = super::search::identity(s).map_err(|_| unavailable())?;
            let hash = format!(
                "{:x}",
                Sha256::digest(format!("{server}\0{id}\0{run}\0{key}"))
            );
            let aid = format!("emergency_{}", &hash[..32]);
            e["emergency_alert_id"] = json!(aid);
            e["emergency_alert"] = json!({"id":aid,"message":message,"raised_at":ts,"status":"active","severity":"critical","source_run_id":run});
            pending.push(e["emergency_alert"].clone());
        } else {
            e["notification_level"] = json!(level)
        }
        turn_queue::publish(s, id, e)
            .await?
            .last()
            .cloned()
            .ok_or_else(unavailable)?
    };
    if urgent {
        let mut mutation = Mutation::default();
        mutation.set.insert(
            "emergency_alert".into(),
            pending.last().cloned().unwrap_or_default(),
        );
        mutation
            .set
            .insert("_emergency_alerts".into(), json!(pending));
        s.sessions
            .transact(
                Command::Patch {
                    id: id.clone(),
                    mutation,
                },
                None,
            )
            .await?;
        s.events
            .publish(json!({"type":"_emergency_projection","chat":id}));
    }
    let mut out = json!({"ok":true,"chat_id":id,"event_id":event["id"],"event_seq":event["seq"],"duplicate":prior.is_some()});
    if raw {
        out["alert"] = event["emergency_alert"].clone();
        out["unacknowledged_emergency_count"] = json!(pending.len())
    } else {
        out["level"] = json!(level)
    }
    Ok(out)
}
