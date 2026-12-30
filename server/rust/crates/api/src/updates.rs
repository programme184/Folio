//! Signed update preparation. Keep native receipts separate from the
//! Python installer's activation journal. Never execute an archive.
use super::{
    ServiceState,
    admin_codex_provider::{error, response},
    maintenance::{VERSION, blockers, identify, target, unavailable},
    release,
    session_creation::timestamp,
};
use agentsdock_sessions::registry::{Error, Result};
use agentsdock_storage::private_directory::Directory;
use axum::{
    Router,
    body::Bytes,
    extract::{RawQuery, State},
    http::Uri,
    response::Response,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;
pub(crate) mod managed;
const RECEIPT: &str = "native-update.json";
const LIMIT: usize = 1600000;
fn invalid() -> Error {
    error(422, "Invalid server update request")
}
fn root(s: &ServiceState) -> Result<Directory> {
    s.ownership.validate().map_err(|_| unavailable())?;
    Directory::open(&s.state_directory, true)
        .and_then(|d| d.child("admin", true))
        .map_err(|_| unavailable())
}
fn read(d: &Directory) -> Result<(Option<Vec<u8>>, Value)> {
    let raw = d.read(RECEIPT, LIMIT).map_err(|_| unavailable())?;
    let v = match &raw {
        None => json!({"phase":"idle"}),
        Some(bytes) => serde_json::from_slice(bytes).map_err(|_| unavailable())?,
    };
    if !v.is_object() {
        return Err(unavailable());
    }
    Ok((raw, v))
}
fn put(d: &Directory, old: Option<&[u8]>, v: &mut Value) -> Result<()> {
    v["updated_at"] = json!(timestamp()?);
    d.write(RECEIPT, v.to_string().as_bytes(), old, LIMIT)
        .map_err(|_| error(409, "Update reservation changed"))
}
fn public(s: &ServiceState, mut v: Value) -> Result<Value> {
    v.as_object_mut()
        .ok_or_else(unavailable)?
        .retain(|k, _| !k.starts_with('_'));
    identify(s, &mut v)?;
    Ok(v)
}
async fn status(State(s): State<Arc<ServiceState>>, RawQuery(q): RawQuery) -> Response {
    response((|| {
        if let Some(q) = q {
            let mut b = json!({});
            for (k, v) in form_urlencoded::parse(q.as_bytes()) {
                if b.get(k.as_ref()).is_some() {
                    return Err(invalid());
                }
                b[k.as_ref()] = json!(v)
            }
            target(&s, &b)?
        }
        public(&s, read(&root(&s)?)?.1)
    })())
}
async fn submit(State(s): State<Arc<ServiceState>>, uri: Uri, body: Bytes) -> Response {
    response(reserve(s, uri, body).await)
}
async fn reserve(s: Arc<ServiceState>, uri: Uri, body: Bytes) -> Result<Value> {
    if body.len() > 16384 {
        return Err(error(413, "Update request too large"));
    }
    let b: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
    let action = uri.path().rsplit('/').next().ok_or_else(invalid)?;
    target(&s, &b)?;
    let _op = s
        .control
        .operation
        .try_lock()
        .map_err(|_| error(409, "Server maintenance in progress"))?;
    if s.control.restarting() {
        return Err(error(409, "Server restarting"));
    }
    let d = root(&s)?;
    let (old, state) = read(&d)?;
    if action == "cancel" {
        if state["phase"] != "pending"
            || state["cancelable"] != true
            || !b["schedule_id"].is_string()
            || state["schedule_id"] != b["schedule_id"]
        {
            return Err(error(409, "Update reservation changed"));
        }
        let mut v = json!({"phase":"idle","cancelable":false,"message":"Reservation cancelled."});
        put(&d, old.as_deref(), &mut v)?;
        if state["preparation_phase"] == "ready"
            && state["_native"] != true
            && let Some(key) = state["schedule_id"]
                .as_str()
                .filter(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            let file = format!("native-{key}.tgz");
            let _ = tokio::task::spawn_blocking(move || {
                let limit = 200 * 1024 * 1024;
                if let Ok(Some(old)) = d.read(&file, limit) {
                    let _ = d.remove(&file, Some(&old), limit);
                }
            })
            .await;
        }
        return public(&s, v);
    }
    if matches!(state["phase"].as_str(), Some("pending" | "activating")) {
        return Err(error(409, "An update is already reserved"));
    }
    let current = VERSION.trim();
    let npm = action == "ensure";
    let (manifest, envelope) = if npm {
        let e = json!({"manifest_base64":b["manifest_base64"],"signature_base64":b["signature_base64"]});
        (release::verify(&e, true)?, e)
    } else {
        let channel = match b["track"].as_str() {
            Some("stable") => "stable",
            Some("beta") => "beta",
            None if b["track"].is_null() => release::track(current),
            _ => return Err(invalid()),
        };
        release::latest(channel).await?
    };
    let tag = manifest["version"].as_str().ok_or_else(invalid)?;
    if !b["version"].is_null() && b["version"] != tag {
        return Err(error(409, "The signed release changed"));
    }
    let channel = release::track(tag);
    let eligible = release::version(tag)? > release::version(current)?;
    let mut v = json!({"phase":if eligible{"available"}else{"current"},"checked_at":timestamp()?,"track":channel,"latest_version":tag,"update_available":eligible,"api_contract_version":manifest["api_contract_version"]});
    if managed::managed() && eligible && managed::asset(&manifest).is_err() {
        if action != "check" {
            return Err(error(409, "Release has no signed binary for this platform"));
        }
        v["update_available"] = json!(false);
        v["phase"] = json!("incompatible");
        v["message"] = json!("Release has no signed binary for this platform.");
    }
    if action == "check" || !eligible {
        put(&d, old.as_deref(), &mut v)?;
        return public(&s, v);
    }
    if !b["when_idle"].is_null() && !b["when_idle"].is_boolean() {
        return Err(invalid());
    }
    let idle = npm || b["when_idle"] == true;
    let snapshot = blockers(&s).await?;
    if snapshot["blocked"] == true && !idle {
        return Err(error(409, "Server has active work"));
    }
    let key = Uuid::new_v4().simple().to_string();
    v["phase"] = json!("pending");
    v["schedule_id"] = json!(key);
    v["target_version"] = json!(tag);
    v["pending_at"] = json!(timestamp()?);
    v["cancelable"] = json!(true);
    v["when_idle"] = json!(idle);
    v["preparation_phase"] = json!("checking");
    v["_signed"] = envelope;
    v["_coordinated"] = json!(npm);
    put(&d, old.as_deref(), &mut v)?;
    public(&s, v)
}
async fn advance(s: Arc<ServiceState>) -> Result<()> {
    let d = root(&s)?;
    let (old, mut v) = read(&d)?;
    if v["phase"] != "pending" || s.control.restarting() {
        return Ok(());
    }
    if blockers(&s).await?["blocked"] == true {
        return Ok(());
    }
    if v["preparation_phase"] == "ready" {
        if !managed::managed() || v["_native"] != true {
            return Ok(());
        }
        let Ok(_op) = s.control.operation.try_lock() else {
            return Ok(());
        };
        let Ok(_exclusive) = s.control.barrier.try_write() else {
            return Ok(());
        };
        if read(&d)?.0 != old || s.control.restarting() || blockers(&s).await?["blocked"] == true {
            return Ok(());
        }
        v["phase"] = json!("activating");
        v["cancelable"] = json!(false);
        put(&d, old.as_deref(), &mut v)?;
        s.control.activate();
        return Ok(());
    }
    let key = v["schedule_id"]
        .as_str()
        .filter(|k| k.len() == 32 && k.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(invalid)?
        .to_owned();
    let result = async {
        let m = release::verify(&v["_signed"], v["_coordinated"] == true)?;
        if m["version"] != v["target_version"] {
            return Err(invalid());
        }
        if managed::managed() {
            managed::stage(&s, &m).await?;
            return Ok(None);
        }
        release::archive(&m).await.map(Some)
    }
    .await;
    let Ok(_op) = s.control.operation.try_lock() else {
        return Ok(());
    };
    if s.control.restarting() || read(&d)?.0 != old {
        return Ok(());
    }
    match result {
        Err(e) => {
            v["phase"] = json!("failed");
            v["cancelable"] = json!(false);
            v["message"] = json!(e.message);
            v["finished_at"] = json!(timestamp()?);
        }
        Ok(None) => {
            v["_native"] = json!(true);
            v["preparation_phase"] = json!("ready");
            v["message"] = json!("Native binary verified. Waiting for an idle service.");
        }
        Ok(Some(data)) => {
            let file = format!("native-{key}.tgz");
            let dir = root(&s)?;
            tokio::task::spawn_blocking(move || {
                let max = 200 * 1024 * 1024;
                if dir.read(&file, max)?.as_deref() == Some(&data[..]) {
                    return Ok(());
                }
                dir.write(&file, &data, None, max)
            })
            .await
            .map_err(|_| unavailable())?
            .map_err(|_| unavailable())?;
            v["preparation_phase"] = json!("ready");
            v["message"] = json!(
                "Signed archive verified. Native activation requires a compatible installer."
            );
        }
    }
    put(&d, old.as_deref(), &mut v)
}
pub fn monitor(s: &Arc<ServiceState>) {
    let state = Arc::downgrade(s);
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let Some(s) = state.upgrade() else { break };
            if s.events.closed() || s.control.restarting() {
                break;
            }
            if s.state_directory.join("admin").join(RECEIPT).is_file() {
                let _ = advance(s).await;
            }
        }
    });
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/admin/update", get(status))
        .route("/api/admin/update/check", post(submit))
        .route("/api/admin/update/start", post(submit))
        .route("/api/admin/update/cancel", post(submit))
        .route("/api/admin/update/ensure", post(submit))
}
