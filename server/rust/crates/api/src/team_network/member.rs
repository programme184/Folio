//! Outbound transport for an existing approved member only. No discovery,
//! implicit joins, new trust roots or local bearer forwarding.
use super::*;
use axum::{
    body::{Body, Bytes},
    extract::DefaultBodyLimit,
    http::{HeaderMap, Method, Uri, header},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use reqwest::{Certificate, Client, Identity, tls::Version};
use sha2::{Digest, Sha256};
use std::{net::Ipv4Addr, time::Duration};
mod endpoint_update;
pub(crate) mod hints;
pub(crate) mod provider;
mod transitions;
const CHUNK: usize = 8 * 1024 * 1024;
const LIMIT: usize = 2 * 1024 * 1024;
fn denied() -> Error {
    error(403, "Outside the approved Team Network scope")
}
fn remote<T>(_: T) -> Error {
    error(502, "Secure Team Network request failed")
}
fn valid(k: &str) -> bool {
    !k.is_empty()
        && k.len() <= 240
        && k.as_bytes()[0].is_ascii_alphanumeric()
        && k.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}
fn certificate(pem: &[u8], expected: &str) -> Result<Certificate> {
    let text = std::str::from_utf8(pem)
        .map_err(invalid)?
        .trim()
        .strip_prefix("-----BEGIN CERTIFICATE-----")
        .and_then(|s| s.strip_suffix("-----END CERTIFICATE-----"))
        .ok_or_else(conflict)?;
    let der = STANDARD
        .decode(text.split_ascii_whitespace().collect::<String>())
        .map_err(invalid)?;
    if format!("sha256:{:x}", Sha256::digest(&der)) != expected {
        return Err(conflict());
    }
    Certificate::from_der(&der).map_err(invalid)
}
struct Peer {
    ca: String,
    base: String,
    client: Client,
    expected: Value,
}
fn member(s: &ServiceState, id: &str) -> Result<Peer> {
    credential(s, id, None)
}
fn credential(s: &ServiceState, id: &str, operator_pair: Option<&str>) -> Result<Peer> {
    s.ownership.validate().map_err(invalid)?;
    if !uuid::Uuid::parse_str(id).is_ok_and(|u| u.get_version_num() == 4 && u.to_string() == id)
        || s.token.is_empty()
    {
        return Err(denied());
    }
    let identity = crate::search::identity(s).map_err(invalid)?;
    if config(s, &identity)?["enabled"] == true {
        return Err(conflict());
    }
    let db = database(s, false)?.ok_or_else(conflict)?;
    let (ip,port,ca,key_path,cert_path,expected):(String,u16,String,String,String,Value)=db.query_row(
        "SELECT c.host_ip,c.port,c.host_ca_certificate_pem,c.key_path,c.certificate_path,c.host_server_identity,c.hub_id,c.team_id,c.peer_id,c.host_ca_fingerprint,c.certificate_fingerprint,c.certificate_expires_at FROM client_connections c WHERE c.connection_id=?1 AND c.status IN ('connected','approved','deactivated') AND c.certificate_expires_at>?2 AND ((?3 IS NULL AND c.status='connected' AND EXISTS(SELECT 1 FROM client_meta m WHERE m.key='active_connection_id' AND m.value=c.connection_id)) OR c.pairing_id=?3 OR ?3='')",
        rusqlite::params![id,chrono::Utc::now().timestamp()+60,operator_pair],|r|{
            let f=|i:usize|r.get::<_,String>(i);
            Ok((f(0)?,r.get(1)?,f(2)?,f(3)?,f(4)?,json!({"host_server_identity":f(5)?,"hub_id":f(6)?,"team_id":f(7)?,"peer_id":f(8)?,"host_ca_fingerprint":f(9)?,"certificate_fingerprint":f(10)?,"certificate_expires_at":r.get::<_,i64>(11)?})))
        }).map_err(|_|conflict())?;
    let addr = ip.parse::<Ipv4Addr>().map_err(invalid)?;
    if addr.to_string() != ip
        || addr.is_loopback()
        || addr.is_link_local()
        || !(1..224).contains(&addr.octets()[0])
        || port < 1024
    {
        return Err(denied());
    }
    let root = Directory::open(&s.state_directory, true)
        .and_then(|d| d.open_child("secure-peers", true))
        .and_then(|d| d.open_child("client", true))
        .and_then(|d| d.open_child("keys", true))
        .map_err(invalid)?;
    let read = |path: &str, suffix: &str| -> Result<Vec<u8>> {
        let p = std::path::Path::new(path);
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(conflict)?;
        let tail = name
            .strip_prefix(id)
            .and_then(|n| n.strip_suffix(suffix))
            .ok_or_else(conflict)?;
        if !(tail.is_empty()
            || tail
                .strip_prefix('-')
                .is_some_and(|n| uuid::Uuid::parse_str(n).is_ok_and(|u| u.to_string() == n)))
            || p != s
                .state_directory
                .join("secure-peers/client/keys")
                .join(name)
        {
            return Err(conflict());
        }
        root.read(name, 65536)
            .map_err(invalid)?
            .ok_or_else(conflict)
    };
    let mut pem = read(&cert_path, ".certificate.pem")?;
    certificate(
        &pem,
        expected["certificate_fingerprint"]
            .as_str()
            .ok_or_else(conflict)?,
    )?;
    pem.push(b'\n');
    pem.extend(read(&key_path, ".key.pem")?);
    let issuer = certificate(
        ca.as_bytes(),
        expected["host_ca_fingerprint"]
            .as_str()
            .ok_or_else(conflict)?,
    )?;
    let client = Client::builder()
        .https_only(true)
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .no_deflate()
        .tls_built_in_root_certs(false)
        .add_root_certificate(issuer)
        .tls_info(true)
        .identity(Identity::from_pem(&pem).map_err(invalid)?)
        .min_tls_version(Version::TLS_1_3)
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(invalid)?;
    Ok(Peer {
        ca,
        base: format!("https://{ip}:{port}"),
        client,
        expected,
    })
}
async fn bounded(mut res: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    let mut raw = vec![];
    while let Some(chunk) = res.chunk().await.map_err(remote)? {
        if chunk.len() > max - raw.len() {
            return Err(remote(()));
        }
        raw.extend_from_slice(&chunk)
    }
    Ok(raw)
}
impl Peer {
    async fn json(&self, path: &str) -> Result<Value> {
        let res = self
            .client
            .get(format!("{}{path}", self.base))
            .header(header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(remote)?;
        if !res.status().is_success() {
            return Err(remote(()));
        }
        serde_json::from_slice(&bounded(res, LIMIT).await?).map_err(remote)
    }
    async fn check(&self) -> Result<Value> {
        self.verify(self.json("/v1/peer/health").await?)
    }
    fn verify(&self, actual: Value) -> Result<Value> {
        if !actual["remote_route_delivery_available"].is_boolean()
            || !self
                .expected
                .as_object()
                .ok_or_else(conflict)?
                .iter()
                .all(|(k, v)| actual.get(k) == Some(v))
        {
            return Err(conflict());
        }
        Ok(actual)
    }
}
// A legacy Hub may still accept agent addresses. Constrain both sides of replies.
fn inbox(parts: &[&str], m: &Method, q: &str, b: &Value) -> Result<bool> {
    let ["v1", "teams", _, "network", resource @ ..] = parts else {
        return Ok(false);
    };
    if m == Method::GET {
        let mut kinds = vec![];
        for (name, value) in form_urlencoded::parse(q.as_bytes()) {
            if name == "address_kind" {
                kinds.push(value.to_string())
            }
            if resource == ["messages"]
                && matches!(name.as_ref(), "address_kind" | "from_kind")
                && !matches!(value.as_ref(), "server" | "human")
            {
                return Err(denied());
            }
        }
        if resource == ["mailbox"] && kinds != ["server"] {
            return Err(denied());
        }
    }
    if m == Method::POST {
        if !b["from_agent_id"].is_null() {
            return Err(denied());
        }
        match resource {
            ["mailbox"] | ["requests"]
                if b["to"]["kind"] != "server" || !b["to"]["id"].as_str().is_some_and(valid) =>
            {
                return Err(denied());
            }
            ["requests", _, "replies"] => return Ok(true),
            ["messages"] => {
                let recipients = b["recipients"]
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .ok_or_else(denied)?;
                for v in recipients {
                    match v["kind"].as_str() {
                        Some("server" | "human" | "all") => {}
                        Some("all_servers")
                            if b["recipients"] == json!([{"kind":"all_servers"}])
                                && b["kind"] == "message"
                                && b["skill"].is_null() => {}
                        _ => return Err(denied()),
                    }
                }
            }
            _ => {}
        }
    }
    Ok(false)
}
async fn forward(
    s: Arc<ServiceState>,
    id: String,
    path: String,
    m: Method,
    u: Uri,
    h: HeaderMap,
    body: Bytes,
) -> Result<Response> {
    let _guard = super::MEMBER_LOCK.lock().await;
    let q = u.query().unwrap_or("");
    if !u.path().ends_with(&format!("/{path}"))
        || u.path().contains('%')
        || path.len() > 1024
        || q.len() > 2048
        || q.contains('#')
        || h.contains_key(header::TRANSFER_ENCODING)
    {
        return Err(denied());
    }
    let parts = path.split('/').collect::<Vec<_>>();
    if !parts.iter().all(|v| valid(v)) {
        return Err(denied());
    }
    let peer = member(&s, &id)?;
    match parts.as_slice() {
        ["v1", "health" | "peer-session" | "session" | "teams"] if m == Method::GET => {}
        ["v1", "teams", team, rest @ ..]
            if peer.expected["team_id"] == *team && rest.len() <= 5 => {}
        ["v1", "channels", _, "messages"] => {}
        _ => return Err(denied()),
    }
    let attachment = matches!(
        parts.as_slice(),
        ["v1", "teams", _, "network", "attachments", _, "content"]
    );
    let read = m == Method::HEAD || m == Method::GET;
    if read && !body.is_empty()
        || attachment && (!q.is_empty() || !read && m != Method::PUT)
        || !attachment && (m == Method::HEAD || m == Method::PUT || body.len() > 65536)
    {
        return Err(denied());
    }
    let value = if body.is_empty() || attachment {
        Value::Null
    } else {
        let v: Value = serde_json::from_slice(&body).map_err(|_| denied())?;
        if !v.is_object() {
            return Err(denied());
        }
        v
    };
    let reply = inbox(&parts, &m, q, &value)?;
    let url = format!("{}/v1/hub/{path}", peer.base);
    let mut req = peer
        .client
        .request(
            m.clone(),
            if q.is_empty() {
                url
            } else {
                format!("{url}?{q}")
            },
        )
        .header(header::ACCEPT, "application/json");
    if attachment && m == Method::PUT {
        let range = h
            .get(header::CONTENT_RANGE)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(denied)?;
        let (span, total) = range
            .strip_prefix("bytes ")
            .and_then(|s| s.split_once('/'))
            .ok_or_else(denied)?;
        let (start, end) = span.split_once('-').ok_or_else(denied)?;
        let number = |v: &str| {
            v.parse::<u64>()
                .ok()
                .filter(|_| v.len() <= 15 && v.bytes().all(|c| c.is_ascii_digit()))
                .ok_or_else(denied)
        };
        let (start, end, total) = (number(start)?, number(end)?, number(total)?);
        if body.is_empty()
            || body.len() > CHUNK
            || end >= total
            || start + body.len() as u64 != end + 1
        {
            return Err(denied());
        }
        req = req
            .timeout(Duration::from_secs(300))
            .header(header::CONTENT_TYPE, "application/octet-stream")
            .header(header::CONTENT_RANGE, range)
            .body(body)
    } else if attachment && m == Method::GET {
        let range = h
            .get(header::RANGE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("bytes=0-8388607");
        let (a, b) = range
            .strip_prefix("bytes=")
            .and_then(|v| v.split_once('-'))
            .ok_or_else(denied)?;
        let start = a.parse::<u64>().map_err(|_| denied())?;
        let end = b.parse::<u64>().map_err(|_| denied())?;
        if end < start || end - start >= CHUNK as u64 {
            return Err(denied());
        }
        req = req.header(header::RANGE, format!("bytes={start}-{end}"));
    } else if !value.is_null() {
        req = req
            .header(header::CONTENT_TYPE, "application/json")
            .body(value.to_string());
    }
    peer.check().await?;
    if reply {
        let parent = peer
            .json(&format!("/v1/hub/{}", path.trim_end_matches("/replies")))
            .await?;
        if !["from", "to"].iter().all(|key| {
            matches!(
                parent["item"][*key]["kind"].as_str(),
                Some("human" | "server")
            )
        }) {
            return Err(denied());
        }
    }
    s.ownership.validate().map_err(invalid)?;
    let res = req.send().await.map_err(remote)?;
    if res.status().is_redirection() || res.status().is_informational() || res.headers().len() > 64
    {
        return Err(remote(()));
    }
    let mut response = Response::builder()
        .status(res.status())
        .header(header::CACHE_CONTROL, "no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; sandbox",
        );
    for k in [
        header::CONTENT_TYPE,
        header::ETAG,
        header::CONTENT_RANGE,
        header::ACCEPT_RANGES,
        header::CONTENT_DISPOSITION,
        header::CONTENT_LENGTH,
    ] {
        if k == header::CONTENT_LENGTH && m != Method::HEAD {
            continue;
        }
        if let Some(v) = res.headers().get(&k) {
            if v.len() > 4096 || res.headers().get_all(&k).iter().count() != 1 {
                return Err(remote(()));
            }
            response = response.header(k, v)
        }
    }
    let raw = bounded(res, if attachment { CHUNK } else { LIMIT }).await?;
    response.body(Body::from(raw)).map_err(remote)
}
async fn endpoint(
    State(s): S,
    Path((id, path)): Path<(String, String)>,
    m: Method,
    u: Uri,
    h: HeaderMap,
    b: Bytes,
) -> Response {
    match tokio::spawn(forward(s, id, path, m, u, h, b)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => response(Err(e)),
        Err(_) => response(Err(remote(()))),
    }
}
pub(super) fn active_id(s: &ServiceState, rows: &mut [Value]) -> Result<Value> {
    let Some(db) = database(s, false)? else {
        return Ok(Value::Null);
    };
    use rusqlite::OptionalExtension;
    let id:Option<String>=db.query_row("SELECT c.connection_id FROM client_connections c JOIN client_meta m ON m.value=c.connection_id WHERE m.key='active_connection_id' AND c.status='connected' AND c.certificate_expires_at>?",[chrono::Utc::now().timestamp()+60],|r|r.get(0)).optional().map_err(invalid)?;
    if let Some(id) = id
        && let Some(row) = rows
            .iter_mut()
            .find(|v| v["direction"] == "outgoing" && v["connection_id"] == id)
    {
        row["local_proxy_base_path"] = json!(format!("/api/team-hub-secure/{id}"));
        row["status"] = json!("connected");
        return Ok(json!(id));
    }
    Ok(Value::Null)
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .merge(transitions::routes())
        .route(
            "/api/team-hub-secure/{connection_id}/{*hub_path}",
            get(endpoint)
                .head(endpoint)
                .put(endpoint)
                .post(endpoint)
                .delete(endpoint),
        )
        .layer(DefaultBodyLimit::max(CHUNK))
}
