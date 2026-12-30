//! Coalesce open/subscribe notifications and retry bounded provider deltas.
use super::*;
use agentsdock_storage::private_directory::Directory;
use axum::{Json, extract::Path as Session, http::StatusCode, response::IntoResponse};
use std::sync::Mutex;

#[derive(Default)]
pub struct Maintenance {
    running: Mutex<HashMap<String, bool>>,
    // Only one cooperating importer can own the per-user history lock.
    pub(super) serial: tokio::sync::Mutex<()>,
}

pub(super) fn stamp(root: &Path, path: &Path) -> Option<Value> {
    let file = ownership::open(root, path).ok()?;
    let meta = file.metadata().ok()?;
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    };
    #[cfg(windows)]
    let identity = agentsdock_storage::private_directory::identity(&file).ok()?;
    Some(
        json!({"root":root.to_str()?,"path":path.to_str()?,"identity":identity,
        "bytes":meta.len(),"modified":meta.modified().ok()?}),
    )
}

const NAME: &str = "native-history-maintenance.json";
const MAX: usize = 8192;
fn directory(state: &Path, id: &str) -> Option<Directory> {
    Directory::open(state, false)
        .ok()?
        .open_child("sessions", true)
        .ok()?
        .open_child(id, true)
        .ok()
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn current_stamp(row: &Value) -> Option<Value> {
    let source = &row["_native_history_cursor"]["source"];
    if let (Some(root), Some(path)) = (source["root"].as_str(), source["path"].as_str()) {
        // Never send a stored path to an arbitrary device or network share.
        #[cfg(windows)]
        if root.starts_with(r"\\") || path.starts_with(r"\\") {
            return None;
        }
        return stamp(Path::new(root), Path::new(path));
    }
    None
}
fn eligible(state: &Path, id: &str, row: &Value) -> bool {
    let current = current_stamp(row);
    if current
        .as_ref()
        .is_some_and(|v| v == &row["_native_history_cursor"]["source"])
    {
        return false;
    }
    let previous = directory(state, id)
        .and_then(|dir| dir.read(NAME, MAX).ok().flatten())
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .unwrap_or_default();
    previous["stamp"] != current.unwrap_or_default()
        || previous["session"] != row["session_id"]
        || previous["backend"] != row["backend"]
        || previous["retry_at"]
            .as_u64()
            .is_none_or(|time| time <= now() || time > now() + 60)
}
fn persist(state: &Path, id: &str, row: &Value, status: &str, delay: u64) {
    let Some(dir) = directory(state, id) else {
        return;
    };
    let Ok(prior) = dir.read(NAME, MAX) else {
        return;
    };
    // Record the failed version only. A successful scan must not suppress a
    // newer write racing its completion.
    let observed = if status == "deferred" {
        current_stamp(row)
    } else {
        None
    };
    let value = json!({"session":row["session_id"],"backend":row["backend"],"stamp":observed,"status":status,"retry_at":now()+delay});
    let _ = dir.write(NAME, value.to_string().as_bytes(), prior.as_deref(), MAX);
}
fn ready(s: &ServiceState, id: &str, row: &Value) -> bool {
    !s.events.closed()
        && !s.turn_control.is_active(id)
        && row["_fork_initializing"] != true
        && row["_history_import_initializing"] != true
        && row["session_id"].as_str().is_some_and(valid)
        && matches!(row["backend"].as_str(), Some("codex" | "claude"))
        && (row["_native_import"] == 1 || crate::native_turn_events::enabled(s, row))
}

pub(crate) fn schedule(s: &Arc<ServiceState>, id: &str, row: &Value, explicit: bool) -> bool {
    if !ready(s, id, row) {
        return false;
    }
    {
        let Ok(mut running) = s.maintenance.running.lock() else {
            return false;
        };
        if let Some(force) = running.get_mut(id) {
            *force |= explicit;
            return true;
        }
        running.insert(id.into(), explicit);
    }
    let state = Arc::downgrade(s);
    let id = id.to_string();
    let owner = row["session_id"].clone();
    let backend = row["backend"].clone();
    tokio::spawn(async move {
        let mut check = !explicit;
        if check {
            tokio::time::sleep(Duration::from_millis(250)).await
        }
        loop {
            let Some(s) = state.upgrade() else { return };
            let Ok(snapshot) = s.sessions.snapshot().await else {
                break;
            };
            let Some(row) = snapshot.records.get(&id).cloned() else {
                break;
            };
            drop(snapshot);
            if !ready(&s, &id, &row)
                || row["session_id"] != owner
                || row["backend"] != backend
                || s.ownership.validate().is_err()
            {
                break;
            }
            if check {
                let (root, key, copy) = (s.state_directory.clone(), id.clone(), row.clone());
                if !tokio::task::spawn_blocking(move || eligible(&root, &key, &copy))
                    .await
                    .unwrap_or(false)
                {
                    // An explicit retry can arrive during debounce or stat.
                    // Decide whether to retire atomically with that request.
                    let Ok(mut tasks) = s.maintenance.running.lock() else {
                        return;
                    };
                    if tasks.get(&id) != Some(&true) {
                        tasks.remove(&id);
                        return;
                    }
                }
            }
            let result = sync::inner(s.clone(), id.clone(), json!({"force":true})).await;
            let (status, delay) = match result {
                Ok(r) if r["pending"] == true => ("pending", 1),
                Ok(_) => ("idle", 15),
                Err(e) if e.status == 409 || e.status == 404 => break,
                Err(_) => ("deferred", 60),
            };
            if s.events.closed() || s.ownership.validate().is_err() {
                break;
            }
            let (root, key) = (s.state_directory.clone(), id.clone());
            let _ = tokio::task::spawn_blocking(move || persist(&root, &key, &row, status, delay))
                .await;
            if status != "pending" {
                break;
            }
            check = false;
            tokio::time::sleep(Duration::from_millis(1100)).await;
        }
        if let Some(s) = state.upgrade()
            && let Ok(mut running) = s.maintenance.running.lock()
        {
            running.remove(&id);
        }
    });
    true
}

pub(crate) async fn retry(
    State(s): State<Arc<ServiceState>>,
    Session(id): Session<String>,
) -> Response {
    if s.ownership.validate().is_err() {
        return response(Err(error(503, "state ownership changed")));
    }
    let snapshot = match s.sessions.snapshot().await {
        Ok(v) => v,
        Err(e) => return response(Err(e)),
    };
    let Some(row) = snapshot.records.get(&id) else {
        return response(Err(error(404, "session not found")));
    };
    if s.turn_control.is_active(&id)
        || row["_fork_initializing"] == true
        || row["_history_import_initializing"] == true
    {
        return response(Err(error(
            409,
            "history maintenance waits for this chat to become idle",
        )));
    }
    let scheduled = schedule(&s, &id, row, true);
    (StatusCode::ACCEPTED,Json(json!({"scheduled":scheduled,"history_maintenance":if scheduled{json!({"status":"pending"})}else{json!({})}}))).into_response()
}
