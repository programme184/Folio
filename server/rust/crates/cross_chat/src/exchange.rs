//! Exchange admission and durable response ownership. All operations run inside
//! the store's BEGIN IMMEDIATE transaction, including idempotency inspection.
mod admission;
mod response;
mod termination;
use crate::{
    Context, Error, Result,
    sqlite::{self, default_text as d, one, text, value},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub(crate) fn supports(op: &str) -> bool {
    matches!(
        op,
        "create_exchange_obligation"
            | "create_route_exchange_request"
            | "rebind_exchange_source_run"
            | "mark_reciprocal_route_applied"
            | "downgrade_live_exchange"
            | "create_initial_exchange_leg"
            | "commit_exchange_response"
            | "update_exchange"
            | "update_exchange_leg"
            | "cancel_exact_queued_exchange_leg"
            | "cancel_exchange"
            | "finish_exchange_leg"
            | "create_exchange_status_leg"
    )
}
fn leg_id() -> Result<String> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|_| Error::State("Exchange receipt entropy unavailable"))?;
    Ok(format!(
        "leg_{}",
        uuid::Builder::from_random_bytes(bytes).into_uuid().simple()
    ))
}
fn hash(body: &str) -> String {
    format!("{:x}", Sha256::digest(body.as_bytes()))
}
fn integer(a: &Value, k: &str) -> Result<i64> {
    a[k].as_i64()
        .ok_or(Error::State("Invalid persisted exchange integer"))
}
fn truth(a: &Value, k: &str) -> bool {
    a[k].as_bool()
        .unwrap_or_else(|| a[k].as_i64().is_some_and(|v| v != 0))
}
fn exchange(db: &Connection, id: &str) -> Result<Value> {
    one(db, "SELECT * FROM cross_chat_exchanges WHERE id=?", [id])
}
fn leg(db: &Connection, id: &str) -> Result<Value> {
    one(
        db,
        "SELECT * FROM cross_chat_exchange_legs WHERE id=?",
        [id],
    )
}
fn require_exchange(db: &Connection, id: &str) -> Result<Value> {
    let row = exchange(db, id)?;
    if row.is_null() {
        return Err(Error::rule(404, "cross-chat exchange was not found"));
    }
    Ok(row)
}
fn pair(db: &Connection, id: &str, leg_id: &str, created: bool) -> Result<Value> {
    Ok(json!([exchange(db, id)?, leg(db, leg_id)?, created]))
}
fn terminal(s: &Value) -> bool {
    matches!(
        s.as_str(),
        Some("completed" | "delivered" | "failed" | "cancelled" | "expired")
    )
}
struct NewLeg<'a> {
    id: &'a str,
    exchange: &'a str,
    parent: Option<&'a str>,
    ordinal: i64,
    source: &'a str,
    run: &'a str,
    owner: &'a str,
    target: &'a str,
    kind: &'a str,
    expects: bool,
    response: &'a str,
    body: &'a str,
    key: &'a str,
    error_code: Option<&'a str>,
    now: &'a str,
}
fn insert_leg(db: &Connection, row: NewLeg<'_>) -> Result<()> {
    let NewLeg {
        id,
        exchange,
        parent,
        ordinal,
        source,
        run,
        owner,
        target,
        kind,
        expects,
        response,
        body,
        key,
        error_code,
        now,
    } = row;
    db.execute("INSERT INTO cross_chat_exchange_legs (id,exchange_id,parent_leg_id,ordinal,source_session_id,source_run_id,source_owner_run_id,target_session_id,kind,expects_reply,response_state,body,body_chars,body_sha256,idempotency_key,status,error_code,created_at,updated_at) VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,'registered',?,?,?)",params![id,exchange,parent,ordinal,source,run,owner,target,kind,i64::from(expects),response,body,body.chars().count() as i64,hash(body),key,error_code,now,now])?;
    Ok(())
}

pub(crate) fn dispatch(db: &Connection, op: &str, a: &Value, ctx: &Context<'_>) -> Result<Value> {
    let now = ctx.now;
    match op {
        "create_exchange_obligation" => {
            let instruction = sqlite::source_instruction(a)?;
            let id = text(a, "exchange_id")?;
            let row = exchange(db, id)?;
            if !row.is_null() {
                if [
                    "requester_session_id",
                    "authorization_source_run_id",
                    "responder_session_id",
                    "source_user_instruction",
                ]
                .iter()
                .any(|k| row[k] != a[k])
                {
                    return Err(Error::rule(
                        409,
                        "exchange id is already bound to another authorization",
                    ));
                }
                return Ok(row);
            }
            db.execute("INSERT INTO cross_chat_exchanges (id,requester_session_id,responder_session_id,authorization_source_run_id,source_user_instruction,status,max_legs,used_legs,active_leg_id,expires_at,created_at,updated_at) VALUES (?,?,?,?,?,'waiting_request',?,0,NULL,?,?,?)",params![id,text(a,"requester_session_id")?,text(a,"responder_session_id")?,text(a,"authorization_source_run_id")?,instruction,integer(a,"max_legs")?,text(a,"expires_at")?,now,now])?;
            exchange(db, id)
        }
        "create_route_exchange_request" => admission::create_route(db, a, ctx),
        "rebind_exchange_source_run" => {
            let ids = a["exchange_ids"]
                .as_array()
                .ok_or(Error::Invalid("Expected exchange ids"))?;
            if ids.is_empty() {
                return Ok(Value::Null);
            }
            let n=db.execute("UPDATE cross_chat_exchanges SET authorization_source_run_id=?,updated_at=? WHERE authorization_source_run_id=? AND id IN (SELECT value FROM json_each(?)) AND status='waiting_request'",params![text(a,"new_source_run_id")?,now,text(a,"old_source_run_id")?,serde_json::to_string(ids)?])?;
            if n != ids.len() {
                return Err(Error::State(
                    "cross-chat exchanges changed before source run binding",
                ));
            }
            Ok(Value::Null)
        }
        "mark_reciprocal_route_applied" => {
            let id = text(a, "exchange_id")?;
            let effect = text(a, "effect_id")?;
            let route = text(a, "route_id")?;
            if effect != id
                || !sqlite::identity(effect, "exchange_")
                || !sqlite::identity(route, "route_")
            {
                return Err(Error::Invalid(
                    "invalid reciprocal route settlement identity",
                ));
            }
            let current = exchange(db, id)?;
            if current.is_null() {
                return Err(Error::rule(
                    410,
                    "reciprocal route exchange no longer exists",
                ));
            }
            if current["reciprocal_route_effect_id"] != effect
                || !matches!(
                    current["reciprocal_route_state"].as_str(),
                    Some("pending" | "applied")
                )
                || (current["reciprocal_route_state"] == "applied"
                    && current["reciprocal_route_id"] != route)
            {
                return Err(Error::rule(
                    409,
                    "reciprocal route settlement no longer matches",
                ));
            }
            if current["reciprocal_route_state"] == "applied" {
                return Ok(json!([current, false]));
            }
            db.execute("UPDATE cross_chat_exchanges SET reciprocal_route_state='applied',reciprocal_route_id=?,updated_at=? WHERE id=? AND reciprocal_route_effect_id=? AND reciprocal_route_state='pending'",params![route,now,id,effect])?;
            let applied = exchange(db, id)?;
            if applied["reciprocal_route_state"] != "applied"
                || applied["reciprocal_route_id"] != route
            {
                return Err(Error::rule(
                    409,
                    "reciprocal route settlement lost its owner",
                ));
            }
            Ok(json!([applied, true]))
        }
        "downgrade_live_exchange" => {
            let id = text(a, "exchange_id")?;
            let n=db.execute("UPDATE cross_chat_exchanges SET live_response_lease=0,live_response_instance_id='',updated_at=? WHERE id=? AND status='active' AND active_leg_id=? AND live_response_lease=1 AND live_response_instance_id=?",params![now,id,text(a,"active_leg_id")?,text(a,"expected_instance_id")?])?;
            Ok(json!([exchange(db, id)?, n == 1]))
        }
        "create_initial_exchange_leg" => {
            let id = text(a, "exchange_id")?;
            let current = require_exchange(db, id)?;
            let run = text(a, "source_run_id")?;
            let source = text(a, "source_session_id")?;
            let target = text(a, "target_session_id")?;
            let body = text(a, "body")?;
            let key = text(a, "idempotency_key")?;
            let live = truth(a, "live_response_lease");
            let existing = one(
                db,
                "SELECT * FROM cross_chat_exchange_legs WHERE exchange_id=? AND source_run_id=?",
                params![id, run],
            )?;
            if !existing.is_null() {
                if integer(&existing, "ordinal")? != 1
                    || existing["source_session_id"] != source
                    || existing["target_session_id"] != target
                    || existing["body"] != body
                    || existing["idempotency_key"] != key
                    || truth(&current, "live_response_requested") != live
                {
                    return Err(Error::rule(
                        409,
                        "idempotency key was already used for a different exchange request",
                    ));
                }
                return Ok(json!([current, existing, false]));
            }
            if current["status"] != "waiting_request" {
                return Err(Error::rule(409, "exchange request was already committed"));
            }
            if current["authorization_source_run_id"] != run {
                return Err(Error::rule(403, "exchange is bound to another source run"));
            }
            if current["requester_session_id"] != source
                || current["responder_session_id"] != target
            {
                return Err(Error::rule(
                    403,
                    "exchange participants do not match the grant",
                ));
            }
            if d(&current, "expires_at") <= now {
                db.execute("UPDATE cross_chat_exchanges SET status='expired',error_code='expired',error='exchange authorization expired before it was sent',lifecycle_status='',updated_at=? WHERE id=? AND status='waiting_request'",params![now,id])?;
                return Err(Error::Rule {
                    status: 410,
                    detail: "cross-chat exchange expired",
                    commit: true,
                });
            }
            let next = leg_id()?;
            insert_leg(
                db,
                NewLeg {
                    id: &next,
                    exchange: id,
                    parent: None,
                    ordinal: 1,
                    source,
                    run,
                    owner: run,
                    target,
                    kind: "request",
                    expects: true,
                    response: "open",
                    body,
                    key,
                    error_code: None,
                    now,
                },
            )?;
            db.execute("UPDATE cross_chat_exchanges SET status='active',used_legs=1,active_leg_id=?,live_response_requested=?,live_response_lease=?,live_response_instance_id=?,error_code=NULL,error=NULL,updated_at=? WHERE id=? AND status='waiting_request'",params![next,i64::from(live),i64::from(live),if live{ctx.instance}else{""},now,id])?;
            pair(db, id, &next, true)
        }
        "commit_exchange_response" => response::commit_response(db, a, ctx),
        "update_exchange" | "update_exchange_leg" => {
            let (table, id, allowed): (&str, &str, &[&str]) = if op == "update_exchange" {
                (
                    "cross_chat_exchanges",
                    text(a, "exchange_id")?,
                    &[
                        "status",
                        "used_legs",
                        "active_leg_id",
                        "lifecycle_status",
                        "error_code",
                        "error",
                    ],
                )
            } else {
                (
                    "cross_chat_exchange_legs",
                    text(a, "leg_id")?,
                    &[
                        "status",
                        "queued_id",
                        "queue_position",
                        "target_run_id",
                        "response_state",
                        "lifecycle_status",
                        "error_code",
                        "error",
                    ],
                )
            };
            let mut request = a.clone();
            if terminal(&a["changes"]["status"])
                && a["changes"]
                    .as_object()
                    .is_some_and(|v| !v.contains_key("lifecycle_status"))
            {
                request["changes"]["lifecycle_status"] = json!("");
            }
            sqlite::update(db, table, id, &request, allowed, now)
        }
        "cancel_exact_queued_exchange_leg" => termination::cancel_exact(db, a, ctx),
        "cancel_exchange" => termination::cancel(db, a, ctx),
        "finish_exchange_leg" => termination::finish(db, a, ctx),
        "create_exchange_status_leg" => {
            let id = text(a, "exchange_id")?;
            let existing = one(
                db,
                "SELECT * FROM cross_chat_exchange_legs WHERE exchange_id=? AND kind='status'",
                [id],
            )?;
            if !existing.is_null() {
                return Ok(json!([existing, false]));
            }
            let next = leg_id()?;
            let run = format!("status:{id}");
            let key = format!("status:{}", text(a, "error_code")?);
            insert_leg(
                db,
                NewLeg {
                    id: &next,
                    exchange: id,
                    parent: None,
                    ordinal: 0,
                    source: text(a, "source_session_id")?,
                    run: &run,
                    owner: &run,
                    target: text(a, "target_session_id")?,
                    kind: "status",
                    expects: false,
                    response: "closed",
                    body: text(a, "body")?,
                    key: &key,
                    error_code: Some(text(a, "error_code")?),
                    now,
                },
            )?;
            Ok(json!([leg(db, &next)?, true]))
        }
        _ => Err(Error::Invalid("Unsupported exchange mutation")),
    }
}
