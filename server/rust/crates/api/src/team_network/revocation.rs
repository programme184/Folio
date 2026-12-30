//! Retire the exact confirmed peer first. Replay Hub projection even when a
//! retry finds a committed idempotency record in the credential database.
use super::*;
use axum::{Json, routing::post};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
fn verify(s: &ServiceState, b: &Value) -> Result<()> {
    s.ownership.validate().map_err(invalid)?;
    if s.token.is_empty()
        || b["confirmed"] != true
        || !b["request_id"].as_str().is_some_and(decisions::uuid)
        || b["expected_server_identity"] != crate::search::identity(s).map_err(invalid)?
        || b["expected_server_instance_id"] != s.control.instance
    {
        return Err(conflict());
    }
    Ok(())
}
fn revoke(s: &ServiceState, id: &str, b: &Value) -> Result<Value> {
    verify(s, b)?;
    if !decisions::uuid(id) || b.as_object().is_none_or(|o| o.len() != 6) {
        return Err(conflict());
    }
    let team = b["team_id"]
        .as_str()
        .filter(|t| !t.is_empty() && t.len() <= 128)
        .ok_or_else(conflict)?;
    let fp = b["expected_certificate_fingerprint"]
        .as_str()
        .filter(|f| {
            f.strip_prefix("sha256:").is_some_and(|v| {
                v.len() == 64
                    && v.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            })
        })
        .ok_or_else(conflict)?;
    let op = b["request_id"].as_str().ok_or_else(conflict)?;
    let actor = "service_managed_server";
    let mut req = json!({"peer_id":id,"team_id":team,"expected_certificate_fingerprint":fp,"revoked_by":actor});
    req.sort_all_objects();
    let digest = Sha256::digest(req.to_string()).to_vec();
    let mut db = open_db(s, true, true)?.ok_or_else(conflict)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(invalid)?;
    let prior:Option<Vec<u8>>=tx.query_row("SELECT request_digest FROM idempotency_records WHERE realm='peer-revoke' AND operation_id=?",[op],|r|r.get(0)).optional().map_err(invalid)?;
    let now = chrono::Utc::now().timestamp();
    if let Some(old) = prior {
        if old != digest {
            return Err(conflict());
        }
    } else {
        if tx.execute("UPDATE peers SET status='revoked',revoked_at=?,revoked_by=? WHERE id=? AND team_id=? AND status='active' AND EXISTS (SELECT 1 FROM peer_certificates c WHERE c.peer_id=peers.id AND c.fingerprint=? AND c.superseded_at IS NULL AND c.activation_required=0)",params![now,actor,id,team,fp]).map_err(invalid)?!=1{return Err(conflict())}
        tx.execute("UPDATE peer_certificates SET revoked_at=coalesce(revoked_at,?1),valid_until=min(valid_until,?1) WHERE peer_id=?2",params![now,id]).map_err(invalid)?;
        tx.execute("UPDATE peer_routes SET status='revoked',revoked_at=?1,updated_at=?1,revision=?2 WHERE (peer_id=?3 OR audience_peer_id=?3) AND status='active'",params![now,format!("rev_{}",uuid::Uuid::new_v4().simple()),id]).map_err(invalid)?;
        tx.execute("UPDATE relay_envelopes SET status='expired',lease_owner=NULL,lease_token_hash=NULL,lease_expires_at=NULL WHERE status IN ('queued','claimed') AND (source_peer_id=?1 OR target_peer_id=?1 OR source_route_id IN (SELECT id FROM peer_routes WHERE peer_id=?1 OR audience_peer_id=?1) OR target_route_id IN (SELECT id FROM peer_routes WHERE peer_id=?1 OR audience_peer_id=?1))",[id]).map_err(invalid)?;
        tx.execute("INSERT INTO audit_events(occurred_at,actor,action,object_id,detail_json) VALUES(?,?,'peer.revoke',?,'{}')",params![now,actor,id]).map_err(invalid)?;
        tx.execute("INSERT INTO idempotency_records(realm,operation_id,request_digest,response_json,created_at) VALUES('peer-revoke',?,?,?,?)",params![op,digest,json!({"peer_id":id,"status":"revoked","revoked_at":now}).to_string(),now]).map_err(invalid)?;
    }
    tx.commit().map_err(invalid)?;
    let file = Directory::open(&s.state_directory, true)
        .and_then(|r| r.open_child("team-hub", true))
        .and_then(|d| d.open_read("team-hub.sqlite3"))
        .map_err(invalid)?;
    drop(file);
    let mut hub = Connection::open_with_flags(
        s.state_directory.join("team-hub/team-hub.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(invalid)?;
    hub.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA foreign_keys=ON")
        .map_err(invalid)?;
    let tx = hub
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(invalid)?;
    let principal = format!("service_secure_peer_{}", id.replace('-', ""));
    tx.execute("UPDATE nodes SET status='offline',last_seen_at=?1 WHERE team_id=?2 AND status='active' AND id IN (SELECT node_id FROM network_peer_bindings WHERE peer_id=?3 AND team_id=?2 AND status='active')",params![now,team,id]).map_err(invalid)?;
    tx.execute("UPDATE network_peer_bindings SET status='revoked',revoked_at=? WHERE peer_id=? AND team_id=? AND status='active'",params![now,id,team]).map_err(invalid)?;
    tx.execute("UPDATE memberships SET status='revoked',updated_at=? WHERE team_id=? AND principal_id=? AND status='active'",params![now,team,principal]).map_err(invalid)?;
    tx.execute(
        "UPDATE principals SET status='revoked',updated_at=? WHERE id=? AND status='active'",
        params![now, principal],
    )
    .map_err(invalid)?;
    tx.commit().map_err(invalid)?;
    let peer = read_pairs(
        s,
        &crate::search::identity(s).map_err(invalid)?,
        true,
        Some(team),
    )?
    .into_iter()
    .find(|r| r["connection_id"] == id)
    .ok_or_else(conflict)?;
    Ok(json!({"peer":peer}))
}
fn retired() -> Error {
    error(
        409,
        "Cross-server agent routes are retired. Use Team Network Inbox.",
    )
}
fn retire(s: &ServiceState, key: &str, b: &Value) -> Result<Value> {
    verify(s, b)?;
    let id = b["expected_connection_id"]
        .as_str()
        .filter(|v| decisions::uuid(v))
        .ok_or_else(conflict)?;
    let rev = b["expected_revision"]
        .as_str()
        .filter(|v| crate::inbox::policy::valid(v, "rev_"))
        .ok_or_else(conflict)?;
    if !decisions::uuid(key) || b.as_object().is_none_or(|o| o.len() != 6) {
        return Err(conflict());
    }
    let ts = chrono::Utc::now().timestamp();
    if let Some(db) = open_db(s, false, true)? {
        let changed=db.execute("UPDATE client_routes SET status='revoked',revoke_pending=0,revoke_expected_revision=NULL,revoke_idempotency_key=NULL,updated_at=? WHERE route_id=? AND connection_id=? AND revision=? AND status IN ('publishing','active')",params![ts,key,id,rev]).map_err(invalid)?;
        if changed == 1 {
            return Err(retired());
        }
    }
    let mut db = open_db(s, true, true)?.ok_or_else(conflict)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(invalid)?;
    if tx.execute("UPDATE peer_routes SET status='revoked',revision=?,revoked_at=?,updated_at=? WHERE id=? AND audience_peer_id=? AND revision=? AND target_kind='host' AND status='active'",params![format!("rev_{}",uuid::Uuid::new_v4().simple()),ts,ts,key,id,rev]).map_err(invalid)?!=1{return Err(conflict())}
    tx.execute("UPDATE relay_exchanges SET status='expired' WHERE status='open' AND id IN (SELECT exchange_id FROM relay_envelopes WHERE source_route_id=?1 OR target_route_id=?1)",[key]).map_err(invalid)?;
    tx.execute("UPDATE relay_envelopes SET status='expired',lease_owner=NULL,lease_token_hash=NULL,lease_expires_at=NULL WHERE status IN ('queued','claimed') AND (source_route_id=?1 OR target_route_id=?1)",[key]).map_err(invalid)?;
    tx.commit().map_err(invalid)?;
    Err(retired())
}
async fn run<const PEER: bool>(
    State(s): S,
    Path(id): Path<String>,
    Json(b): Json<Value>,
) -> Response {
    let mut r = response(
        tokio::task::spawn_blocking(move || {
            let _guard = MEMBER_LOCK.blocking_lock();
            if PEER {
                revoke(&s, &id, &b)
            } else {
                retire(&s, &id, &b)
            }
        })
        .await
        .unwrap_or_else(|_| Err(invalid(()))),
    );
    r.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    r
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/api/admin/secure-peers/v1/peers/{peer_id}/revoke",
            post(run::<true>),
        )
        .route(
            "/api/admin/secure-peers/v1/routes/{route_id}/revoke",
            post(run::<false>),
        )
        // Python intentionally returns 409 here even on a paired host.
        .route(
            "/api/admin/secure-peers/v1/routes",
            post(|State(s): S, Json(b): Json<Value>| async move {
                response(verify(&s, &b).and_then(|_| Err(retired())))
            }),
        )
}
