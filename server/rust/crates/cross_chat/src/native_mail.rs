//! Couple mailbox publication to the exchange leg in the same SQLite commit.
use super::*;
use rusqlite::params;
use serde_json::json;
pub(super) fn attach(
    db: &Connection,
    args: &Value,
    ctx: &Context<'_>,
    created: bool,
) -> Result<()> {
    let Some(mut a) = args.get("exchange").cloned() else {
        return Ok(());
    };
    let message = sqlite::text(args, "envelope_id")?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS native_exchange_mail(message_id TEXT PRIMARY KEY,leg_id TEXT UNIQUE NOT NULL)")?;
    let id = sqlite::text(&a, "exchange_id")?.to_owned();
    let existing = sqlite::one(db, "SELECT * FROM cross_chat_exchanges WHERE id=?", [&id])?;
    let op = if a["inbound_leg_id"].is_string() {
        if existing["authorization_pair_id"] != args["authorization_pair_id"] {
            return Err(Error::rule(403, "Exchange route changed"));
        }
        let parent = sqlite::one(
            db,
            "SELECT l.* FROM cross_chat_exchange_legs l JOIN native_exchange_mail m ON m.leg_id=l.id JOIN chat_mailbox_messages p ON p.message_id=m.message_id WHERE l.id=? AND l.exchange_id=? AND p.excluded_at IS NULL",
            params![sqlite::text(&a, "inbound_leg_id")?, id],
        )?;
        if parent["source_session_id"] != args["target_session_id"] {
            return Err(Error::rule(403, "Invalid response target"));
        }
        "commit_exchange_response"
    } else {
        if !existing.is_null() {
            a["expires_at"] = existing["expires_at"].clone()
        }
        "create_route_exchange_request"
    };
    let result = exchange::dispatch(db, op, &a, ctx)?;
    if (result[2] == true) != created {
        return Err(Error::rule(409, "Conflicting exchange receipt"));
    }
    let leg = sqlite::text(&result[1], "id")?;
    if created {
        db.execute(
            "INSERT INTO native_exchange_mail(message_id,leg_id) VALUES(?,?)",
            [message, leg],
        )?;
    } else if sqlite::one(
        db,
        "SELECT leg_id FROM native_exchange_mail WHERE message_id=?",
        [message],
    )?["leg_id"]
        != leg
    {
        return Err(Error::rule(409, "Exchange receipt mismatch"));
    }
    Ok(())
}
pub fn bind(db: &Connection, page: &mut Value, target: &str, run: &str, now: &str) -> Result<()> {
    if !db.table_exists(None, "native_exchange_mail")? {
        return Ok(());
    }
    for msg in page["messages"].as_array_mut().into_iter().flatten() {
        let leg = sqlite::one(
            db,
            "SELECT l.* FROM native_exchange_mail n JOIN cross_chat_exchange_legs l ON l.id=n.leg_id JOIN cross_chat_exchanges e ON e.id=l.exchange_id JOIN chat_mailbox_messages m ON m.message_id=n.message_id WHERE n.message_id=? AND l.target_session_id=? AND e.active_leg_id=l.id AND e.status='active' AND e.expires_at>? AND m.excluded_at IS NULL",
            params![sqlite::text(msg, "message_id")?, target, now],
        )?;
        if leg.is_null() {
            continue;
        }
        let id = sqlite::text(&leg, "id")?;
        let reply = leg["expects_reply"] == 1;
        if db.execute("UPDATE cross_chat_exchange_legs SET target_run_id=?,status='delivered',updated_at=? WHERE id=? AND (status='registered' OR (status='delivered' AND target_run_id=?))",params![run,now,id,run])?==1{
 msg["exchange_id"]=leg["exchange_id"].clone();msg["inbound_leg_id"]=json!(id);msg["expects_reply"]=json!(reply);
 if !reply{db.execute("UPDATE cross_chat_exchanges SET status='completed',updated_at=? WHERE active_leg_id=? AND status='active'",[now,id])?;}
 }
    }
    Ok(())
}
pub fn receipt(db: &Connection, message: &str) -> Result<Value> {
    sqlite::one(
        db,
        "SELECT l.id,l.exchange_id FROM native_exchange_mail n JOIN cross_chat_exchange_legs l ON l.id=n.leg_id WHERE n.message_id=?",
        [message],
    )
}
