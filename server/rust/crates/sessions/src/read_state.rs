//! Read cursors are arbitrary precision and never move backwards on mark-read.
use crate::{Mutation, Result, scalar};
use num_bigint::BigInt;
use num_traits::Zero;
use serde_json::{Value, json};
pub fn mark_read(session: &Value, requested: Option<&Value>, now: &str) -> Result<Mutation> {
    let mut latest = scalar::integer_or_zero(&session["latest_agent_event_seq"])?;
    let requested = match requested.filter(|v| !v.is_null()) {
        Some(v) => scalar::integer(v)?.max(BigInt::zero()),
        None => latest.clone(),
    };
    let current = scalar::integer_or_zero(&session["last_read_agent_event_seq"])?;
    let mut patch = Mutation::default();
    if requested > latest {
        latest = requested.clone();
        patch
            .set
            .insert("latest_agent_event_seq".into(), scalar::number(&latest));
    }
    let read = current.max(requested);
    patch
        .set
        .insert("last_read_agent_event_seq".into(), scalar::number(&read));
    patch
        .set
        .insert("last_read_agent_event_at".into(), json!(now));
    patch.set.insert("manual_unread".into(), json!(false));
    if read >= scalar::integer_or_zero(&session["unread_notification_seq"])? {
        patch
            .remove
            .extend(["unread_notification_level", "unread_notification_seq"]);
    }
    Ok(patch)
}
pub fn mark_unread(session: &Value, now: &str) -> Result<Mutation> {
    let read = (scalar::integer_or_zero(&session["latest_agent_event_seq"])? - BigInt::from(1))
        .max(BigInt::zero());
    let mut patch = Mutation::default();
    patch
        .set
        .insert("last_read_agent_event_seq".into(), scalar::number(&read));
    patch
        .set
        .insert("last_read_agent_event_at".into(), json!(now));
    patch.set.insert("manual_unread".into(), json!(true));
    Ok(patch)
}
