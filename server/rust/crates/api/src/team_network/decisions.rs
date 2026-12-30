//! Local negative decisions require exact identities even when no listener is active.
use super::*;
use axum::{Json, routing::post};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};
pub(super) fn uuid(key: &str) -> bool {
    uuid::Uuid::parse_str(key).is_ok_and(|id| id.get_version_num() == 4 && id.to_string() == key)
}
fn target<'a>(b: &'a Value, k: &str) -> Result<&'a str> {
    b[k].as_str()
        .filter(|t| (8..=240).contains(&t.len()) && !t.chars().any(char::is_control))
        .ok_or_else(conflict)
}
fn reject(s: &ServiceState, id: &str, actor: &str, b: &Value) -> Result<()> {
    let peer = target(b, "expected_peer_server_identity")?;
    let hash = target(b, "expected_transcript_hash")?;
    let reason = if b["reason"].is_null() || b["reason"] == "" {
        "Rejected by host operator"
    } else {
        b["reason"].as_str().ok_or_else(conflict)?.trim()
    };
    if hash.len() != 64
        || !hash
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        || reason.is_empty()
        || reason.chars().count() > 160
        || reason.chars().any(char::is_control)
    {
        return Err(error(422, "Invalid rejection details"));
    }
    let request = b["request_id"].as_str().ok_or_else(conflict)?;
    let mut body = json!({"pairing_id":id,"rejected_by":actor,"reason":reason,"expected_peer_server_identity":peer,"expected_transcript_hash":hash});
    body.sort_all_objects();
    let digest = Sha256::digest(body.to_string()).to_vec();
    let mut db = open_db(s, true, true)?.ok_or_else(conflict)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(invalid)?;
    let prior:Option<Vec<u8>>=tx.query_row("SELECT request_digest FROM idempotency_records WHERE realm='pairing-reject' AND operation_id=?",[request],|r|r.get(0)).optional().map_err(invalid)?;
    if let Some(prior) = prior {
        return if prior == digest {
            Ok(())
        } else {
            Err(conflict())
        };
    }
    let now = chrono::Utc::now().timestamp();
    if tx.execute("UPDATE pairing_requests SET status='rejected',decided_at=?,approved_by=?,rejection_reason=? WHERE id=? AND status='pending' AND (expires_at=0 OR expires_at>?) AND peer_server_identity=? AND transcript_hash=?",params![now,actor,reason,id,now,peer,hash]).map_err(invalid)?!=1{return Err(conflict())}
    tx.execute("INSERT INTO idempotency_records(realm,operation_id,request_digest,response_json,created_at) VALUES('pairing-reject',?,?,?,?)",params![request,digest,json!({"pairing_id":id,"status":"rejected"}).to_string(),now]).map_err(invalid)?;
    tx.execute("INSERT INTO audit_events(occurred_at,actor,action,object_id,detail_json) VALUES(?,?,'pairing.reject',?,?)",params![now,actor,id,json!({"reason":reason}).to_string()]).map_err(invalid)?;
    tx.commit().map_err(invalid)
}
pub(super) fn quiescent(s: &ServiceState, id: &str) -> Result<Connection> {
    let root = Directory::open(&s.state_directory, true)
        .and_then(|d| d.open_child("secure-peers", true))
        .map_err(invalid)?;
    let file = root.open_read("deliveries.sqlite3").map_err(invalid)?;
    drop(file);
    let ledger = Connection::open_with_flags(
        s.state_directory.join("secure-peers/deliveries.sqlite3"),
        OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .map_err(invalid)?;
    ledger
        .execute_batch("PRAGMA trusted_schema=OFF")
        .map_err(invalid)?;
    ledger.execute_batch("BEGIN IMMEDIATE").map_err(invalid)?;
    let barrier = &ledger;
    let pending:bool=barrier.query_row("SELECT EXISTS(SELECT 1 FROM secure_peer_deliveries WHERE connection_id=?1 AND state IN ('prepared','authorized','queued','running')) OR EXISTS(SELECT 1 FROM secure_peer_outbound_intents WHERE connection_id=?1 AND state='pending')",[id],|r|r.get(0)).map_err(invalid)?;
    if pending {
        return Err(error(
            409,
            "Wait for pending deliveries before disconnecting",
        ));
    }
    Ok(ledger)
}
fn deactivate(s: &ServiceState, id: &str, b: &Value) -> Result<()> {
    let host = target(b, "expected_host_server_identity")?;
    let hub = target(b, "expected_hub_id")?;
    let barrier = quiescent(s, id)?;
    let mut db = open_db(s, false, true)?.ok_or_else(conflict)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(invalid)?;
    let now = chrono::Utc::now().timestamp();
    if tx.execute("UPDATE client_connections SET status='deactivated',updated_at=? WHERE connection_id=? AND host_server_identity=? AND hub_id=? AND status IN ('approved','connected','deactivated')",params![now,id,host,hub]).map_err(invalid)?!=1{return Err(conflict())}
    tx.execute(
        "UPDATE client_meta SET value=NULL WHERE key='active_connection_id' AND value=?",
        [id],
    )
    .map_err(invalid)?;
    tx.execute(
        "UPDATE client_join_intents SET status='cancelled', updated_at=? WHERE status='pending'",
        [now],
    )
    .map_err(invalid)?;
    tx.commit().map_err(invalid)?;
    drop(barrier);
    Ok(())
}
fn decide(s: &ServiceState, id: &str, b: Value, rejection: bool) -> Result<Value> {
    s.ownership.validate().map_err(invalid)?;
    let identity = crate::search::identity(s).map_err(invalid)?;
    if s.token.is_empty()
        || !uuid(id)
        || !uuid(b["request_id"].as_str().unwrap_or(""))
        || b["confirmed"] != true
        || b["expected_server_identity"] != identity
        || b["expected_server_instance_id"] != s.control.instance
    {
        return Err(conflict());
    }
    for k in b.as_object().ok_or_else(conflict)?.keys() {
        match k.as_str() {
            "request_id"
            | "confirmed"
            | "expected_server_instance_id"
            | "expected_server_identity" => {}
            "expected_peer_server_identity" | "expected_transcript_hash" | "reason"
                if rejection => {}
            "expected_host_server_identity" | "expected_hub_id" if !rejection => {}
            _ => return Err(error(422, "Unexpected decision field")),
        }
    }
    if rejection {
        reject(s, id, &format!("host-admin:{identity}"), &b)?
    } else {
        if config(s, &identity)?["enabled"] == true {
            return Err(conflict());
        }
        deactivate(s, id, &b)?
    }
    inspect(s, Read::Status, String::new())
}
async fn action<const REJECT: bool>(
    State(s): S,
    Path(id): Path<String>,
    Json(b): Json<Value>,
) -> Response {
    let mut r = response(
        tokio::task::spawn_blocking(move || {
            let _guard = super::MEMBER_LOCK.blocking_lock();
            decide(&s, &id, b, REJECT)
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
            "/api/admin/secure-peers/v1/pairings/{pairing_id}/reject",
            post(action::<true>),
        )
        .route(
            "/api/admin/secure-peers/v1/connections/{connection_id}/deactivate",
            post(action::<false>),
        )
}
