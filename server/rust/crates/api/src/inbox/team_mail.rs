//! Session-owned Team Mail permissions. A stored binding alone is never proof
//! of a live, authenticated transport.
use super::*;
use agentsdock_sessions::{Mutation, registry::Command};
use std::collections::HashSet;
const KEY: &str = "provider_team_mail_routes";
const PENDING: &str = "_pending_provider_team_mail_grant";
fn text(v: &Value, n: usize) -> bool {
    v.as_str().is_some_and(|t| {
        !t.is_empty() && t.chars().count() <= n && !t.chars().any(char::is_control)
    })
}
pub(crate) fn parse(row: &Value) -> Result<Vec<Value>> {
    let Some(raw) = row.get(KEY) else {
        return Ok(vec![]);
    };
    let invalid = || error(503, "Invalid Team Mail grant registry");
    let mut ids = HashSet::new();
    let mut targets = HashSet::new();
    let routes = raw
        .as_array()
        .filter(|a| a.len() <= 16)
        .ok_or_else(invalid)?;
    for r in routes {
        let b = &r["durable_server_binding"];
        if !policy::valid(r["route_id"].as_str().unwrap_or(""), "mailgrant_")
            || !policy::valid(r["revision"].as_str().unwrap_or(""), "rev_")
            || !ids.insert(&r["route_id"])
            || !targets.insert((&r["team_id"], &r["target_id"]))
            || !["team_id", "target_id", "display_name"]
                .iter()
                .all(|k| text(&r[*k], 256))
            || r["recipient_kind"] != "server"
            || b.as_object().is_none_or(|o| o.len() != 6)
            || b["version"].as_u64() != Some(1)
            || b["team_id"] != r["team_id"]
            || b["target_id"] != r["target_id"]
            || !["hub_id", "server_identity", "lifecycle_id"]
                .iter()
                .all(|k| text(&b[*k], 512))
        {
            return Err(invalid());
        }
    }
    Ok(routes.clone())
}
async fn execute(
    s: Arc<ServiceState>,
    id: String,
    remove: Option<(String, String)>,
) -> Result<Value> {
    let _lock = s
        .turn_receipts
        .as_ref()
        .ok_or_else(|| unavailable(()))?
        .lifecycle(&id)
        .await?;
    let snap = s.sessions.snapshot().await?;
    let source = snap
        .records
        .get(&id)
        .ok_or_else(|| error(404, "Chat not found"))?;
    if !source[PENDING].is_null() {
        return Err(error(503, "Team Mail grant still reconciling"));
    }
    let mut routes = parse(source)?;
    if let Some((key, rev)) = remove {
        if !policy::valid(&key, "mailgrant_") || !policy::valid(&rev, "rev_") {
            return Err(error(400, "Invalid mail route revision"));
        }
        let Some(pos) = routes
            .iter()
            .position(|r| r["route_id"] == key && r["revision"] == rev)
        else {
            return Err(error(409, "Route revision conflict"));
        };
        routes.remove(pos);
        let mut mutation = Mutation::default();
        mutation.set.insert(KEY.into(), Value::Array(routes));
        s.sessions
            .transact(Command::Patch { id, mutation }, Some(snap.revision))
            .await?;
        return Ok(json!({"ok":true,"deleted":true,"route_id":key}));
    }
    let reason = if truth(&source["archived"]) {
        "source_archived"
    } else {
        "target_unavailable"
    };
    #[cfg(feature = "team-member")]
    let active = if !routes.is_empty() && !truth(&source["archived"]) {
        drop(_lock);
        let verified = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            crate::team_network::member::provider::visible_routes(&s, &routes),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or_default();
        let latest = s.sessions.snapshot().await?;
        if !latest.records.get(&id).is_some_and(|r| {
            r[KEY] == source[KEY] && r[PENDING].is_null() && !truth(&r["archived"])
        }) {
            return Err(error(409, "Team Mail grants changed. Refresh to continue"));
        }
        verified
    } else {
        Vec::new()
    };
    let list = routes
        .iter()
        .map(|r| {
            let mut item = json!({"available":false,"unavailable_reason":reason});
            #[cfg(feature = "team-member")]
            if active.contains(&r["route_id"]) {
                item = json!({"available":true,"unavailable_reason":null});
            }
            for field in [
                "route_id",
                "revision",
                "team_id",
                "target_id",
                "recipient_kind",
                "display_name",
                "created_at",
                "updated_at",
            ] {
                item[field] = if text(&r[field], if field.ends_with("_at") { 40 } else { 256 }) {
                    r[field].clone()
                } else {
                    json!("")
                };
            }
            item
        })
        .collect::<Vec<_>>();
    Ok(json!({"routes":list,"max_routes":16}))
}
pub(crate) async fn list(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(execute(s, id, None).await)
}
pub(crate) async fn remove(
    State(s): State<Arc<ServiceState>>,
    Path((id, key)): Path<(String, String)>,
    RawQuery(q): RawQuery,
) -> Response {
    let mut revisions = form_urlencoded::parse(q.as_deref().unwrap_or("").as_bytes())
        .filter(|(k, _)| k == "expected_revision");
    let Some((_, rev)) = revisions.next().filter(|_| revisions.next().is_none()) else {
        return response(Err(error(400, "Expected one revision")));
    };
    response(
        tokio::spawn(execute(s, id, Some((key, rev.into_owned()))))
            .await
            .unwrap_or_else(|_| Err(unavailable(()))),
    )
}
