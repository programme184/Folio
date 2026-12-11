//! Typed passive mailbox dispatch on the caller's envelope transaction.
use crate::{Error, Result, sqlite::text};
use agentsdock_mailbox::{Mailbox, ReadRequest};
use rusqlite::Connection;
use serde_json::{Value, json};
fn integer(a: &Value, k: &str, default: i64) -> Result<i64> {
    if a[k].is_null() {
        Ok(default)
    } else {
        a[k].as_i64()
            .ok_or(Error::Invalid("Expected integer argument"))
    }
}
fn pairs(a: &Value) -> Result<Vec<String>> {
    a["allowed_pair_ids"]
        .as_array()
        .ok_or(Error::Invalid("Expected current authorized pairs"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or(Error::Invalid("Invalid authorized pair"))
        })
        .collect()
}
pub(crate) fn dispatch(connection: &Connection, request: &Value) -> Result<Value> {
    let operation = text(request, "name")?;
    let a = &request["arguments"];
    let box_ = Mailbox::new(connection);
    let now = || text(a, "now");
    let target = || text(a, "target_session_id");
    let limit = || integer(a, "limit", 25);
    let after = || integer(a, "after_seq", 0);

    match operation {
        "store_message" => box_
            .store_message(
                text(a, "message_id")?,
                now()?,
                a["in_reply_to_message_id"].as_str(),
            )
            .map_err(Error::from),
        "list_senders" => box_
            .list_senders(
                target()?,
                &pairs(a)?,
                a["after_sender"].as_str().unwrap_or(""),
                limit()?,
                a["unread_only"].as_bool().unwrap_or(false),
            )
            .map_err(Error::from),
        "list_messages" => box_
            .list_messages(
                target()?,
                a["source_session_id"].as_str(),
                &pairs(a)?,
                after()?,
                limit()?,
                a["unread_only"].as_bool().unwrap_or(false),
            )
            .map_err(Error::from),
        "read_sender" => box_
            .read_sender(ReadRequest {
                target: target()?,
                source: text(a, "source_session_id")?,
                reader_run: text(a, "reader_run_id")?,
                request_id: text(a, "request_id")?,
                pairs: &pairs(a)?,
                now: now()?,
                after: after()?,
                limit: limit()?,
            })
            .map_err(Error::from),
        "exclude_message" => Ok(Value::Bool(box_.exclude_message(
            text(a, "message_id")?,
            target()?,
            text(a, "reason")?,
            now()?,
        )?)),
        "cancel_message" => Ok(Value::Bool(
            box_.cancel_message(text(a, "message_id")?, now()?)?,
        )),
        "exclude_pair" => Ok(Value::from(box_.exclude_pair(text(a, "pair_id")?, now()?)?)),
        "exclude_session" => Ok(Value::from(
            box_.exclude_session(text(a, "session_id")?, now()?)?,
        )),
        "pending_read_events" => Ok(Value::Array(box_.pending_read_events(limit()?)?)),
        "unread_targets" => Ok(json!(box_.unread_targets()?)),
        "mark_read_event_published" => Ok(Value::Bool(
            box_.mark_read_event_published(text(a, "message_id")?)?,
        )),
        "claim_wake" => Ok(box_
            .claim_wake(target()?, &pairs(a)?, now()?)?
            .unwrap_or(Value::Null)),
        "admit_wake" => Ok(Value::Bool(box_.admit_wake(
            target()?,
            text(a, "claim_id")?,
            text(a, "run_id")?,
            &pairs(a)?,
            now()?,
        )?)),
        "release_wake" => Ok(Value::Bool(
            box_.release_wake(target()?, text(a, "claim_id")?)?,
        )),
        "suppress_wake" => Ok(Value::from(box_.suppress_wake(target()?, now()?)?)),
        "recover_wakes" => Ok(Value::from(box_.recover_wakes()?)),
        _ => Err(Error::Invalid("Unknown native mailbox operation")),
    }
}
