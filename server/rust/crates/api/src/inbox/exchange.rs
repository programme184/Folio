//! Configured routes only. No target can be inferred from a desktop bearer.
use super::*;
use crate::session_creation::timestamp;
use mcp::{Scope, denied};
async fn snapshot(s: &Arc<ServiceState>, id: &str) -> Result<(Value, Vec<Value>)> {
    let id = id.to_owned();
    deletion::with_db(s, move |db| {
        agentsdock_cross_chat::exchange_snapshot(db, &id)
            .map_err(unavailable)?
            .ok_or_else(denied)
    })
    .await
}
fn lease(owner: &Scope, id: &str, leg: &str) -> String {
    format!(
        "lease_{}",
        &mcp::proof(&format!("lease/{}/{id}/{leg}", owner.id), &owner.run)[..32]
    )
}
fn grant(
    owner: &Scope,
    s: &ServiceState,
    rows: &Records,
    peer: &str,
    action: &str,
) -> Result<Value> {
    let r = owner
        .current(s, rows)?
        .into_iter()
        .find(|r| {
            r["target_session_id"] == peer
                && r["actions"]
                    .as_array()
                    .is_some_and(|a| a.iter().any(|x| x == action))
        })
        .ok_or_else(denied)?;
    if peer == owner.id
        || rows
            .get(peer)
            .is_none_or(|r| truth(&r["archived"]) || !crate::native_turn_events::enabled(s, r))
    {
        return Err(denied());
    }
    Ok(r)
}
pub(crate) async fn submit(
    s: Arc<ServiceState>,
    owner: Scope,
    exchange: Option<&str>,
    v: Value,
) -> Result<Value> {
    let invalid = || error(422, "Invalid exchange request");
    let body = v["body"]
        .as_str()
        .filter(|b| !b.trim().is_empty() && !b.contains('\0') && b.chars().count() <= 16000)
        .ok_or_else(invalid)?;
    let key = mcp::stable_key(v["idempotency_key"].as_str().ok_or_else(invalid)?)?;
    if !v["artifact_grants"].is_null() && v["artifact_grants"] != json!([])
        || ["wait_for_response", "request_response"]
            .iter()
            .any(|k| !v[*k].is_null() && !v[*k].is_boolean())
    {
        return Err(invalid());
    }
    let hash = format!(
        "{:x}",
        Sha256::digest(format!("async_route_v1\0{}\0{}", owner.run, key))
    );
    let suffix = &hash[..32];
    let (peer, action, id) = if let Some(id) = exchange {
        let (_, legs) = snapshot(&s, id).await?;
        let leg = legs
            .iter()
            .find(|l| {
                l["id"] == v["inbound_leg_id"]
                    && l["target_session_id"] == owner.id
                    && l["target_run_id"] == owner.run
            })
            .ok_or_else(denied)?;
        (
            leg["source_session_id"]
                .as_str()
                .ok_or_else(denied)?
                .to_owned(),
            if v["request_response"] == true {
                "request_reply"
            } else {
                "instruction"
            },
            id.to_owned(),
        )
    } else {
        let action = if v["action"].is_null() {
            "instruction"
        } else {
            v["action"].as_str().ok_or_else(invalid)?
        };
        if !matches!(action, "instruction" | "request_reply") {
            return Err(invalid());
        }
        (
            v["target_session_id"].as_str().ok_or_else(invalid)?.into(),
            action,
            format!("exchange_{suffix}"),
        )
    };
    if peer == owner.id || peer.is_empty() || peer.len() > 128 {
        return Err(denied());
    }
    let waiting = v["wait_for_response"] == true;
    if waiting && action != "request_reply"
        || !v["response_timeout_seconds"].is_null()
            && (!waiting
                || !v["response_timeout_seconds"]
                    .as_u64()
                    .is_some_and(|n| (1..=3600).contains(&n)))
    {
        return Err(invalid());
    }
    let mut ids = [owner.id.as_str(), peer.as_str()];
    ids.sort();
    let gates = s.turn_receipts.as_ref().ok_or_else(denied)?;
    let _a = gates.lifecycle(ids[0]).await?;
    let _b = gates.lifecycle(ids[1]).await?;
    let rows = s.sessions.snapshot().await?.records;
    let r = grant(&owner, &s, &rows, &peer, action)?;
    if !v["route_id"].is_null() && v["route_id"] != r["route_id"] {
        return Err(denied());
    }
    let mut args = json!({"envelope_id":format!("handoff_{suffix}"),"source_session_id":owner.id,"source_run_id":owner.run,"target_session_id":peer,"body":body,"idempotency_key":key,
 "source_user_instruction":"","source_user_delegation_action":"","authorization_kind":"configured_route","authorization_route_id":r["route_id"],"authorization_pair_id":r["pair_id"],"initial_status":"stored"});
    if owner.is_auto_reply() {
        args["reply_to_message_id"] = v["reply_to_message_id"].clone();
    }
    if exchange.is_some() || action == "request_reply" {
        let mut a = args.clone();
        a["exchange_id"] = json!(id);
        if exchange.is_some() {
            a["automatic"] = json!(owner.is_auto_reply());
            a["inbound_leg_id"] = v["inbound_leg_id"].clone();
            a["request_response"] = json!(action == "request_reply");
        } else {
            a["leg_id"] = json!(format!("leg_{suffix}"));
            a["authorization_source_run_id"] = json!(owner.run);
            a["requester_session_id"] = json!(owner.id);
            a["responder_session_id"] = json!(peer);
            a["initial_action"] = json!(action);
            a["max_legs"] = json!(6);
            a["reciprocal_route_effect_id"] = json!("");
            a["expires_at"] = json!(
                (chrono::Utc::now() + chrono::Duration::hours(24))
                    .to_rfc3339_opts(chrono::SecondsFormat::Secs, false)
            );
        }
        args["exchange"] = a;
    }
    let mut result = deletion::store(&s, &rows, args).await?;
    let mid = result["message_id"]
        .as_str()
        .ok_or_else(invalid)?
        .to_owned();
    let has_leg = exchange.is_some() || action == "request_reply";
    let (mail, leg) = deletion::with_db(&s, move |db| {
        let mail = agentsdock_cross_chat::handoff_snapshot(db, &mid).map_err(unavailable)?;
        let leg = if has_leg {
            agentsdock_cross_chat::native_mail::receipt(db, &mid).map_err(unavailable)?
        } else {
            Value::Null
        };
        Ok((mail, leg))
    })
    .await?;
    result["handoff"] = handoff::envelope(&mail, &rows, false);
    if !leg.is_null() {
        let lid = leg["id"].as_str().ok_or_else(invalid)?;
        result["exchange_id"] = json!(id);
        result["leg_id"] = json!(lid);
        if waiting {
            result["live_response"] = json!({"status":"waiting","exchange_id":id,"inbound_leg_id":lid,"lease_id":lease(&owner,&id,lid)})
        }
    }
    Ok(result)
}
pub(crate) async fn poll(
    s: Arc<ServiceState>,
    owner: Scope,
    id: &str,
    leg: &str,
    q: &str,
) -> Result<Value> {
    let mut seconds = 10;
    let mut found = false;
    for (k, v) in form_urlencoded::parse(q.as_bytes()) {
        match k.as_ref() {
            "lease_id" if !found && mcp::equal(&v, &lease(&owner, id, leg)) => found = true,
            "timeout_seconds" => {
                seconds = v
                    .parse::<u64>()
                    .ok()
                    .filter(|n| (1..=3600).contains(n))
                    .ok_or_else(denied)?
            }
            _ => return Err(denied()),
        }
    }
    if !found {
        return Err(denied());
    }
    let end = tokio::time::Instant::now() + std::time::Duration::from_secs(seconds);
    loop {
        let (ex, legs) = snapshot(&s, id).await?;
        let inbound = legs
            .iter()
            .find(|l| {
                l["id"] == leg
                    && l["source_session_id"] == owner.id
                    && l["source_owner_run_id"] == owner.run
                    && truth(&l["expects_reply"])
            })
            .ok_or_else(denied)?;
        let peer = inbound["target_session_id"].as_str().ok_or_else(denied)?;
        let r = grant(
            &owner,
            &s,
            &s.sessions.snapshot().await?.records,
            peer,
            "request_reply",
        )?;
        if r["pair_id"] != ex["authorization_pair_id"]
            || ex["expires_at"].as_str().unwrap_or("") <= timestamp()?.as_str()
            || matches!(
                ex["status"].as_str(),
                Some("cancelled" | "expired" | "failed")
            )
        {
            return Err(error(410, "Exchange ended"));
        }
        if let Some(reply) = legs
            .iter()
            .find(|l| l["parent_leg_id"] == leg && l["target_session_id"] == owner.id)
        {
            let lid = reply["id"].as_str().ok_or_else(denied)?.to_owned();
            let rid = leg.to_owned();
            deletion::with_db(&s,move|db|{
                let count:i64=db.query_row("SELECT COUNT(*) FROM native_exchange_mail n JOIN chat_mailbox_messages m ON m.message_id=n.message_id WHERE n.leg_id IN (?,?) AND m.excluded_at IS NULL",[lid,rid],|row|row.get(0)).map_err(unavailable)?;
                if count!=2{return Err(denied())} Ok(())
            }).await?;
            owner
                .current(&s, &s.sessions.snapshot().await?.records)?
                .iter()
                .find(|v| **v == r)
                .ok_or_else(denied)?;
            return Ok(
                json!({"status":"received","exchange_id":id,"leg_id":reply["id"],"body":reply["body"],"expects_reply":truth(&reply["expects_reply"])}),
            );
        }
        if tokio::time::Instant::now() >= end {
            return Ok(json!({"status":"waiting","exchange_id":id,"inbound_leg_id":leg}));
        }
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
}
