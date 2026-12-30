//! Desktop-managed handoff grants. Policy and private audit share one
//! registry commit. Timeline entries are secondary, as in the Python host.
use super::*;
use crate::{session_creation::timestamp, turn_queue::publish};
use agentsdock_sessions::{Mutation, registry::Command};
use axum::{Json, http::StatusCode, response::IntoResponse};
use uuid::Uuid;
const ROUTES: &str = "provider_cross_chat_routes";
const AUDIT: &str = "provider_cross_chat_route_audit";
const REVOKED: &str = "_revoked_provider_cross_chat_route_ids";
pub(super) async fn retire(s: &Arc<ServiceState>) -> Result<()> {
    if !s
        .state_directory
        .join("cross_chat.sqlite3")
        .try_exists()
        .map_err(unavailable)?
    {
        return Ok(());
    }
    let snap = s.sessions.snapshot().await?;
    let mut revoked = vec![];
    for (owner, row) in snap.records.iter() {
        if let Some(ids) = row[REVOKED].as_array() {
            for route in ids
                .iter()
                .filter_map(Value::as_str)
                .filter(|v| valid(v, "route_"))
            {
                revoked.push((owner.clone(), route.to_owned()))
            }
        }
    }
    if revoked.is_empty() {
        return Ok(());
    }
    let now = timestamp()?;
    deletion::with_db(s, move |db| {
        agentsdock_cross_chat::retire_routes(db, &revoked, &now).map_err(unavailable)
    })
    .await
}
pub(super) fn tagged(prefix: &str) -> String {
    format!("{prefix}_{}", Uuid::new_v4().simple())
}
pub(crate) fn valid(v: &str, prefix: &str) -> bool {
    v.strip_prefix(prefix).is_some_and(|tail| {
        tail.len() == 32
            && tail
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
fn validate(row: &Value) -> Result<()> {
    if !row["_pending_provider_cross_chat_route_grant"].is_null() {
        return Err(error(503, "Cross-chat grant still reconciling"));
    }
    if let Some(raw) = row.get(ROUTES)
        && raw
            .as_array()
            .is_none_or(|a| a.len() != configured(row).len())
    {
        return Err(error(503, "Route registry needs repair"));
    }
    Ok(())
}
fn settings(body: &Value, create: bool) -> Result<Value> {
    let mut patch = json!({});
    if create || body.get("alias").is_some() {
        let alias = body["alias"]
            .as_str()
            .ok_or_else(|| error(422, "Missing alias"))?;
        if alias.is_empty()
            || alias.len() > 32
            || !alias.as_bytes()[0].is_ascii_lowercase()
            || !alias
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
        {
            return Err(error(400, "Invalid route alias"));
        }
        patch["alias"] = json!(alias);
    }
    if let Some(raw) = body.get("actions") {
        let values = raw
            .as_array()
            .ok_or_else(|| error(422, "Invalid actions"))?;
        let ordered = ["instruction", "request_reply"]
            .into_iter()
            .filter(|a| values.iter().any(|v| v == *a))
            .collect::<Vec<_>>();
        if values.is_empty() || ordered.len() != values.len() {
            return Err(error(400, "Invalid or duplicate actions"));
        }
        patch["actions"] = json!(ordered)
    } else if create {
        patch["actions"] = json!(["instruction"])
    }
    if patch == json!({}) {
        return Err(error(400, "Route update is empty"));
    }
    Ok(patch)
}

pub(super) fn change(
    owner: &str,
    row: &Value,
    member: &Value,
    verb: &str,
    ts: &str,
) -> Result<Command> {
    validate(row)?;
    let mut routes = configured(row);
    let mut mutation = Mutation::default();
    if verb == "deleted" {
        routes.retain(|r| r["route_id"] != member["route_id"]);
        let mut ids = match row.get(REVOKED) {
            None => vec![],
            Some(v) => v
                .as_array()
                .filter(|a| {
                    a.iter()
                        .all(|v| v.as_str().is_some_and(|s| valid(s, "route_")))
                })
                .cloned()
                .ok_or_else(|| error(503, "Route revocation journal needs repair"))?,
        };
        if !ids.contains(&member["route_id"]) {
            ids.push(member["route_id"].clone())
        }
        mutation.set.insert(REVOKED.into(), Value::Array(ids));
    } else if verb == "updated" {
        let found = routes
            .iter_mut()
            .find(|r| r["route_id"] == member["route_id"])
            .ok_or_else(|| error(409, "Missing route"))?;
        *found = member.clone();
    } else {
        routes.push(member.clone())
    }
    let mut audit = match row.get(AUDIT) {
        Some(v) => v
            .as_array()
            .cloned()
            .ok_or_else(|| error(503, "Route audit needs repair"))?,
        None => vec![],
    };
    audit.push(json!({"audit_id":tagged("audit"),"event":verb,"timestamp":ts,"route_id":member["route_id"],"revision":member["revision"],"target_session_id":member["target_session_id"],"alias":member["alias"],"actions":member["actions"]}));
    audit.drain(..audit.len().saturating_sub(64));
    mutation.set.insert(AUDIT.into(), Value::Array(audit));
    mutation.set.insert(ROUTES.into(), Value::Array(routes));
    mutation.set.insert("updated_at".into(), json!(ts));
    Ok(Command::Patch {
        id: owner.into(),
        mutation,
    })
}
pub(crate) const FIELDS: &[&str] = &[
    "route_id",
    "revision",
    "target_session_id",
    "alias",
    "actions",
    "message",
];
async fn mutate(
    s: Arc<ServiceState>,
    id: String,
    rid: Option<String>,
    body: Value,
    delete: bool,
) -> Result<Response> {
    let create = rid.is_none();
    if let Some(key) = &rid {
        if !valid(key, "route_") {
            return Err(error(if delete { 400 } else { 404 }, "Invalid route ID"));
        }
        if !body["expected_revision"]
            .as_str()
            .is_some_and(|v| valid(v, "rev_"))
        {
            return Err(error(400, "Invalid expected_revision"));
        }
    }
    let patch = if delete {
        Value::Null
    } else {
        settings(&body, create)?
    };
    let receipts = s.turn_receipts.as_ref().ok_or_else(|| unavailable(()))?;
    // Lock both participants in stable order. A revision fence protects
    // discovery against a route being changed while the locks are acquired.
    let initial = s.sessions.snapshot().await?;
    let src = initial
        .records
        .get(&id)
        .ok_or_else(|| error(404, "session not found"))?;
    let target = if create {
        body["target_session_id"]
            .as_str()
            .filter(|v| !v.is_empty() && v.chars().count() <= 128)
            .ok_or_else(|| error(422, "Invalid target"))?
            .to_string()
    } else {
        configured(src)
            .into_iter()
            .find(|r| r["route_id"].as_str() == rid.as_deref())
            .and_then(|r| r["target_session_id"].as_str().map(String::from))
            .unwrap_or_default()
    };
    if target == id || target.trim() != target {
        return Err(error(400, "Invalid route target"));
    }
    let mut owners = vec![id.clone()];
    if !target.is_empty() {
        owners.push(target.clone())
    }
    owners.sort();
    let mut guards = vec![];
    for owner in &owners {
        guards.push(receipts.lifecycle(owner).await?)
    }
    let snap = s.sessions.snapshot().await?;
    let rows = &snap.records;
    let source = rows
        .get(&id)
        .ok_or_else(|| error(404, "session not found"))?;
    validate(source)?;
    if !crate::native_turn_events::enabled(&s, source) {
        return Err(error(409, "Source chat needs migration"));
    }
    let routes = configured(source);
    let public = |r: &Value| project_route(&s, rows, source, r);
    let now = timestamp()?;
    let (verb, mut member) = if create {
        if let Some(r) = routes.iter().find(|r| {
            r["alias"] == patch["alias"]
                && r["target_session_id"] == target
                && r["actions"] == patch["actions"]
        }) {
            return Ok(response(Ok(json!({"route":public(r)}))));
        }
        let peer = rows
            .get(&target)
            .ok_or_else(|| error(404, "Target chat not found"))?;
        if truth(&peer["archived"])
            || truth(&peer["_fork_initializing"])
            || !crate::native_turn_events::enabled(&s, peer)
        {
            return Err(error(409, "Target chat unavailable"));
        }
        if routes.iter().any(|r| r["target_session_id"] == target) {
            return Err(error(409, "Target chat already configured"));
        }
        (
            "created",
            json!({"route_id":tagged("route"),"revision":tagged("rev"),"alias":patch["alias"],"actions":patch["actions"],"target_session_id":target,"created_at":now,"updated_at":now}),
        )
    } else {
        let current = routes
            .iter()
            .find(|r| r["route_id"].as_str() == rid.as_deref());
        let Some(r) = current.filter(|r| {
            r["revision"] == body["expected_revision"] && r["target_session_id"] == target
        }) else {
            return Ok((StatusCode::CONFLICT,Json(json!({"detail":{"code":"route_revision_conflict","message":"Route changed; refresh before editing","current_route":current.map(public)}}))).into_response());
        };
        if delete {
            ("deleted", r.clone())
        } else {
            let mut next = r.clone();
            for k in ["alias", "actions"] {
                if let Some(v) = patch.get(k) {
                    next[k] = v.clone()
                }
            }
            next["revision"] = json!(tagged("rev"));
            next["updated_at"] = json!(now);
            ("updated", next)
        }
    };
    if !delete
        && routes
            .iter()
            .any(|r| r["route_id"] != member["route_id"] && r["alias"] == member["alias"])
    {
        return Err(error(409, "Route alias already configured"));
    }
    // A single route never grants its reverse. Bind only two independently
    // configured directions under both lifecycle locks and one registry CAS.
    let mut changes = Vec::new();
    if create
        && source["backend"] == "codex"
        && !truth(&source["archived"])
        && rows[&target]["backend"] == "codex"
    {
        let peer = &rows[&target];
        validate(peer)?;
        if let Some(mut reverse) = grants(peer)
            .into_iter()
            .find(|r| r["target_session_id"] == id)
        {
            if reverse["pair_id"].is_string() || reverse["reciprocal_origin_effect_id"].is_string()
            {
                return Err(error(409, "Peer route needs reconciliation"));
            }
            let pair = json!(tagged("pair"));
            member["pair_id"] = pair.clone();
            member["paired_route_id"] = reverse["route_id"].clone();
            reverse["pair_id"] = pair;
            reverse["paired_route_id"] = member["route_id"].clone();
            reverse["revision"] = json!(tagged("rev"));
            reverse["updated_at"] = json!(now);
            changes.push((target.clone(), reverse, "updated"));
        }
    }
    changes.push((id.clone(), member.clone(), verb));
    if delete
        && member["pair_id"].is_string()
        && let Some(other) = rows.get(&target)
    {
        validate(other)?;
        if let Some(reverse) = configured(other).into_iter().find(|r| {
            r["route_id"] == member["paired_route_id"]
                && r["paired_route_id"] == member["route_id"]
                && r["pair_id"] == member["pair_id"]
                && r["target_session_id"] == id
        }) {
            if !crate::native_turn_events::enabled(&s, other) {
                return Err(error(409, "Peer chat needs migration"));
            }
            changes.push((target.clone(), reverse, "deleted"))
        }
    }
    let commands = changes
        .iter()
        .map(|(owner, r, operation)| change(owner, &rows[owner], r, operation, &now))
        .collect::<Result<Vec<_>>>()?;
    s.sessions
        .transact(Command::Batch(commands), Some(snap.revision))
        .await?;
    if delete && retire(&s).await.is_err() {
        eprintln!("Revocation committed; delivery retirement pending recovery")
    }
    for (owner, r, verb) in changes {
        let action = match verb {
            "deleted" => "Removed",
            "created" => "Created",
            _ => "Updated",
        };
        let event = json!({"id":Uuid::new_v4().simple().to_string(),"type":format!("agent_handoff_route_{verb}"),"backend":"codex","ts":now,"route_id":r["route_id"],"revision":r["revision"],"alias":r["alias"],"target_session_id":r["target_session_id"],"actions":r["actions"],
            "message":format!("{action} approved agent handoff route @{}.",r["alias"].as_str().unwrap_or(""))});
        if publish(&s, &owner, event).await.is_err() {
            eprintln!("Handoff route committed without timeline entry")
        }
    }
    // Cancellation publication takes each session gate in turn.
    drop(guards);
    if delete
        && s.state_directory.join("cross_chat.sqlite3").exists()
        && cancellation::recover(&s).await.is_err()
    {
        eprintln!("Revoked delivery cleanup pending recovery");
    }
    Ok(response(Ok(if delete {
        json!({"ok":true,"deleted":true,"route_id":rid})
    } else {
        json!({"route":public(&member)})
    })))
}
async fn run(
    s: Arc<ServiceState>,
    id: String,
    key: Option<String>,
    body: Value,
    delete: bool,
) -> Response {
    tokio::spawn(mutate(s, id, key, body, delete))
        .await
        .unwrap_or_else(|_| Err(unavailable(())))
        .unwrap_or_else(|e| response(Err(e)))
}
pub(crate) async fn create(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    run(s, id, None, body, false).await
}
pub(crate) async fn update(
    State(s): State<Arc<ServiceState>>,
    Path((id, key)): Path<(String, String)>,
    Json(body): Json<Value>,
) -> Response {
    run(s, id, Some(key), body, false).await
}
pub(crate) async fn remove(
    State(s): State<Arc<ServiceState>>,
    Path((id, key)): Path<(String, String)>,
    RawQuery(raw): RawQuery,
) -> Response {
    let rev = form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes())
        .find(|(k, _)| k == "expected_revision")
        .map(|(_, v)| v.into_owned());
    run(s, id, Some(key), json!({"expected_revision":rev}), true).await
}
