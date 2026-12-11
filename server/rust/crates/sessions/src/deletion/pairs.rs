//! Exact surviving reciprocal members, including stored pending stages. Route
//! and historical-audit normalization are explicit policy observations.
use crate::{Error, Mutation, Result};
use serde_json::{Value, json};
use std::collections::BTreeMap;

use super::routes::tagged;
fn rows(value: &Value) -> &[Value] {
    value.as_array().map(Vec::as_slice).unwrap_or(&[])
}
/// All journals are validated before the first mutation or audit allocation.
pub fn discover(deleted: &[Value], session_id: &str, peers: &Value) -> Result<Vec<Value>> {
    let mut members = vec![];
    for route in deleted {
        let Some(pair) = route["pair_id"].as_str().filter(|v| !v.is_empty()) else {
            continue;
        };
        let Some(peer_id) = route["target_session_id"].as_str() else {
            return Err(Error::Invalid("Invalid normalized route"));
        };
        let Some(peer) = peers.get(peer_id) else {
            continue;
        };
        let reverse = rows(&peer["routes"]).iter().find(|reverse| {
            reverse["target_session_id"] == session_id
                && reverse["pair_id"] == pair
                && reverse["route_id"] == route["paired_route_id"]
                && reverse["paired_route_id"] == route["route_id"]
        });
        if let Some(reverse) = reverse {
            let revoked = peer["revoked"].as_array().ok_or(Error::Rule(
                503,
                "the route revocation journal requires repair",
            ))?;
            if revoked
                .iter()
                .any(|id| !id.as_str().is_some_and(|id| tagged(id, "route_")))
            {
                return Err(Error::Rule(
                    503,
                    "the route revocation journal requires repair",
                ));
            }
            members.push(json!({"peer_id":peer_id,"route":reverse}));
        }
    }
    Ok(members)
}
pub fn plan(
    members: &[Value],
    peers: &Value,
    ids: &[Value],
    now: &str,
    limit: usize,
) -> Result<BTreeMap<String, Mutation>> {
    if ids.len() != members.len() || limit == 0 {
        return Err(Error::Invalid("Invalid delete audit allocation"));
    }
    let mut changes = BTreeMap::new();
    for (member, audit_id) in members.iter().zip(ids) {
        let peer_id = member["peer_id"]
            .as_str()
            .ok_or(Error::Invalid("Invalid delete peer"))?;
        let peer = &peers[peer_id];
        let route = &member["route"];
        if !audit_id.as_str().is_some_and(|s| tagged(s, "audit_")) {
            return Err(Error::Invalid("Invalid delete audit identity"));
        }
        let mut patch = Mutation::default();
        patch.set.insert(
            "provider_cross_chat_routes".into(),
            Value::Array(
                rows(&peer["routes"])
                    .iter()
                    .filter(|r| r["route_id"] != route["route_id"])
                    .cloned()
                    .collect(),
            ),
        );
        let mut revoked = vec![];
        for value in rows(&peer["revoked"])
            .iter()
            .chain(std::iter::once(&route["route_id"]))
        {
            if !revoked.contains(value) {
                revoked.push(value.clone());
            }
        }
        patch.set.insert(
            "_revoked_provider_cross_chat_route_ids".into(),
            Value::Array(revoked),
        );
        let mut audit = rows(&peer["audit"]).to_vec();
        audit.push(json!({"audit_id":audit_id,"event":"deleted","timestamp":now,"route_id":route["route_id"],"revision":route["revision"],"alias":route["alias"],"target_session_id":route["target_session_id"],"actions":route["actions"]}));
        if audit.len() > limit {
            audit.drain(..audit.len() - limit);
        }
        patch.set.insert(
            "provider_cross_chat_route_audit".into(),
            Value::Array(audit),
        );
        patch.set.insert("updated_at".into(), json!(now));
        if changes.insert(peer_id.into(), patch).is_some() {
            return Err(Error::Invalid("Duplicate normalized delete peer"));
        }
    }
    Ok(changes)
}
pub struct Request {
    pub audits: BTreeMap<String, AuditObservation>,
    pub audit_ids: Vec<Value>,
    pub now: String,
    pub audit_limit: usize,
}
pub struct AuditObservation {
    pub stored: Value,
    pub normalized: Vec<Value>,
}
