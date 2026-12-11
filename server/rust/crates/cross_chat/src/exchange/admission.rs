//! Configured-route admission and immutable replay shape.
use super::*;
pub(super) fn create_route(db: &Connection, a: &Value, ctx: &Context<'_>) -> Result<Value> {
    let now = ctx.now;
    let instruction = sqlite::source_instruction(a)?;
    let id = text(a, "exchange_id")?;
    let next = text(a, "leg_id")?;
    let route = text(a, "authorization_route_id")?;
    let pair_id = d(a, "authorization_pair_id");
    let action = text(a, "initial_action")?;
    let effect = d(a, "reciprocal_route_effect_id");
    if !sqlite::identity(route, "route_") {
        return Err(Error::Invalid(
            "configured route exchange requires a route id",
        ));
    }
    if !pair_id.is_empty() && !sqlite::identity(pair_id, "pair_") {
        return Err(Error::Invalid("invalid permanent pair authorization"));
    }
    if !matches!(action, "instruction" | "request_reply") {
        return Err(Error::Invalid(
            "configured route exchange has an invalid initial action",
        ));
    }
    if !a["reciprocal_route_actions"].is_null() && !a["reciprocal_route_actions"].is_array() {
        return Err(Error::rule(
            400,
            "route actions must contain instruction and/or request_reply",
        ));
    }
    let raw = a["reciprocal_route_actions"].as_array();
    let mut actions = vec![];
    if let Some(raw) = raw.filter(|r| !r.is_empty()) {
        if raw.len() > 2
            || raw
                .iter()
                .any(|v| !matches!(v.as_str(), Some("instruction" | "request_reply")))
            || raw.len()
                != raw
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<std::collections::BTreeSet<_>>()
                    .len()
        {
            return Err(Error::rule(
                400,
                "route actions must be a unique subset of instruction and request_reply",
            ));
        }
        for action in ["instruction", "request_reply"] {
            if raw.iter().any(|v| v == action) {
                actions.push(action);
            }
        }
    }
    if effect.is_empty() != actions.is_empty()
        || (!effect.is_empty() && (effect != id || !sqlite::identity(effect, "exchange_")))
    {
        return Err(Error::Invalid(
            "configured route reciprocal effect is invalid",
        ));
    }
    let actions = actions.join(",");
    let state = if effect.is_empty() { "" } else { "pending" };
    let live = truth(a, "live_response_lease");
    let existing = exchange(db, id)?;
    if !existing.is_null() {
        let first = leg(db, next)?;
        if first.is_null() {
            return Err(Error::rule(
                409,
                "route exchange is missing its initial request",
            ));
        }
        let exchange_keys = [
            "requester_session_id",
            "authorization_source_run_id",
            "responder_session_id",
            "max_legs",
            "expires_at",
            "authorization_route_id",
            "authorization_pair_id",
            "reciprocal_route_effect_id",
            "initial_action",
            "source_user_instruction",
        ];
        let leg_keys = [
            ("source_session_id", "requester_session_id"),
            ("source_run_id", "authorization_source_run_id"),
            ("target_session_id", "responder_session_id"),
            ("body", "body"),
            ("idempotency_key", "idempotency_key"),
        ];
        if exchange_keys.iter().any(|k| existing[k] != a[k])
            || existing["authorization_kind"] != "configured_route"
            || existing["reciprocal_route_actions"] != actions
            || ![state, "applied"].contains(&d(&existing, "reciprocal_route_state"))
            || truth(&existing, "live_response_requested") != live
            || first["exchange_id"] != id
            || integer(&first, "ordinal")? != 1
            || leg_keys.iter().any(|(k, v)| first[k] != a[v])
        {
            return Err(Error::rule(
                409,
                "idempotency key was already used for a different route exchange request",
            ));
        }
        return Ok(json!([existing, first, false]));
    }
    db.execute("INSERT INTO cross_chat_exchanges (id,requester_session_id,responder_session_id,authorization_source_run_id,authorization_kind,authorization_route_id,authorization_pair_id,reciprocal_route_effect_id,reciprocal_route_actions,reciprocal_route_state,reciprocal_route_id,initial_action,source_user_instruction,live_response_requested,live_response_lease,live_response_instance_id,status,max_legs,used_legs,active_leg_id,expires_at,created_at,updated_at) VALUES (?,?,?,?,'configured_route',?,?,?,?,?,'',?,?,?,?,?,'active',?,1,?,?,?,?)",params![id,text(a,"requester_session_id")?,text(a,"responder_session_id")?,text(a,"authorization_source_run_id")?,route,pair_id,effect,actions,state,action,instruction,i64::from(live),i64::from(live),if live{ctx.instance}else{""},integer(a,"max_legs")?,next,text(a,"expires_at")?,now,now])?;
    let run = text(a, "authorization_source_run_id")?;
    insert_leg(
        db,
        NewLeg {
            id: next,
            exchange: id,
            parent: None,
            ordinal: 1,
            source: text(a, "requester_session_id")?,
            run,
            owner: run,
            target: text(a, "responder_session_id")?,
            kind: "request",
            expects: action == "request_reply",
            response: "open",
            body: text(a, "body")?,
            key: text(a, "idempotency_key")?,
            error_code: None,
            now,
        },
    )?;
    pair(db, id, next, true)
}
