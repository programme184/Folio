//! Persisted cross-chat authorization projection, including hidden pending
//! stages. Public grant ceilings are a separate application decision.
use crate::scalar;
use serde_json::{Value, json};
use std::collections::BTreeSet;
pub(super) fn tagged(value: &str, prefix: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|v| {
        v.len() == 32
            && v.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
pub fn normalize(value: &Value) -> Vec<Value> {
    let Some(values) = value.as_array() else {
        return vec![];
    };
    let mut output = vec![];
    let mut ids = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for raw in values {
        if !raw.is_object() {
            continue;
        }
        let text = |key: &str| scalar::or_string(&raw[key], "");
        let id = text("route_id");
        let revision = text("revision");
        let target = text("target_session_id");
        let effect = text("reciprocal_origin_effect_id");
        let pair = text("pair_id");
        let reverse = text("paired_route_id");
        let alias = text("alias");
        let alias_valid = !alias.is_empty()
            && alias.len() <= 32
            && alias.as_bytes()[0].is_ascii_lowercase()
            && alias
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b));
        let Some(actions) = raw["actions"]
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= 2)
        else {
            continue;
        };
        let actions: Vec<_> = actions.iter().map(|v| scalar::or_string(v, "")).collect();
        if !alias_valid
            || actions
                .iter()
                .any(|v| !matches!(v.as_str(), "instruction" | "request_reply"))
            || (actions.len() == 2 && actions[0] == actions[1])
            || !tagged(&id, "route_")
            || !tagged(&revision, "rev_")
            || target.is_empty()
            || target.chars().count() > 128
            || ids.contains(&id)
            || aliases.contains(&alias)
            || targets.contains(&target)
            || pair.is_empty() != reverse.is_empty()
            || (!pair.is_empty()
                && (!tagged(&pair, "pair_") || !tagged(&reverse, "route_") || reverse == id))
            || (!effect.is_empty() && !tagged(&effect, "exchange_"))
        {
            continue;
        }
        let ordered: Vec<_> = ["instruction", "request_reply"]
            .into_iter()
            .filter(|v| actions.iter().any(|a| a == v))
            .collect();
        let mut row = json!({"route_id":id,"revision":revision,"alias":alias,"target_session_id":target,"actions":ordered,
            "created_at":text("created_at"),"updated_at":text("updated_at")});
        if !effect.is_empty() {
            row["reciprocal_origin_effect_id"] = json!(effect);
        }
        if !pair.is_empty() {
            row["pair_id"] = json!(pair);
            row["paired_route_id"] = json!(reverse);
        }
        ids.insert(id);
        aliases.insert(alias);
        targets.insert(target);
        output.push(row);
    }
    output
}
