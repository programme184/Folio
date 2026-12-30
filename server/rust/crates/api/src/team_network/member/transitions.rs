//! Operator-confirmed transitions for previously paired member credentials.
use super::*;
use axum::{Json, routing::post};
use rusqlite::{TransactionBehavior, params};
fn canonical(id: &str) -> bool {
    uuid::Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == id)
}
fn retire(s: &ServiceState, id: &str) -> Result<()> {
    if !canonical(id) {
        return Err(conflict());
    }
    let root = Directory::open(&s.state_directory, true)
        .and_then(|d| d.open_child("secure-peers", true))
        .and_then(|d| d.open_child("client", true))
        .map_err(invalid)?;
    let keys = root.open_child("keys", true).map_err(invalid)?;
    let archive = root.child("retired", true).map_err(invalid)?;
    for entry in
        std::fs::read_dir(s.state_directory.join("secure-peers/client/keys")).map_err(invalid)?
    {
        let Ok(name) = entry.map_err(invalid)?.file_name().into_string() else {
            continue;
        };
        if ![".key.pem", ".certificate.pem", ".ca.pem"]
            .iter()
            .any(|suffix| {
                name.strip_prefix(id)
                    .and_then(|v| v.strip_suffix(suffix))
                    .is_some_and(|middle| {
                        middle.is_empty() || middle.strip_prefix('-').is_some_and(canonical)
                    })
            })
        {
            continue;
        }
        if let Some(data) = keys.read(&name, 65536).map_err(invalid)? {
            archive
                .write(
                    &format!("{}-{name}", uuid::Uuid::new_v4().simple()),
                    &data,
                    None,
                    65536,
                )
                .map_err(invalid)?;
            keys.remove(&name, Some(&data), 65536).map_err(invalid)?;
        }
    }
    Ok(())
}
async fn cancel(s: &ServiceState, key: &str, b: &Value) -> Result<()> {
    let (id, ip, port, ca, fp, token, status): (
        String,
        String,
        u16,
        String,
        String,
        String,
        String,
    ) = {
        let mut db = open_db(s, false, true)?.ok_or_else(conflict)?;
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(invalid)?;
        let row:(String,String,u16,String,String,String,String)=tx.query_row("SELECT connection_id,host_ip,port,host_ca_certificate_pem,host_ca_fingerprint,poll_token,status FROM client_connections WHERE pairing_id=? AND status IN ('pending','cancelled','expired','rejected') AND certificate_path IS NULL AND NOT EXISTS (SELECT 1 FROM client_meta WHERE key='active_connection_id' AND value=connection_id)",[key],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?))).map_err(|_|conflict())?;
        if !canonical(&row.0) {
            return Err(conflict());
        }
        let now = chrono::Utc::now().timestamp();
        tx.execute("UPDATE client_join_intents SET status='cancelled',updated_at=? WHERE connection_id=? AND status='pending'",params![now,row.0]).map_err(invalid)?;
        tx.execute("UPDATE client_connections SET status='cancelled',updated_at=? WHERE pairing_id=? AND status='pending'",params![now,key]).map_err(invalid)?;
        tx.commit().map_err(invalid)?;
        row
    };
    retire(s, &id)?;
    if status == "pending" {
        // Local cancellation is terminal even when the remote request is unreachable.
        let addr = ip.parse::<Ipv4Addr>().map_err(invalid)?;
        if addr.to_string() != ip
            || addr.is_loopback()
            || addr.is_link_local()
            || !(1..224).contains(&addr.octets()[0])
            || port < 1024
        {
            return Err(denied());
        }
        let client = Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .tls_built_in_root_certs(false)
            .add_root_certificate(certificate(ca.as_bytes(), &fp)?)
            .min_tls_version(Version::TLS_1_3)
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(invalid)?;
        let _ = client
            .post(format!("https://{ip}:{port}/v1/pairings/{key}/cancel"))
            .header("X-AgentsDock-Pairing-Token", token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({"idempotency_key":b["request_id"]}).to_string())
            .send()
            .await;
    }
    Ok(())
}
async fn activate(s: &ServiceState, key: &str, b: &Value) -> Result<()> {
    let id = b["expected_connection_id"]
        .as_str()
        .filter(|k| canonical(k))
        .ok_or_else(conflict)?;
    let peer = credential(s, id, Some(key))?;
    if peer.expected["host_server_identity"] != b["expected_host_server_identity"]
        || peer.expected["hub_id"] != b["expected_hub_id"]
    {
        return Err(conflict());
    }
    let health = peer.check().await?;
    s.ownership.validate().map_err(invalid)?;
    let mut db = open_db(s, false, true)?.ok_or_else(conflict)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(invalid)?;
    let now = chrono::Utc::now().timestamp();
    if tx.execute("UPDATE client_meta SET value=?1 WHERE key='active_connection_id' AND (value IS NULL OR value='' OR value=?1)",[id]).map_err(invalid)?!=1{return Err(conflict())}
    if tx.execute("UPDATE client_connections SET status='connected',updated_at=?1,last_validated_at=?1,relay_available=?2 WHERE connection_id=?3 AND pairing_id=?4 AND status IN ('approved','connected','deactivated') AND host_server_identity=?5 AND hub_id=?6 AND certificate_fingerprint=?7 AND certificate_expires_at>?1+60 AND 'https://'||host_ip||':'||port=?8",
        params![now,health["remote_route_delivery_available"]==true,id,key,b["expected_host_server_identity"].as_str(),b["expected_hub_id"].as_str(),peer.expected["certificate_fingerprint"].as_str(),peer.base]).map_err(invalid)?!=1{return Err(conflict())}
    tx.execute(
        "UPDATE client_join_intents SET status='cancelled',updated_at=? WHERE status='pending'",
        [now],
    )
    .map_err(invalid)?;
    tx.commit().map_err(invalid)
}
async fn forget(s: &ServiceState, id: &str, b: &Value, identity: &str) -> Result<()> {
    let host = b["expected_host_server_identity"]
        .as_str()
        .ok_or_else(conflict)?;
    let hub = b["expected_hub_id"].as_str().ok_or_else(conflict)?;
    let fp = b["expected_certificate_fingerprint"]
        .as_str()
        .filter(|f| f.starts_with("sha256:") && f.len() == 71)
        .ok_or_else(conflict)?;
    let expires:i64=database(s,false)?.ok_or_else(conflict)?.query_row("SELECT certificate_expires_at FROM client_connections WHERE connection_id=? AND host_server_identity=? AND hub_id=? AND certificate_fingerprint=? AND status IN ('approved','connected','deactivated')",params![id,host,hub,fp],|r|r.get(0)).map_err(|_|conflict())?;
    let barrier = super::super::decisions::quiescent(s, id)?;
    if expires > chrono::Utc::now().timestamp() {
        let peer = credential(s, id, Some(""))?;
        let digest = Sha256::digest(format!(
            "secure-peer-connection-forget\0{identity}\0{id}\0{fp}"
        ));
        let op = uuid::Builder::from_random_bytes(digest[..16].try_into().map_err(invalid)?)
            .into_uuid()
            .to_string();
        let res = peer
            .client
            .post(format!("{}/v1/peer/revoke", peer.base))
            .header(header::CONTENT_TYPE, "application/json")
            .body(json!({"idempotency_key":op}).to_string())
            .send()
            .await
            .map_err(remote)?;
        if res.status() != 200 {
            return Err(remote(()));
        }
        let v: Value = serde_json::from_slice(&bounded(res, 65536).await?).map_err(remote)?;
        if v["status"] != "revoked"
            || v["idempotency_key"] != op
            || v["peer_id"] != peer.expected["peer_id"]
            || v["presented_certificate_fingerprint"] != fp
            || !v["revoked_at"].is_i64()
        {
            return Err(conflict());
        }
    }
    s.ownership.validate().map_err(invalid)?;
    let mut db = open_db(s, false, true)?.ok_or_else(conflict)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(invalid)?;
    tx.execute(
        "UPDATE client_meta SET value=NULL WHERE key='active_connection_id' AND value=?",
        [id],
    )
    .map_err(invalid)?;
    tx.execute(
        "UPDATE client_join_intents SET status='cancelled',updated_at=? WHERE status='pending'",
        params![chrono::Utc::now().timestamp()],
    )
    .map_err(invalid)?;
    tx.execute("DELETE FROM client_routes WHERE connection_id=?", [id])
        .map_err(invalid)?;
    tx.execute("DELETE FROM client_renewals WHERE connection_id=?", [id])
        .map_err(invalid)?;
    if tx.execute("DELETE FROM client_connections WHERE connection_id=? AND host_server_identity=? AND hub_id=? AND certificate_fingerprint=? AND certificate_expires_at=?",params![id,host,hub,fp,expires]).map_err(invalid)?!=1{return Err(conflict())}
    tx.commit().map_err(invalid)?;
    drop(barrier);
    retire(s, id)
}
async fn decide(s: Arc<ServiceState>, id: String, b: Value, action: u8) -> Result<Value> {
    let _guard = super::super::MEMBER_LOCK.lock().await;
    s.ownership.validate().map_err(invalid)?;
    let identity = crate::search::identity(&s).map_err(invalid)?;
    if s.token.is_empty()
        || !canonical(&id)
        || b["confirmed"] != true
        || !b["request_id"].as_str().is_some_and(canonical)
        || b["expected_server_identity"] != identity
        || b["expected_server_instance_id"] != s.control.instance
        || config(&s, &identity)?["enabled"] == true
    {
        return Err(conflict());
    }
    if b.as_object().is_none_or(|o| {
        o.len()
            != match action {
                0 => 4,
                3 => 10,
                _ => 7,
            }
    }) {
        return Err(denied());
    }
    match action {
        0 => cancel(&s, &id, &b).await?,
        1 => activate(&s, &id, &b).await?,
        2 => forget(&s, &id, &b, &identity).await?,
        3 => super::endpoint_update::update(&s, &id, &b).await?,
        _ => return Err(denied()),
    }
    inspect(&s, Read::Status, String::new())
}
async fn change<const ACTION: u8>(
    State(s): S,
    Path(id): Path<String>,
    Json(b): Json<Value>,
) -> Response {
    let mut r = response(
        tokio::spawn(decide(s, id, b, ACTION))
            .await
            .unwrap_or_else(|_| Err(invalid(()))),
    );
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/api/admin/secure-peers/v1/connections/{connection_id}/endpoint",
            axum::routing::put(change::<3>),
        )
        .route(
            "/api/admin/secure-peers/v1/pairings/{pairing_id}/cancel",
            post(change::<0>),
        )
        .route(
            "/api/admin/secure-peers/v1/pairings/{pairing_id}/activate",
            post(change::<1>),
        )
        .route(
            "/api/admin/secure-peers/v1/connections/{connection_id}/forget",
            post(change::<2>),
        )
}
