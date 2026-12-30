use super::*;
fn validate_leaf(ca: &[u8], leaf: &[u8], addr: Ipv4Addr, identity: &str) -> Result<()> {
    use x509_parser::extensions::GeneralName;
    use x509_parser::prelude::parse_x509_certificate;
    let (_, issuer) = x509_parser::pem::parse_x509_pem(ca).map_err(invalid)?;
    let (_, root) = parse_x509_certificate(&issuer.contents).map_err(invalid)?;
    let (_, cert) = parse_x509_certificate(leaf).map_err(invalid)?;
    root.verify_signature(None).map_err(invalid)?;
    cert.verify_signature(Some(root.public_key()))
        .map_err(invalid)?;
    let san = cert
        .subject_alternative_name()
        .map_err(invalid)?
        .ok_or_else(denied)?;
    let eku = cert
        .extended_key_usage()
        .map_err(invalid)?
        .ok_or_else(denied)?;
    let uri = format!("urn:agentsdock:server:{identity}");
    if cert.issuer() != root.subject()
        || !root.validity().is_valid()
        || !cert.validity().is_valid()
        || !root
            .basic_constraints()
            .map_err(invalid)?
            .is_some_and(|x| x.value.ca)
        || !root
            .key_usage()
            .map_err(invalid)?
            .is_some_and(|x| x.value.key_cert_sign())
        || !cert
            .basic_constraints()
            .map_err(invalid)?
            .is_some_and(|x| !x.value.ca)
        || !eku.value.server_auth
        || eku.value.client_auth
        || !san
            .value
            .general_names
            .iter()
            .filter_map(|v| {
                if let GeneralName::IPAddress(ip) = v {
                    Some(*ip)
                } else {
                    None
                }
            })
            .eq([addr.octets().as_slice()])
        || !san
            .value
            .general_names
            .iter()
            .filter_map(|v| {
                if let GeneralName::URI(u) = v {
                    Some(*u)
                } else {
                    None
                }
            })
            .eq([uri.as_str()])
    {
        return Err(conflict());
    }
    Ok(())
}
fn snapshot(db: &Connection, id: &str) -> Result<Vec<Vec<rusqlite::types::Value>>> {
    let mut rows = vec![];
    for sql in [
        "SELECT * FROM client_connections WHERE connection_id=?",
        "SELECT value FROM client_meta WHERE key='active_connection_id' AND ? IS NOT NULL",
        "SELECT * FROM client_renewals WHERE connection_id=? ORDER BY request_id",
    ] {
        let mut stmt = db.prepare(sql).map_err(invalid)?;
        let count = stmt.column_count();
        rows.extend(
            stmt.query_map([id], |r| {
                (0..count)
                    .map(|i| r.get(i))
                    .collect::<rusqlite::Result<Vec<rusqlite::types::Value>>>()
            })
            .map_err(invalid)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(invalid)?,
        )
    }
    Ok(rows)
}
pub(super) async fn update(s: &ServiceState, id: &str, b: &Value) -> Result<()> {
    let before = snapshot(&database(s, false)?.ok_or_else(conflict)?, id)?;
    let mut peer = credential(s, id, Some(""))?;
    let ip = b["host_ip"].as_str().ok_or_else(denied)?;
    let addr = ip.parse::<Ipv4Addr>().map_err(invalid)?;
    let port = b["port"]
        .as_u64()
        .filter(|p| (1024..=65535).contains(p))
        .ok_or_else(denied)?;
    if addr.to_string() != ip
        || addr.is_loopback()
        || addr.is_link_local()
        || !(1..224).contains(&addr.octets()[0])
        || peer.expected["host_server_identity"] != b["expected_host_server_identity"]
        || peer.expected["hub_id"] != b["expected_hub_id"]
        || peer.base
            != format!(
                "https://{}:{}",
                b["expected_host_ip"].as_str().ok_or_else(conflict)?,
                b["expected_port"].as_u64().ok_or_else(conflict)?
            )
    {
        return Err(conflict());
    }
    peer.base = format!("https://{ip}:{port}");
    let res = peer
        .client
        .get(format!("{}/v1/peer/health", peer.base))
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(remote)?;
    if res.status() != 200 {
        return Err(remote(()));
    }
    let leaf = res
        .extensions()
        .get::<reqwest::tls::TlsInfo>()
        .and_then(|t| t.peer_certificate())
        .ok_or_else(denied)?;
    validate_leaf(
        peer.ca.as_bytes(),
        leaf,
        addr,
        peer.expected["host_server_identity"]
            .as_str()
            .ok_or_else(conflict)?,
    )?;
    let health =
        peer.verify(serde_json::from_slice(&bounded(res, LIMIT).await?).map_err(remote)?)?;
    s.ownership.validate().map_err(invalid)?;
    let mut db = open_db(s, false, true)?.ok_or_else(conflict)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(invalid)?;
    if snapshot(&tx, id)? != before {
        return Err(conflict());
    }
    let now = chrono::Utc::now().timestamp();
    if tx.execute("UPDATE client_connections SET host_ip=?1,port=?2,updated_at=?3,last_validated_at=?3,relay_available=?4 WHERE connection_id=?5 AND certificate_expires_at>?3+60",rusqlite::params![ip,port as u16,now,health["remote_route_delivery_available"]==true,id]).map_err(invalid)?!=1{return Err(conflict())}
    tx.commit().map_err(invalid)
}
