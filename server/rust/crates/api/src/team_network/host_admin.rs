//! Control surface for a co-resident Team host. Only the application can supply
//! a live Host extension and an authenticated ingress (never read proxy headers).
use super::*;
use axum::{
    Extension, Json,
    extract::DefaultBodyLimit,
    routing::{post, put},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, Mac};
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::net::Ipv4Addr;

#[derive(Clone)]
pub struct Host(pub Arc<dyn Runtime>);
#[derive(Clone)]
pub enum VerifiedIngress {
    Tailnet { login: String, url: String },
    Direct { url: String },
}
pub struct Target {
    pub request_id: String,
    pub identity: String,
    pub instance: String,
}
pub enum Operation {
    SetHost {
        enable: bool,
        name: String,
        network: Option<String>,
        existing: bool,
    },
    Listener {
        address: Option<Ipv4Addr>,
        port: u16,
    },
    Pair {
        address: Ipv4Addr,
        port: u16,
        fingerprint: Option<String>,
        name: String,
        scopes: Vec<String>,
        auto: bool,
    },
    Approve {
        pairing: String,
        team: String,
        peer: String,
        transcript: String,
        scopes: Vec<String>,
    },
}
// Implementations must hold the managed host lease, serialize changes with
// transport shutdown and replay operations by request ID only on exact matches.
pub trait Runtime: Send + Sync {
    fn apply(&self, target: Target, operation: Operation) -> Result<Value>;
    // Keep the active route leased until the proof transaction completes.
    fn lease(&self, target: &Target, hub: &str, ingress: &VerifiedIngress)
    -> Result<Box<dyn Send>>;
}
fn bad() -> Error {
    error(422, "Invalid Team control request")
}
fn field<'a>(b: &'a Value, k: &str, n: usize) -> Result<&'a str> {
    b[k].as_str()
        .filter(|v| {
            !v.is_empty()
                && v.trim() == *v
                && v.chars().count() <= n
                && !v.chars().any(char::is_control)
        })
        .ok_or_else(bad)
}
fn fields(b: &Value, extra: &[&str]) -> Result<()> {
    if b.as_object().ok_or_else(bad)?.keys().any(|k| {
        ![
            "request_id",
            "expected_server_identity",
            "expected_server_instance_id",
        ]
        .contains(&k.as_str())
            && !extra.contains(&k.as_str())
    }) {
        return Err(bad());
    }
    Ok(())
}
fn target(s: &ServiceState, b: &Value) -> Result<Target> {
    s.ownership.validate().map_err(invalid)?;
    let request_id = field(b, "request_id", 36)?;
    if !decisions::uuid(request_id) {
        return Err(bad());
    }
    let identity = crate::search::identity(s).map_err(invalid)?;
    if s.token.is_empty()
        || b["expected_server_identity"] != identity
        || b["expected_server_instance_id"] != s.control.instance
    {
        return Err(conflict());
    }
    Ok(Target {
        request_id: request_id.into(),
        identity,
        instance: s.control.instance.to_string(),
    })
}
fn address(b: &Value, k: &str) -> Result<Ipv4Addr> {
    let v = field(b, k, 15)?;
    let ip = v.parse::<Ipv4Addr>().map_err(|_| bad())?;
    if v != ip.to_string()
        || ip.is_loopback()
        || ip.is_link_local()
        || !(1..224).contains(&ip.octets()[0])
    {
        return Err(bad());
    }
    Ok(ip)
}
fn port(b: &Value, k: &str) -> Result<u16> {
    match b.get(k) {
        None => Ok(7851),
        Some(v) => v
            .as_u64()
            .filter(|p| (1024..=65535).contains(p))
            .map(|p| p as u16)
            .ok_or_else(bad),
    }
}
fn scopes(b: &Value, k: &str) -> Result<Vec<String>> {
    let a = b[k].as_array().ok_or_else(bad)?;
    let out: Vec<_> = ["teamspace.read", "teamspace.write"]
        .into_iter()
        .filter(|x| a.iter().any(|y| y == x))
        .map(String::from)
        .collect();
    if out.is_empty() || out.len() != a.len() {
        return Err(bad());
    }
    Ok(out)
}
fn digest(v: &str) -> bool {
    v.len() == 64
        && v.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}
fn flag(b: &Value, k: &str) -> Result<bool> {
    b.get(k).map_or(Ok(false), |v| v.as_bool().ok_or_else(bad))
}
enum Action {
    Host(bool),
    Listen,
    Join,
    Approve(String),
    Proof,
}
fn parse(b: &Value, a: Action) -> Result<Operation> {
    if !matches!(a, Action::Join) && b["confirmed"] != true {
        return Err(bad());
    }
    match a {
        Action::Host(enable) => {
            fields(
                b,
                &[
                    "confirmed",
                    "server_name",
                    "network_name",
                    "require_existing_host",
                ],
            )?;
            let existing = flag(b, "require_existing_host")?;
            let network = if b["network_name"].is_null() {
                None
            } else {
                Some(field(b, "network_name", 160)?.into())
            };
            if existing && network.is_some() {
                return Err(bad());
            }
            Ok(Operation::SetHost {
                enable,
                existing,
                name: field(b, "server_name", 160)?.into(),
                network,
            })
        }
        Action::Listen => {
            fields(
                b,
                &["confirmed", "advertised_host", "enabled", "listen_port"],
            )?;
            let enabled = b["enabled"].as_bool().ok_or_else(bad)?;
            if enabled == b["advertised_host"].is_null() {
                return Err(bad());
            }
            Ok(Operation::Listener {
                address: enabled.then(|| address(b, "advertised_host")).transpose()?,
                port: port(b, "listen_port")?,
            })
        }
        Action::Join => {
            fields(
                b,
                &[
                    "host",
                    "port",
                    "requested_scopes",
                    "display_name",
                    "expected_ca_fingerprint",
                    "complete_on_approval",
                ],
            )?;
            let fingerprint = if b["expected_ca_fingerprint"].is_null() {
                None
            } else {
                let f = field(b, "expected_ca_fingerprint", 71)?;
                if !f.strip_prefix("sha256:").is_some_and(digest) {
                    return Err(bad());
                }
                Some(f.into())
            };
            Ok(Operation::Pair {
                address: address(b, "host")?,
                port: port(b, "port")?,
                fingerprint,
                name: field(b, "display_name", 160)?.into(),
                scopes: scopes(b, "requested_scopes")?,
                auto: flag(b, "complete_on_approval")?,
            })
        }
        Action::Approve(pairing) => {
            fields(
                b,
                &[
                    "confirmed",
                    "sas_confirmed",
                    "team_id",
                    "expected_peer_server_identity",
                    "expected_transcript_hash",
                    "scopes",
                ],
            )?;
            let hash = field(b, "expected_transcript_hash", 64)?;
            let peer = field(b, "expected_peer_server_identity", 240)?;
            if !decisions::uuid(&pairing)
                || b["sas_confirmed"] != true
                || !digest(hash)
                || peer.len() < 8
            {
                return Err(bad());
            }
            Ok(Operation::Approve {
                pairing,
                team: field(b, "team_id", 128)?.into(),
                peer: peer.into(),
                transcript: hash.into(),
                scopes: scopes(b, "scopes")?,
            })
        }
        Action::Proof => Err(bad()),
    }
}
fn proof(s: &ServiceState, host: &Host, t: Target, i: VerifiedIngress, b: &Value) -> Result<Value> {
    fields(
        b,
        &[
            "expected_hub_id",
            "expected_hub_url",
            "expected_transport",
            "confirmed",
            "unsafe_direct_ip_confirmed",
            "recipient_email",
            "display_name",
            "device_label",
        ],
    )?;
    let hub = field(b, "expected_hub_id", 240)?;
    let url = field(b, "expected_hub_url", 2048)?;
    let email = field(b, "recipient_email", 320)?.to_ascii_lowercase();
    let display = field(b, "display_name", 160)?;
    let device = field(b, "device_label", 160)?;
    if b["confirmed"] != true
        || !email.is_ascii()
        || email.contains(char::is_whitespace)
        || !email
            .split_once('@')
            .is_some_and(|(a, d)| !a.is_empty() && !d.is_empty() && !d.contains('@'))
    {
        return Err(bad());
    }
    let transport = match &i {
        VerifiedIngress::Tailnet { login, url: u }
            if u == url
                && url.starts_with("https://")
                && login.eq_ignore_ascii_case(&email)
                && b["unsafe_direct_ip_confirmed"].is_null() =>
        {
            "tailscale_serve"
        }
        VerifiedIngress::Direct { url: u }
            if u == url
                && url.starts_with("http://")
                && b["unsafe_direct_ip_confirmed"] == true =>
        {
            "direct_ip"
        }
        _ => return Err(error(403, "Bootstrap identity or route mismatch")),
    };
    if b["expected_transport"] != transport
        && !(b["expected_transport"].is_null() && transport == "tailscale_serve")
    {
        return Err(conflict());
    }
    let _lease = host.0.lease(&t, hub, &i)?;
    let mut payload = json!({"request_id":t.request_id,"server_identity":t.identity,"server_instance_id":t.instance,"hub_id":hub,"hub_url":url,"transport":transport,"tailnet_login":email,"recipient_email":email,"display_name":display,"device_label":device});
    payload.sort_all_objects();
    let fp = Sha256::digest(payload.to_string()).to_vec();
    let dir = Directory::open(&s.state_directory, true)
        .and_then(|d| d.open_child("team-hub", true))
        .map_err(invalid)?;
    let key = dir
        .read("access-token-signing.key", 4096)
        .map_err(invalid)?
        .filter(|v| v.len() >= 32)
        .ok_or_else(conflict)?;
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(invalid)?;
    mac.update(b"agentsdock-team-hub-tailnet-bootstrap-v1\0");
    mac.update(&fp);
    let proof = format!(
        "bootstrap_remote.{}",
        URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
    );
    let hash = Sha256::digest(proof.as_bytes()).to_vec();
    let _file = dir.open_read("team-hub.sqlite3").map_err(invalid)?;
    let mut db = Connection::open_with_flags(
        s.state_directory.join("team-hub/team-hub.sqlite3"),
        OpenFlags::SQLITE_OPEN_NOFOLLOW | OpenFlags::SQLITE_OPEN_READ_WRITE,
    )
    .map_err(invalid)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA foreign_keys=ON;PRAGMA synchronous=FULL;PRAGMA busy_timeout=1000").map_err(invalid)?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(invalid)?;
    let empty:bool=tx.query_row("SELECT EXISTS(SELECT 1 FROM managed_host_bindings m JOIN hub_metadata h ON h.hub_id=m.hub_id WHERE m.singleton=1 AND h.singleton=1 AND m.hub_id=? AND m.server_identity=?) AND NOT EXISTS(SELECT 1 FROM teams) AND NOT EXISTS(SELECT 1 FROM principals) AND NOT EXISTS(SELECT 1 FROM memberships) AND NOT EXISTS(SELECT 1 FROM device_sessions)",params![hub,t.identity],|r|r.get(0)).map_err(invalid)?;
    if !empty {
        return Err(conflict());
    }
    let now = chrono::Utc::now().timestamp();
    let prior:Option<(Vec<u8>,i64,Vec<u8>,bool)>=tx.query_row("SELECT d.request_fingerprint,d.expires_at,c.token_hash,c.consumed_at IS NULL AND c.revoked_at IS NULL AND c.expires_at=d.expires_at FROM bootstrap_delegations d JOIN bootstrap_claims c ON c.id=d.bootstrap_claim_id WHERE d.request_id=?",[&t.request_id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).optional().map_err(invalid)?;
    let expires = if let Some((f, time, h, valid)) = prior {
        if !valid || time <= now || f != fp || h != hash {
            return Err(conflict());
        }
        time
    } else {
        let blocked:bool=tx.query_row("SELECT (SELECT COUNT(*) FROM bootstrap_delegations)>=256 OR EXISTS(SELECT 1 FROM bootstrap_delegations d JOIN bootstrap_claims c ON c.id=d.bootstrap_claim_id WHERE c.consumed_at IS NULL AND c.revoked_at IS NULL AND c.expires_at>? AND NOT (d.server_identity=? AND d.server_instance_id=? AND d.hub_id=? AND d.hub_url=? AND d.tailnet_login_normalized=? AND d.recipient_email_normalized=?))",params![now,t.identity,t.instance,hub,url,email,email],|r|r.get(0)).map_err(invalid)?;
        if blocked {
            return Err(conflict());
        }
        let claim = format!("bootstrap_claim_{}", uuid::Uuid::new_v4().simple());
        let end = now + 300;
        tx.execute("UPDATE bootstrap_claims SET revoked_at=? WHERE consumed_at IS NULL AND revoked_at IS NULL",[now]).map_err(invalid)?;
        tx.execute(
            "INSERT INTO bootstrap_claims(id,token_hash,created_at,expires_at) VALUES(?,?,?,?)",
            params![claim, hash, now, end],
        )
        .map_err(invalid)?;
        tx.execute("INSERT INTO bootstrap_delegations(bootstrap_claim_id,request_id,request_fingerprint,server_identity,server_instance_id,hub_id,hub_url,tailnet_login_normalized,recipient_email_normalized,display_name,device_label,created_at,expires_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?)",params![claim,t.request_id,fp,t.identity,t.instance,hub,url,email,email,display,device,now,end]).map_err(invalid)?;
        end
    };
    s.ownership.validate().map_err(invalid)?;
    tx.commit().map_err(invalid)?;
    let _ = dir.remove("bootstrap-owner.proof", None, 4096);
    let time = chrono::DateTime::from_timestamp(expires, 0)
        .ok_or_else(conflict)?
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    Ok(
        json!({"request_id":t.request_id,"server_identity":t.identity,"server_instance_id":t.instance,"hub_id":hub,"tailnet_login":email,"expires_at":time,"bootstrap_proof":proof}),
    )
}
async fn dispatch(
    s: Arc<ServiceState>,
    host: Host,
    a: Action,
    b: Value,
    ingress: Option<VerifiedIngress>,
) -> Response {
    let mut r = response(
        tokio::spawn(async move {
            let _guard = MEMBER_LOCK.lock().await;
            tokio::task::spawn_blocking(move || {
                let t = target(&s, &b)?;
                if matches!(a, Action::Proof) {
                    return proof(
                        &s,
                        &host,
                        t,
                        ingress.ok_or_else(|| error(403, "Remote identity required"))?,
                        &b,
                    );
                }
                let op = parse(&b, a)?;
                host.0.apply(t, op)
            })
            .await
            .map_err(invalid)?
        })
        .await
        .unwrap_or_else(|_| Err(invalid(()))),
    );
    r.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    r.headers_mut()
        .insert("pragma", HeaderValue::from_static("no-cache"));
    r
}
pub(crate) fn routes(host: Host) -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/api/admin/secure-peers/v1/host",
            put(
                |State(s): S, Extension(h): Extension<Host>, Json(b): Json<Value>| {
                    dispatch(s, h, Action::Listen, b, None)
                },
            ),
        )
        .route(
            "/api/admin/secure-peers/v1/pairings",
            post(
                |State(s): S, Extension(h): Extension<Host>, Json(b): Json<Value>| {
                    dispatch(s, h, Action::Join, b, None)
                },
            ),
        )
        .route(
            "/api/admin/secure-peers/v1/pairings/{pairing_id}/approve",
            post(
                |State(s): S,
                 Path(id): Path<String>,
                 Extension(h): Extension<Host>,
                 Json(b): Json<Value>| dispatch(s, h, Action::Approve(id), b, None),
            ),
        )
        .route(
            "/api/admin/team-hub/host/enable",
            post(
                |State(s): S, Extension(h): Extension<Host>, Json(b): Json<Value>| {
                    dispatch(s, h, Action::Host(true), b, None)
                },
            ),
        )
        .route(
            "/api/admin/team-hub/host/disable",
            post(
                |State(s): S, Extension(h): Extension<Host>, Json(b): Json<Value>| {
                    dispatch(s, h, Action::Host(false), b, None)
                },
            ),
        )
        .route(
            "/api/admin/team-hub/bootstrap-proof",
            post(
                |State(s): S,
                 Extension(h): Extension<Host>,
                 i: Option<Extension<VerifiedIngress>>,
                 Json(b): Json<Value>| {
                    dispatch(s, h, Action::Proof, b, i.map(|v| v.0))
                },
            ),
        )
        .layer(DefaultBodyLimit::max(16384))
        .layer(Extension(host))
}
