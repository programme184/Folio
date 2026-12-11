//! Queue CAS, cancellation and monotonic terminal completion.
use super::*;
pub(super) fn cancel_exact(db: &Connection, a: &Value, ctx: &Context<'_>) -> Result<Value> {
    let id = text(a, "exchange_id")?;
    let leg_id = text(a, "leg_id")?;
    let target = text(a, "target_session_id")?;
    let queue = text(a, "queued_id")?;
    let current_leg = one(
        db,
        "SELECT * FROM cross_chat_exchange_legs WHERE id=? AND exchange_id=? AND target_session_id=? AND queued_id=? AND status='queued'",
        params![leg_id, id, target, queue],
    )?;
    if current_leg.is_null() {
        return Ok(Value::Null);
    }
    let current = exchange(db, id)?;
    if current.is_null() {
        return Ok(Value::Null);
    }
    if current_leg["kind"] != "status"
        && current["status"] == "active"
        && current["active_leg_id"] != leg_id
    {
        return Ok(Value::Null);
    }
    if db.execute("UPDATE cross_chat_exchange_legs SET status='cancelled',response_state='closed',error_code=?,error=?,lifecycle_status='',updated_at=? WHERE id=? AND exchange_id=? AND target_session_id=? AND queued_id=? AND status='queued'",params![text(a,"error_code")?,text(a,"error")?,ctx.now,leg_id,id,target,queue])?!=1{return Ok(Value::Null);}
    if current_leg["kind"] != "status" && current["status"] == "active" {
        db.execute("UPDATE cross_chat_exchanges SET status='cancelled',error_code=?,error=?,lifecycle_status='',updated_at=? WHERE id=? AND status='active' AND active_leg_id=?",params![text(a,"error_code")?,text(a,"error")?,ctx.now,id,leg_id])?;
    }
    Ok(json!([exchange(db, id)?, leg(db, leg_id)?]))
}
pub(super) fn cancel(db: &Connection, a: &Value, ctx: &Context<'_>) -> Result<Value> {
    let id = text(a, "exchange_id")?;
    let current = exchange(db, id)?;
    if current.is_null() {
        return Ok(Value::Null);
    }
    let active = d(&current, "active_leg_id");
    let current_leg = if active.is_empty() {
        Value::Null
    } else {
        leg(db, active)?
    };
    let status = text(a, "status")?;
    let code = text(a, "error_code")?;
    let error = text(a, "error")?;
    if !terminal(&current["status"]) {
        db.execute("UPDATE cross_chat_exchanges SET status=?,error_code=?,error=?,lifecycle_status='',updated_at=? WHERE id=? AND status IN ('waiting_request','active')",params![status,code,error,ctx.now,id])?;
        if matches!(
            current_leg["status"].as_str(),
            Some("registered" | "submitting" | "queued")
        ) {
            db.execute("UPDATE cross_chat_exchange_legs SET status=?,response_state='closed',error_code=?,error=?,lifecycle_status='',updated_at=? WHERE id=? AND status IN ('registered','submitting','queued')",params![status,code,error,ctx.now,active])?;
        } else if current_leg["status"] == "running" {
            db.execute("UPDATE cross_chat_exchange_legs SET response_state='closed',updated_at=? WHERE id=? AND status='running'",params![ctx.now,active])?;
        }
    }
    Ok(json!([
        exchange(db, id)?,
        if active.is_empty() {
            Value::Null
        } else {
            leg(db, active)?
        }
    ]))
}
pub(super) fn finish(db: &Connection, a: &Value, ctx: &Context<'_>) -> Result<Value> {
    let id = text(a, "leg_id")?;
    let mut current_leg = leg(db, id)?;
    if current_leg.is_null() {
        return Ok(Value::Null);
    }
    let exchange_id = text(&current_leg, "exchange_id")?.to_owned();
    let mut current = exchange(db, &exchange_id)?;
    if terminal(&current_leg["status"]) {
        return Ok(if current.is_null() {
            Value::Null
        } else {
            json!([current, current_leg])
        });
    }
    let status = text(a, "status")?;
    let preserve = truth(a, "preserve_committed_response")
        && status == "failed"
        && matches!(
            current_leg["response_state"].as_str(),
            Some("explicit_committed" | "automatic_committed")
        );
    let effective = if preserve { "delivered" } else { status };
    db.execute("UPDATE cross_chat_exchange_legs SET status=?,error_code=?,error=?,lifecycle_status='',updated_at=? WHERE id=? AND status IN ('registered','submitting','queued','running')",params![effective,if preserve{rusqlite::types::Value::Null}else{value(&a["error_code"])?},if preserve{rusqlite::types::Value::Null}else{value(&a["error"])?},ctx.now,id])?;
    current_leg = leg(db, id)?;
    if current_leg["kind"] != "status" && current["status"] == "active" {
        let mut exchange_status = None;
        let mut code = value(&a["error_code"])?;
        let mut error = value(&a["error"])?;
        if matches!(effective, "failed" | "cancelled" | "expired") {
            exchange_status = Some(effective);
        } else if effective == "delivered"
            && current_leg["response_state"] == "open"
            && !truth(&current_leg, "expects_reply")
        {
            db.execute("UPDATE cross_chat_exchange_legs SET response_state='closed',updated_at=? WHERE id=?",params![ctx.now,id])?;
            current_leg["response_state"] = json!("closed");
            exchange_status = Some("completed");
            code = rusqlite::types::Value::Null;
            error = rusqlite::types::Value::Null;
        }
        if let Some(status) = exchange_status {
            db.execute("UPDATE cross_chat_exchanges SET status=?,error_code=?,error=?,lifecycle_status='',updated_at=? WHERE id=? AND status='active'",params![status,code,error,ctx.now,exchange_id])?;
            current = exchange(db, &exchange_id)?;
        }
    }
    Ok(json!([current, current_leg]))
}
