//! Native-only projections of saved Team Network state. Stored approval never
//! implies a live connection, a current lease or authority to relay messages.
use crate::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_sessions::registry::{Error, Result};
use agentsdock_storage::private_directory::Directory;
use axum::{
    Router,
    extract::{Path, RawQuery, State},
    http::HeaderValue,
    response::Response,
    routing::get,
};
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::sync::Arc;
mod decisions;
pub mod host_admin;
#[cfg(feature = "team-member")]
pub(crate) mod member;
mod revocation;
static MEMBER_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
type S = State<Arc<ServiceState>>;
fn invalid<T>(_: T) -> Error {
    error(503, "Team Network state unavailable")
}
fn conflict() -> Error {
    error(409, "Server or pairing changed. Refresh before continuing.")
}
fn database(s: &ServiceState, host: bool) -> Result<Option<Connection>> {
    open_db(s, host, false)
}
fn open_db(s: &ServiceState, host: bool, write: bool) -> Result<Option<Connection>> {
    let (folder, name) = if host {
        ("host", "secure-peers.sqlite3")
    } else {
        ("client", "secure-peer-client.sqlite3")
    };
    let path = s
        .state_directory
        .join("secure-peers")
        .join(folder)
        .join(name);
    if !path.try_exists().map_err(invalid)? {
        return Ok(None);
    }
    let file = Directory::open(&s.state_directory, true)
        .and_then(|d| d.open_child("secure-peers", true))
        .and_then(|d| d.open_child(folder, true))
        .and_then(|d| d.open_read(name))
        .map_err(invalid)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().map_err(invalid)?;
        if m.nlink() != 1 || m.mode() & 0o077 != 0 {
            return Err(invalid(()));
        }
    }
    drop(file);
    let db = Connection::open_with_flags(
        path,
        (if write {
            OpenFlags::SQLITE_OPEN_READ_WRITE
        } else {
            OpenFlags::SQLITE_OPEN_READ_ONLY
        }) | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(invalid)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA foreign_keys=ON;PRAGMA synchronous=FULL;PRAGMA busy_timeout=1000")
        .map_err(invalid)?;
    Ok(Some(db))
}
fn config(s: &ServiceState, identity: &str) -> Result<Value> {
    let mut cfg = json!({"enabled":false,"listen_port":7851,"advertised_host":null});
    if s.state_directory
        .join("secure-peers")
        .try_exists()
        .map_err(invalid)?
    {
        let dir = Directory::open(&s.state_directory, true)
            .and_then(|d| d.open_child("secure-peers", true))
            .map_err(invalid)?;
        if let Some(bytes) = dir.read("host-config.json", 4096).map_err(invalid)? {
            let v: Value = serde_json::from_slice(&bytes).map_err(invalid)?;
            if v["server_identity"] != identity
                || v["version"] != 1
                || !v["enabled"].is_boolean()
                || !v["listen_port"]
                    .as_u64()
                    .is_some_and(|p| (1..=65535).contains(&p))
                || (if v["enabled"] == true {
                    !v["advertised_host"]
                        .as_str()
                        .is_some_and(|h| h.parse::<std::net::Ipv4Addr>().is_ok())
                } else {
                    !v["advertised_host"].is_null()
                })
            {
                return Err(invalid(()));
            }
            for k in ["enabled", "listen_port", "advertised_host"] {
                cfg[k] = v[k].clone()
            }
        }
    }
    cfg["available"] = json!(false);
    cfg["running"] = json!(false);
    cfg["advertised_hosts"] = if cfg["enabled"] == true {
        json!([cfg["advertised_host"]])
    } else {
        json!([])
    };
    cfg["error"] = json!("Secure peer transport is offline in Rust preview.");
    Ok(cfg)
}
fn read_pairs(
    s: &ServiceState,
    identity: &str,
    host: bool,
    team: Option<&str>,
) -> Result<Vec<Value>> {
    let Some(db) = database(s, host)? else {
        return Ok(vec![]);
    };
    let sql = if host {
        "SELECT p.id,c.id,coalesce(c.status,p.status),p.peer_server_identity,p.peer_display_name,coalesce(c.team_id,p.team_id),p.transcript_hash,p.requested_scopes_json,coalesce(c.scopes_json,p.scopes_json),p.sas_json,NULL,NULL,p.source_endpoint,NULL,NULL,(SELECT pc.fingerprint FROM peer_certificates pc WHERE pc.peer_id=c.id AND pc.superseded_at IS NULL AND pc.activation_required=0 ORDER BY pc.rowid DESC LIMIT 1) FROM pairing_requests p LEFT JOIN peers c ON c.pairing_id=p.id WHERE (?1 IS NULL OR c.team_id=?1) ORDER BY p.created_at DESC LIMIT 512"
    } else {
        "SELECT p.pairing_id,p.connection_id,p.status,p.host_server_identity,p.host_server_identity,p.team_id,p.transcript_hash,p.requested_scopes_json,p.scopes_json,p.sas_json,p.hub_id,p.host_ca_fingerprint,p.host_ip||':'||p.port,j.status,j.expires_at,p.certificate_fingerprint FROM client_connections p LEFT JOIN client_join_intents j ON j.connection_id=p.connection_id WHERE (?1 IS NULL OR p.team_id=?1) ORDER BY p.created_at DESC LIMIT 512"
    };
    let mut query = db.prepare(sql).map_err(invalid)?;
    let items=query.query_map([team],|r|{
        let f=|n:usize| r.get::<_,Option<String>>(n);
        let strings=|n|f(n).ok().flatten().and_then(|raw|serde_json::from_str::<Vec<String>>(&raw).ok()).unwrap_or_default();
        let raw=r.get::<_,String>(2)?;
        let trust=match raw.as_str(){
            "active"|"approved"|"connected"|"deactivated"=>"approved",
            "pending"|"pending_approval"|"requesting"=>"pending",
            "revoked"|"rejected"|"expired"|"cancelled"=>raw.as_str(),
            _=>"error"
        };
        let status=match trust{"pending"=>"pending_approval","cancelled"=>"rejected",v=>v};
        let completion=match f(13)?.as_deref(){
            Some(_) if matches!(raw.as_str(),"deactivated"|"cancelled"|"rejected"|"revoked")=>"cancelled",
            Some("pending") if r.get::<_,Option<i64>>(14)?.is_some_and(|t|t>0&&t<=chrono::Utc::now().timestamp())=>"expired",
            Some("pending")=>"pending", Some("expired")=>"expired", Some("cancelled")=>"cancelled",_=>"unavailable"
        };
        Ok(json!({"id":f(0)?,"connection_id":f(1)?,"direction":if host{"incoming"}else{"outgoing"},"status":status,"trust_state":trust,
        "transport_state":if trust=="revoked"{"revoked"}else{"disconnected"},"peer_server_identity":f(3)?,"peer_display_name":f(4)?,"team_id":f(5)?,
        "transcript_hash":f(6)?,"requested_scopes":strings(7),"granted_scopes":strings(8),"sas_words":strings(9),
        "hub_id":f(10)?,"host_ca_fingerprint":f(11)?,"remote_endpoint":f(12)?,"host_server_identity":if host{json!(identity)}else{json!(f(3)?)},
        "certificate_fingerprint":f(15)?,"complete_on_approval":completion=="pending","completion_state":completion,"local_proxy_base_path":null}))
    }).map_err(invalid)?;
    items.collect::<rusqlite::Result<Vec<_>>>().map_err(invalid)
}
enum Read {
    Host,
    Status,
    Peers,
    Pair(String),
    Completion(String),
}
fn inspect(s: &ServiceState, mode: Read, q: String) -> Result<Value> {
    s.ownership.validate().map_err(invalid)?;
    if s.token.is_empty() {
        return Err(error(401, "Server token required"));
    }
    let identity = crate::search::identity(s).map_err(invalid)?;
    let mut args = std::collections::HashMap::new();
    for (k, v) in form_urlencoded::parse(q.as_bytes()) {
        if args.insert(k.into_owned(), v.into_owned()).is_some() {
            return Err(conflict());
        }
    }
    let arg = |k: &str| args.get(k).map(String::as_str).unwrap_or_default();
    if matches!(mode, Read::Peers | Read::Completion(_))
        && (arg("expected_server_identity") != identity
            || arg("expected_server_instance_id") != s.control.instance)
    {
        return Err(conflict());
    }
    match mode {
        Read::Host => {
            let host = config(s, &identity)?;
            Ok(
                json!({"phase":"idle","server_identity":identity,"server_instance_id":s.control.instance,"reconnect_required":false,
                "message":"Team Network transport is offline in Rust preview.","team_hub":{"available":false,"enabled":false,"configured_host":host["enabled"]}}),
            )
        }
        Read::Peers => {
            let team = arg("team_id");
            if team.is_empty() || team.len() > 128 {
                return Err(error(422, "Team required"));
            }
            Ok(json!({"peers":read_pairs(s,&identity,true,Some(team))?}))
        }
        Read::Status => {
            let mut rows = read_pairs(s, &identity, true, None)?;
            rows.extend(read_pairs(s, &identity, false, None)?);
            #[cfg(feature = "team-member")]
            let active = member::active_id(s, &mut rows)?;
            #[cfg(not(feature = "team-member"))]
            let active = Value::Null;
            Ok(
                json!({"version":2,"heartbeat_interval_seconds":30,"lease_seconds":90,"server_identity":identity,"server_instance_id":s.control.instance,
            "active_connection_id":active,"host":config(s,&identity)?,"pairings":rows,"remote_routes":[],"published_routes":[],"remote_route_delivery_available":false}),
            )
        }
        other => {
            let completion = matches!(other, Read::Completion(_));
            let (Read::Pair(k) | Read::Completion(k)) = other else {
                unreachable!()
            };
            if !uuid::Uuid::parse_str(&k)
                .is_ok_and(|v| v.get_version_num() == 4 && v.to_string() == k)
            {
                return Err(error(422, "Invalid pairing ID"));
            }
            let p = read_pairs(s, &identity, false, None)?
                .into_iter()
                .find(|r| r["id"] == k)
                .ok_or_else(|| error(404, "Missing pairing"))?;
            if !completion {
                return Ok(p);
            }
            let hash = arg("expected_transcript_hash");
            if hash.len() != 64 || p["transcript_hash"] != hash {
                return Err(conflict());
            }
            Ok(json!({"version":1,"completion_state":p["completion_state"],"pairing":p}))
        }
    }
}
async fn handle(s: Arc<ServiceState>, mode: Read, query: Option<String>) -> Response {
    let mut r = response(
        tokio::task::spawn_blocking(move || inspect(&s, mode, query.unwrap_or_default()))
            .await
            .unwrap_or_else(|_| Err(invalid(()))),
    );
    r.headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    r
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    let base = Router::new()
        .merge(decisions::routes())
        .merge(revocation::routes());
    #[cfg(feature = "team-member")]
    let base = base.merge(member::routes());
    base.route(
        "/api/admin/team-hub/host",
        get(|State(s): S| handle(s, Read::Host, None)),
    )
    .route(
        "/api/admin/secure-peers/v1/status",
        get(|State(s): S| handle(s, Read::Status, None)),
    )
    .route(
        "/api/admin/secure-peers/v1/peers",
        get(|State(s): S, RawQuery(q): RawQuery| handle(s, Read::Peers, q)),
    )
    .route(
        "/api/admin/secure-peers/v1/pairings/{pairing_id}",
        get(|State(s): S, Path(k): Path<String>| handle(s, Read::Pair(k), None)),
    )
    .route(
        "/api/admin/secure-peers/v1/pairings/{pairing_id}/completion",
        get(
            |State(s): S, Path(k): Path<String>, RawQuery(q): RawQuery| {
                handle(s, Read::Completion(k), q)
            },
        ),
    )
}
