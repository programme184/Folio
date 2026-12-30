//! Jobs share the session lifecycle gate with sends and archive operations.
//! Only jobs created for the native preview may dispatch on this listener.
mod calendar;
mod dispatch;
pub(crate) mod history;
mod interval;
use super::{
    ServiceState,
    session_creation::timestamp,
    session_metadata::{error, response},
};
use agentsdock_sessions::deletion::outbox::{JOBS_LIMIT as LIMIT, JOBS_LOCK};
use agentsdock_sessions::registry::Result;
use agentsdock_storage::private_directory::Directory;
use axum::{
    Json, Router,
    extract::{Path, RawQuery, State},
    response::Response,
    routing::{get, patch, post},
};
pub use dispatch::start;
use serde_json::{Map, Value, json};
use std::sync::Arc;
use uuid::Uuid;
const FILE: &str = "jobs.json";
type Records = Map<String, Value>;
pub(super) fn retiring(s: &ServiceState, id: &str) -> Result<usize> {
    with_jobs(s, false, |map| {
        let mut count = 0;
        for job in map.values().filter(|v| v["session_id"] == id) {
            if job["_native_interval"] != 1 {
                return Err(error(409, "Unsupported job attached to chat"));
            }
            count += 1;
        }
        Ok(count)
    })
}
fn missing() -> agentsdock_sessions::registry::Error {
    error(404, "job not found")
}
fn unavailable<T>(_: T) -> agentsdock_sessions::registry::Error {
    error(503, "Job registry unavailable")
}
fn with_jobs<T>(
    s: &ServiceState,
    write: bool,
    work: impl FnOnce(&mut Records) -> Result<T>,
) -> Result<T> {
    let _lock = JOBS_LOCK.lock().map_err(unavailable)?;
    s.ownership.validate().map_err(unavailable)?;
    let root = Directory::open(&s.state_directory, true).map_err(unavailable)?;
    let old = root.read(FILE, LIMIT).map_err(unavailable)?;
    let mut map: Records = match &old {
        Some(bytes) => serde_json::from_slice(bytes).map_err(unavailable)?,
        None => Map::new(),
    };
    if map
        .iter()
        .any(|(id, j)| j["id"] != *id || !j["session_id"].is_string())
    {
        return Err(unavailable(()));
    }
    let result = work(&mut map)?;
    if write {
        let data = serde_json::to_vec(&map).map_err(unavailable)?;
        root.write(FILE, &data, old.as_deref(), LIMIT)
            .map_err(unavailable)?;
    }
    Ok(result)
}
pub(super) fn count(s: &ServiceState) -> Result<usize> {
    with_jobs(s, false, |m| Ok(m.len()))
}
pub(crate) fn attached(s: &ServiceState, id: &str) -> bool {
    with_jobs(s, false, |m| Ok(m.values().any(|j| j["session_id"] == id))).unwrap_or(true)
}
// The caller holds the session lifecycle gate. Repeat before unarchiving
// so an interrupted archive cannot reactivate a pending manual dispatch.
pub(super) fn pause(s: &ServiceState, id: &str) -> Result<()> {
    let matches = |j: &Value| {
        j["session_id"] == id
            && j["_native_interval"] == 1
            && (j["enabled"] == true || j["manual_run_pending"] == true)
    };
    if !with_jobs(s, false, |m| Ok(m.values().any(matches)))? {
        return Ok(());
    }
    with_jobs(s, true, |m| {
        for job in m.values_mut().filter(|j| matches(j)) {
            job["enabled"] = json!(false);
            job["manual_run_pending"] = json!(false);
            job["next_run_at"] = Value::Null;
            job["scheduled_run_at"] = Value::Null;
            revise(job)?;
        }
        Ok(())
    })
}
fn public(job: &Value) -> Result<Value> {
    let mut v = job.clone();
    v.as_object_mut()
        .ok_or_else(missing)?
        .retain(|k, _| !k.starts_with('_'));
    for key in [
        "next_run_at",
        "scheduled_run_at",
        "schedule_start_at",
        "last_scheduled_run_at",
    ] {
        if let Some(n) = v[key].as_f64() {
            v[format!("{key}_iso")] = json!(interval::iso(n)?)
        }
    }
    if v["timezone"].is_null() {
        v["timezone"] = json!("UTC")
    }
    if v["context_mode"].is_null() {
        v["context_mode"] = json!("chat")
    }
    if v["schedule_kind"].is_null() {
        v["schedule_kind"] = json!(if v["rrule"].is_string() {
            "rrule"
        } else if v["cron_expression"].is_string() {
            "cron"
        } else {
            "interval"
        })
    }
    v["manual_run_pending"] = json!(job["manual_run_pending"] == true);
    Ok(v)
}
async fn list(s: &ServiceState, session: Option<&str>, scoped: bool) -> Result<Value> {
    if let Some(id) = session
        && scoped
        && !s.sessions.snapshot().await?.records.contains_key(id)
    {
        return Err(error(404, "session not found"));
    }
    let mut jobs = with_jobs(s, false, |m| {
        m.values()
            .filter(|v| session.is_none_or(|id| v["session_id"] == id))
            .map(public)
            .collect::<Result<Vec<_>>>()
    })?;
    jobs.sort_by(|a, b| b["updated_at"].as_str().cmp(&a["updated_at"].as_str()));
    Ok(json!({"jobs":jobs}))
}
fn identity(s: &ServiceState, jid: &str, expected: Option<&str>) -> Result<String> {
    with_jobs(s, false, |m| {
        let j = m.get(jid).ok_or_else(missing)?;
        let id = j["session_id"].as_str().ok_or_else(missing)?;
        if expected.is_some_and(|e| e != id) {
            return Err(missing());
        }
        if j["_native_interval"] != 1 {
            return Err(error(409, "This job requires its original scheduler"));
        }
        Ok(id.into())
    })
}
fn revise(job: &mut Value) -> Result<()> {
    job["updated_at"] = json!(timestamp()?);
    job["_revision"] = json!(Uuid::new_v4().simple().to_string());
    Ok(())
}
use super::inbox::mcp::Scope;
fn project(job: &mut Value) {
    let mut out = json!({});
    for field in [
        "id",
        "title",
        "enabled",
        "schedule_kind",
        "schedule_start_at",
        "next_run_at",
        "last_run_at",
        "interval_seconds",
        "loop",
        "timezone",
        "cron_expression",
        "rrule",
        "run_count",
        "max_runs",
        "context_mode",
        "created_at",
        "updated_at",
        "manual_run_pending",
    ] {
        if let Some(value) = job.get(field) {
            out[field] = value.clone()
        }
    }
    let mut shared = false;
    for kind in ["team", "chat"] {
        let n = job[format!("{kind}_references")]
            .as_array()
            .map_or(0, Vec::len);
        shared |= n != 0;
        out[format!("{kind}_target_count")] = json!(n);
    }
    if !shared {
        out["prompt"] = job["prompt"].clone()
    }
    *job = out;
}
pub(crate) async fn provider(
    s: Arc<ServiceState>,
    owner: Scope,
    method: &str,
    key: Option<String>,
    body: Value,
    q: &str,
) -> Result<Value> {
    let id = owner.id.clone();
    owner.jobs(&s, &s.sessions.snapshot().await?.records, method != "GET")?;
    if method == "GET" {
        let result = if let Some(jid) = key {
            identity(&s, &jid, Some(&id))?;
            let snap = super::native_turn_events::snapshot(&s, &id, 0)
                .await
                .ok_or_else(|| unavailable(()))?;
            history::page(&snap.events, &id, &jid, q)?
        } else {
            let mut v = list(&s, Some(&id), true).await?;
            for j in v["jobs"].as_array_mut().ok_or_else(missing)? {
                project(j)
            }
            v
        };
        owner.jobs(&s, &s.sessions.snapshot().await?.records, false)?;
        return Ok(result);
    }
    if method != "DELETE"
        && body.as_object().is_none_or(|m| {
            m.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "title"
                        | "prompt"
                        | "loop"
                        | "enabled"
                        | "max_runs"
                        | "interval_seconds"
                        | "timezone"
                        | "schedule_kind"
                        | "cron_expression"
                        | "rrule"
                        | "schedule_start_at"
                        | "next_run_at"
                        | "scheduled_run_at"
                )
            })
        })
    {
        return Err(error(422, "Unsupported provider job fields"));
    }
    let mut v = mutate_inner(
        s,
        Some(id),
        key,
        (method != "DELETE").then_some(body),
        Some(owner),
    )
    .await?;
    if v["job"].is_object() {
        project(&mut v["job"])
    }
    Ok(v)
}
async fn mutate(
    s: Arc<ServiceState>,
    scope: Option<String>,
    key: Option<String>,
    body: Option<Value>,
) -> Result<Value> {
    mutate_inner(s, scope, key, body, None).await
}
async fn mutate_inner(
    s: Arc<ServiceState>,
    scope: Option<String>,
    key: Option<String>,
    body: Option<Value>,
    owner: Option<Scope>,
) -> Result<Value> {
    let create = key.is_none();
    let sid = match &key {
        Some(k) => identity(&s, k, scope.as_deref())?,
        None => scope
            .or_else(|| body.as_ref()?["session_id"].as_str().map(str::to_string))
            .ok_or_else(|| error(422, "Missing session_id"))?,
    };
    let jid = key.unwrap_or_else(|| format!("job_{}", &Uuid::new_v4().simple().to_string()[..16]));
    let _gate = s
        .turn_receipts
        .as_ref()
        .ok_or_else(|| unavailable(()))?
        .lifecycle(&sid)
        .await?;
    let rows = s.sessions.snapshot().await?;
    let row = rows
        .records
        .get(&sid)
        .ok_or_else(|| error(404, "session not found"))?;
    if body.is_some() && (row["archived"] == true || !super::native_turn_events::enabled(&s, row)) {
        return Err(error(409, "Job requires an unarchived native Codex chat"));
    }
    tokio::task::spawn_blocking(move || with_jobs(&s, true, |map| {
        if let Some(owner)=owner{
            owner.jobs(&s,&rows.records,true)?;
            if owner.id!=sid||map.get(&jid).is_some_and(|j|["chat_references","team_references"].iter().any(|k|j[*k].as_array().is_some_and(|v|!v.is_empty()))){return Err(error(403,"Cannot modify a routed job"))}
        }
        let mut job = if create {
            if map.contains_key(&jid) {
                return Err(error(409, "Job already exists"));
            }
            json!({"id":jid,"session_id":sid,"_native_interval":1,"created_at":timestamp()?,"loop":false,"enabled":true,
                "max_runs":null,"context_mode":"chat","schedule_kind":"interval","interval_seconds":null,"cron_expression":null,"rrule":null,
                "backend":null,"chat_references":[],"team_references":[],"manual_run_pending":false,"run_count":0,"last_run_at":null})
        } else {
            map.get(&jid)
                .filter(|v| v["session_id"] == sid && v["_native_interval"] == 1)
                .cloned()
                .ok_or_else(missing)?
        };
        let Some(body) = body else {
            map.remove(&jid);
            return Ok(json!({"ok":true,"deleted":true}));
        };
        interval::edit(&mut job, &body, create)?;
        revise(&mut job)?;
        let response = json!({"job":public(&job)?});
        map.insert(jid, job);
        Ok(response)
    })).await.map_err(unavailable)?
}
pub fn routes() -> Router<Arc<ServiceState>> {
    type S = State<Arc<ServiceState>>;
    type P = Path<String>;
    type Both = Path<(String, String)>;
    Router::new()
        .route("/api/sessions/{id}/jobs/{jid}/runs", get(history::runs))
        .route(
            "/api/jobs",
            get(|State(s): S, RawQuery(raw): RawQuery| async move {
                let q = form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes())
                    .find(|(k, _)| k == "session_id");
                response(list(&s, q.as_ref().map(|(_, v)| v.as_ref()), false).await)
            })
            .post(|State(s): S, Json(v): Json<Value>| async move {
                response(mutate(s, None, None, Some(v)).await)
            }),
        )
        .route(
            "/api/sessions/{id}/jobs",
            get(
                |State(s): S, Path(id): P| async move { response(list(&s, Some(&id), true).await) },
            )
            .post(
                |State(s): S, Path(id): P, Json(v): Json<Value>| async move {
                    response(mutate(s, Some(id), None, Some(v)).await)
                },
            ),
        )
        .route(
            "/api/jobs/{jid}",
            patch(|State(s): S, Path(j): P, Json(v): Json<Value>| async move {
                response(mutate(s, None, Some(j), Some(v)).await)
            })
            .delete(|State(s): S, Path(j): P| async move {
                response(mutate(s, None, Some(j), None).await)
            }),
        )
        .route(
            "/api/sessions/{id}/jobs/{jid}",
            patch(
                |State(s): S, Path((id, j)): Both, Json(v): Json<Value>| async move {
                    response(mutate(s, Some(id), Some(j), Some(v)).await)
                },
            )
            .delete(|State(s): S, Path((id, j)): Both| async move {
                response(mutate(s, Some(id), Some(j), None).await)
            }),
        )
        .route(
            "/api/jobs/{jid}/run",
            post(|State(s): S, Path(j): P| async move {
                response(
                    tokio::spawn(dispatch::attempt(s, j, true))
                        .await
                        .map_err(unavailable)
                        .and_then(|v| v),
                )
            }),
        )
}
