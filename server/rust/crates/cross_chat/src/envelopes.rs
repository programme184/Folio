//! Envelope admission and queue CAS operations. Pair grants are supplied by
//! the authoritative host, never derived from body/source text here.
use crate::{
    Context, Error, Result,
    sqlite::{self, default_text as d, one, text, value},
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
pub(crate) fn dispatch(db: &Connection, op: &str, a: &Value, ctx: &Context<'_>) -> Result<Value> {
    let now = ctx.now;
    match op {
        "create_final_obligation" => {
            let instruction = sqlite::source_instruction(a)?;
            db.execute("INSERT OR IGNORE INTO cross_chat_envelopes (id,kind,source_session_id,source_run_id,target_session_id,action,body,source_user_instruction,idempotency_key,status,created_at,updated_at) VALUES (?,'final_result',?,?,?,'final_result','',?,?,'waiting_source',?,?)",params![text(a,"envelope_id")?,text(a,"source_session_id")?,text(a,"source_run_id")?,text(a,"target_session_id")?,instruction,text(a,"idempotency_key")?,now,now])?;
            one(
                db,
                "SELECT * FROM cross_chat_envelopes WHERE source_run_id=? AND idempotency_key=?",
                params![text(a, "source_run_id")?, text(a, "idempotency_key")?],
            )
        }
        "create_instruction" => create_instruction(db, a, now),
        "migrate_pending_mailbox_message" => {
            let c = &a["candidate"];
            let changed=db.execute("UPDATE cross_chat_envelopes SET status='stored',delivery_mode='mailbox',queue_position=NULL,lifecycle_status='mailbox_migration_pending',updated_at=? WHERE id=? AND source_session_id=? AND target_session_id=? AND authorization_kind='configured_route' AND kind='instruction' AND authorization_route_id=? AND authorization_pair_id=? AND status=? AND queued_id IS ? AND target_run_id IS NULL AND delivery_mode=''",params![now,text(c,"id")?,text(c,"source_session_id")?,text(c,"target_session_id")?,value(&c["authorization_route_id"])?,value(&c["authorization_pair_id"])?,value(&c["status"])?,value(&c["queued_id"]) ?])?;
            if changed != 1 {
                return Ok(Value::Null);
            }
            agentsdock_mailbox::Mailbox::new(db).store_message(
                text(c, "id")?,
                if c["status"] == "ready" {
                    now
                } else {
                    text(c, "created_at")?
                },
                None,
            )?;
            one(
                db,
                "SELECT * FROM cross_chat_envelopes WHERE id=?",
                [text(c, "id")?],
            )
        }
        "admit_direct_instructions" => {
            let ids = a["envelope_ids"]
                .as_array()
                .ok_or(Error::Invalid("Expected envelope ids"))?
                .iter()
                .filter_map(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>();
            if ids.is_empty() {
                return Ok(json!([]));
            }
            if ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len() {
                return Err(Error::State("duplicate direct cross-chat instruction id"));
            }
            let ids_json = serde_json::to_string(&ids)?;
            let rows = sqlite::query(
                db,
                "SELECT * FROM cross_chat_envelopes WHERE id IN (SELECT value FROM json_each(?))",
                [&ids_json],
            )?;
            if rows.len() != ids.len() {
                return Err(Error::State(
                    "direct cross-chat instruction disappeared before admission",
                ));
            }
            for r in &rows {
                if r["kind"] != "instruction" || r["source_run_id"] != a["source_run_id"] {
                    return Err(Error::State(
                        "direct cross-chat instruction owner changed before admission",
                    ));
                }
                if !matches!(
                    r["status"].as_str(),
                    Some("waiting_admission" | "ready" | "delivered" | "failed" | "cancelled")
                ) {
                    return Err(Error::State(
                        "direct cross-chat instruction changed before admission",
                    ));
                }
            }
            db.execute("UPDATE cross_chat_envelopes SET status='ready',updated_at=? WHERE id IN (SELECT value FROM json_each(?)) AND source_run_id=? AND status='waiting_admission'",params![now,ids_json,text(a,"source_run_id")?])?;
            let mut result = vec![];
            for id in ids {
                result.push(one(
                    db,
                    "SELECT * FROM cross_chat_envelopes WHERE id=?",
                    [id],
                )?);
            }
            Ok(Value::Array(result))
        }
        "edit_exact_queued_message" => {
            if db.execute("UPDATE cross_chat_envelopes SET target_body=?,message_revision=message_revision+1,updated_at=? WHERE id=? AND target_session_id=? AND queued_id=? AND authorization_kind='configured_route' AND kind='instruction' AND authorization_pair_id=? AND status='queued' AND target_run_id IS NULL AND message_revision=?",params![text(a,"body")?,now,text(a,"envelope_id")?,text(a,"target_session_id")?,text(a,"queued_id")?,text(a,"pair_id")?,value(&a["expected_revision"]) ?])?!=1{return Ok(Value::Null);}
            one(
                db,
                "SELECT * FROM cross_chat_envelopes WHERE id=?",
                [text(a, "envelope_id")?],
            )
        }
        "rebind_source_run" => {
            let ids = a["envelope_ids"]
                .as_array()
                .ok_or(Error::Invalid("Expected envelope ids"))?;
            if ids.is_empty() {
                return Ok(Value::Null);
            }
            let n=db.execute("UPDATE cross_chat_envelopes SET source_run_id=?,updated_at=? WHERE source_run_id=? AND id IN (SELECT value FROM json_each(?)) AND status='waiting_source'",params![text(a,"new_source_run_id")?,now,text(a,"old_source_run_id")?,serde_json::to_string(ids)?])?;
            if n != ids.len() {
                return Err(Error::State(
                    "cross-chat obligations changed before source run binding",
                ));
            }
            Ok(Value::Null)
        }
        "update" => sqlite::update(
            db,
            "cross_chat_envelopes",
            text(a, "envelope_id")?,
            a,
            &[
                "body",
                "status",
                "queued_id",
                "target_run_id",
                "result_hash",
                "error",
                "lifecycle_status",
                "queue_position",
            ],
            now,
        ),
        "cancel_exact_queued_envelope" => {
            if db.execute("UPDATE cross_chat_envelopes SET status='cancelled',error=?,lifecycle_status='',updated_at=? WHERE id=? AND target_session_id=? AND queued_id=? AND status='queued'",params![text(a,"error")?,now,text(a,"envelope_id")?,text(a,"target_session_id")?,text(a,"queued_id")?])?!=1{return Ok(Value::Null);}
            one(
                db,
                "SELECT * FROM cross_chat_envelopes WHERE id=?",
                [text(a, "envelope_id")?],
            )
        }
        _ => Err(Error::Invalid("Unsupported envelope operation")),
    }
}
fn create_instruction(db: &Connection, a: &Value, now: &str) -> Result<Value> {
    let instruction = sqlite::source_instruction(a)?;
    let kind = text(a, "authorization_kind")?;
    let route = a["authorization_route_id"].as_str();
    let pair = d(a, "authorization_pair_id");
    let status = text(a, "initial_status")?;
    let delegation = d(a, "source_user_delegation_action");
    if !matches!(kind, "explicit_prompt" | "configured_route") {
        return Err(Error::Invalid("invalid cross-chat authorization kind"));
    }
    if kind == "configured_route" && !route.is_some_and(|s| sqlite::identity(s, "route_")) {
        return Err(Error::Invalid(
            "configured route authorization requires a route id",
        ));
    }
    if kind == "explicit_prompt" && !a["authorization_route_id"].is_null() {
        return Err(Error::Invalid(
            "explicit prompt authorization cannot carry a route id",
        ));
    }
    if !pair.is_empty() && (kind != "configured_route" || !sqlite::identity(pair, "pair_")) {
        return Err(Error::Invalid("invalid permanent pair authorization"));
    }
    if !matches!(status, "ready" | "waiting_admission" | "stored") {
        return Err(Error::Invalid(
            "invalid initial cross-chat instruction status",
        ));
    }
    if status == "stored" && pair.is_empty() {
        return Err(Error::Invalid("mailbox storage requires a permanent pair"));
    }
    if !delegation.is_empty()
        && (!matches!(delegation, "route" | "instruction" | "request_reply")
            || status != "stored"
            || instruction
                .trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
                .is_empty())
    {
        return Err(Error::Invalid(
            "user delegation requires an exact source instruction and mailbox message",
        ));
    }
    let existing = one(
        db,
        "SELECT * FROM cross_chat_envelopes WHERE source_run_id=? AND idempotency_key=?",
        params![text(a, "source_run_id")?, text(a, "idempotency_key")?],
    )?;
    if !existing.is_null() {
        if existing["kind"] != "instruction"
            || [
                "target_session_id",
                "body",
                "source_user_instruction",
                "source_user_delegation_action",
                "authorization_kind",
                "authorization_route_id",
                "authorization_pair_id",
                "reply_to_message_id",
            ]
            .iter()
            .any(|k| existing[k] != a[k])
        {
            return Err(Error::rule(
                409,
                "idempotency key was already used for a different handoff",
            ));
        }
        return Ok(json!([existing, false]));
    }
    db.execute("INSERT INTO cross_chat_envelopes (id,kind,source_session_id,source_run_id,target_session_id,action,body,source_user_instruction,idempotency_key,authorization_kind,authorization_route_id,authorization_pair_id,status,created_at,updated_at) VALUES (?,'instruction',?,?,?,'instruction',?,?,?,?,?,?,?,?,?)",params![text(a,"envelope_id")?,text(a,"source_session_id")?,text(a,"source_run_id")?,text(a,"target_session_id")?,text(a,"body")?,instruction,text(a,"idempotency_key")?,kind,route,pair,status,now,now])?;
    let id = text(a, "envelope_id")?;
    if status == "stored" {
        db.execute("UPDATE cross_chat_envelopes SET delivery_mode='mailbox',reply_to_message_id=?,source_user_delegation_action=? WHERE id=?",params![value(&a["reply_to_message_id"])?,delegation,id])?;
        agentsdock_mailbox::Mailbox::new(db).store_message(
            id,
            now,
            a["reply_to_message_id"].as_str(),
        )?;
    }
    Ok(json!([
        one(db, "SELECT * FROM cross_chat_envelopes WHERE id=?", [id])?,
        true
    ]))
}
