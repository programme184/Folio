//! Exact inbound-run ownership and one-time response commit.
use super::*;
pub(super) fn commit_response(db: &Connection, a: &Value, ctx: &Context<'_>) -> Result<Value> {
    let now = ctx.now;
    let id = text(a, "exchange_id")?;
    let inbound_id = text(a, "inbound_leg_id")?;
    let current = exchange(db, id)?;
    let inbound = one(
        db,
        "SELECT * FROM cross_chat_exchange_legs WHERE id=? AND exchange_id=?",
        params![inbound_id, id],
    )?;
    if current.is_null() || inbound.is_null() {
        return Err(Error::rule(404, "cross-chat exchange leg was not found"));
    }
    let run = text(a, "source_run_id")?;
    let source = text(a, "source_session_id")?;
    let body = text(a, "body")?;
    let key = text(a, "idempotency_key")?;
    let request = truth(a, "request_response");
    let automatic = truth(a, "automatic");
    let kind = if request { "request" } else { "reply" };
    let existing = one(
        db,
        "SELECT * FROM cross_chat_exchange_legs WHERE parent_leg_id=?",
        [inbound_id],
    )?;
    if !existing.is_null() {
        let owner = if d(&existing, "source_owner_run_id").is_empty() {
            d(&existing, "source_run_id")
        } else {
            d(&existing, "source_owner_run_id")
        };
        if owner == run
            && existing["source_session_id"] == source
            && existing["body"] == body
            && existing["kind"] == kind
            && existing["idempotency_key"] == key
        {
            return Ok(json!([current, existing, false]));
        }
        return Err(Error::rule(409, "response_already_committed"));
    }
    if current["status"] != "active" {
        return Err(if current["status"] == "expired" {
            Error::rule(410, "expired")
        } else {
            Error::rule(409, "response_already_committed")
        });
    }
    if d(&current, "expires_at") <= now && !truth(&current, "live_response_requested") {
        db.execute("UPDATE cross_chat_exchanges SET status='expired',error_code='expired',error='exchange expired',lifecycle_status='',updated_at=? WHERE id=? AND status='active'",params![now,id])?;
        return Err(Error::Rule {
            status: 410,
            detail: "expired",
            commit: true,
        });
    }
    if inbound["response_state"] != "open" || (automatic && !truth(&inbound, "expects_reply")) {
        return Err(Error::rule(409, "response_already_committed"));
    }
    if inbound["target_session_id"] != source
        || inbound["target_run_id"] != run
        || !matches!(inbound["status"].as_str(), Some("running" | "delivered"))
    {
        return Err(Error::rule(
            403,
            "response is not bound to this live delivery run",
        ));
    }
    let target = text(&inbound, "source_session_id")?;
    if source == target
        || !((current["requester_session_id"] == source
            && current["responder_session_id"] == target)
            || (current["requester_session_id"] == target
                && current["responder_session_id"] == source))
    {
        return Err(Error::rule(403, "exchange participant pair is invalid"));
    }
    let used = integer(&current, "used_legs")?;
    let max = integer(&current, "max_legs")?;
    if max - used < if request { 2 } else { 1 } {
        return Err(Error::rule(409, "budget_exhausted"));
    }
    let ordinal = used + 1;
    let next = leg_id()?;
    let durable_run = if truth(&current, "live_response_lease") {
        format!("{run}:live:{ordinal}")
    } else {
        run.to_owned()
    };
    if db.execute("UPDATE cross_chat_exchange_legs SET response_state=?,updated_at=? WHERE id=? AND response_state='open'",params![if automatic{"automatic_committed"}else{"explicit_committed"},now,inbound_id])?!=1{return Err(Error::rule(409,"response_already_committed"));}
    insert_leg(
        db,
        NewLeg {
            id: &next,
            exchange: id,
            parent: Some(inbound_id),
            ordinal,
            source,
            run: &durable_run,
            owner: run,
            target,
            kind,
            expects: request,
            response: "open",
            body,
            key,
            error_code: None,
            now,
        },
    )?;
    db.execute("UPDATE cross_chat_exchanges SET used_legs=?,active_leg_id=?,updated_at=? WHERE id=? AND status='active'",params![ordinal,next,now,id])?;
    pair(db, id, &next, true)
}
