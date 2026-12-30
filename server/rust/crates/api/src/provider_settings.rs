//! Native settings for explicit provider connections. Provider responses and
//! private records are projected separately so neither can return secret fields.
mod accounts;
#[cfg(test)]
mod tests;
mod vault;
use crate::{
    ServiceState,
    admin_codex_provider::{error, response},
    session_creation::timestamp,
};
use agentsdock_sessions::registry::Result;
use axum::{
    Router,
    body::to_bytes,
    extract::{Path, Request, State},
    http::Method,
    response::Response,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::sync::Mutex;
use vault::{Endpoint, Record, endpoint, revision};
const LIMIT: usize = 16 * 1024;
const BACKENDS: [&str; 4] = ["claude", "opencode", "gemini", "cursor"];
fn unavailable() -> agentsdock_sessions::registry::Error {
    error(503, "Saved endpoint settings are unavailable.")
}
fn stale() -> agentsdock_sessions::registry::Error {
    error(409, "Endpoint settings changed. Refresh and try again.")
}
fn invalid() -> agentsdock_sessions::registry::Error {
    error(400, "Invalid endpoint request.")
}
#[derive(Default)]
pub struct Settings(
    [Mutex<Cache>; 4],
    pub(crate) crate::claude_login::Login,
    pub(crate) Mutex<()>,
    pub(crate) crate::provider_runtime::Registry,
);
#[derive(Default)]
struct Cache {
    catalogs: VecDeque<(u64, Value)>,
    checks: VecDeque<(u64, String, Instant, &'static str)>,
}
impl Cache {
    fn remember(&mut self, r: u64, mut catalog: Value) -> Value {
        let old = self.catalogs.iter().find(|(rev, _)| *rev == r);
        if !matches!(
            catalog["discovery_status"].as_str(),
            Some("ready" | "partial" | "empty")
        ) && let Some((_, old)) = old
        {
            catalog["models"] = old["models"].clone()
        }
        self.catalogs.retain(|(rev, _)| *rev != r);
        self.catalogs.push_back((r, catalog.clone()));
        if self.catalogs.len() > 32 {
            self.catalogs.pop_front();
        }
        if let Some(models) = catalog["models"].as_array_mut() {
            for m in models {
                if let Some((_, _, _, status)) =
                    self.checks.iter().rev().find(|(rev, name, at, _)| {
                        *rev == r
                            && m["value"] == name.as_str()
                            && at.elapsed() < Duration::from_secs(300)
                    })
                {
                    m["check_status"] = json!(status);
                    if matches!(*status, "unsupported" | "model_unavailable") {
                        m["locked"] = json!(true);
                        m["locked_reason"] = json!(
                            "This model rejected a request for this API connection. Check again or choose another model."
                        );
                    }
                }
            }
        }
        catalog
    }
    fn carry(&mut self, r: u64) {
        if let Some((_, v)) = self.catalogs.iter().find(|(n, _)| *n == r) {
            self.remember(r + 1, v.clone());
        }
        let recent = self
            .checks
            .iter()
            .filter(|(n, _, t, _)| *n == r && t.elapsed() < Duration::from_secs(300))
            .map(|(_, m, t, s)| (r + 1, m.clone(), *t, *s))
            .collect::<Vec<_>>();
        self.checks.extend(recent);
        while self.checks.len() > 512 {
            self.checks.pop_front();
        }
    }
}
pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/api/admin/provider-accounts/{backend}",
            get(accounts::account),
        )
        .route(
            "/api/admin/provider-connections/{backend}",
            get(connections).put(connections).delete(connections),
        )
        .route(
            "/api/admin/provider-connections/{backend}/check",
            post(connections),
        )
        .route(
            "/api/admin/provider-models/{backend}",
            get(models).put(models),
        )
        .route("/api/admin/provider-models/{backend}/check", post(models))
}
fn settings<'a>(s: &'a ServiceState, b: &str) -> Result<&'a Mutex<Cache>> {
    let i = BACKENDS
        .iter()
        .position(|v| *v == b)
        .ok_or_else(|| error(400, "Unsupported provider."))?;
    Ok(&s.provider_settings.0[i])
}
async fn body(request: Request) -> Result<Value> {
    if request
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.split(';').next())
        .map(str::trim)
        != Some("application/json")
    {
        return Err(error(415, "JSON is required."));
    }
    let bytes = tokio::time::timeout(
        Duration::from_secs(10),
        to_bytes(request.into_body(), LIMIT),
    )
    .await
    .map_err(|_| error(408, "Endpoint request timed out."))?
    .map_err(|_| error(413, "Endpoint request is too large."))?;
    serde_json::from_slice::<Value>(&bytes)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(invalid)
}
async fn check(endpoint: Endpoint) -> Result<&'static str> {
    Ok(match endpoint {
        Endpoint::Standard(t) => t.probe_text().await,
        Endpoint::Google(t) => t.check().await,
        Endpoint::Cursor(key) => {
            let result = accounts::cursor_catalog(&key).await;
            if result["cli_update_required"] == true {
                "cli_update_required"
            } else if result["discovery_status"] == "ready" {
                "verified"
            } else {
                "connection_failed"
            }
        }
    })
}
fn lock(cache: &Mutex<Cache>) -> Result<tokio::sync::MutexGuard<'_, Cache>> {
    cache
        .try_lock()
        .map_err(|_| error(409, "An endpoint operation is already in progress."))
}
async fn connections(
    State(s): State<Arc<ServiceState>>,
    Path(b): Path<String>,
    request: Request,
) -> Response {
    response(
        async {
            let cache = settings(&s, &b)?;
            let method = request.method().clone();
            if method == Method::GET {
                return Ok(Record::read(&s, &b, None)?.public(&b));
            }
            let mut value = body(request).await?;
            let expected = revision(&value["expected_revision"])?;
            let _guard = lock(cache)?;
            let mut record = Record::read(&s, &b, None)?;
            if record.value["revision"] != expected {
                return Err(stale());
            }
            let count = value.as_object().unwrap().len();
            if method != Method::PUT && count != 1 {
                return Err(invalid());
            }
            if method == Method::DELETE {
                return record.save(&s, &b, None);
            }
            if method == Method::PUT {
                if count != 6
                    || !["model", "base_url", "api_key", "auth_header", "protocol"]
                        .iter()
                        .all(|k| value.get(k).is_some())
                {
                    return Err(invalid());
                }
            } else {
                value = record.selected(&s, &b, None)?
            }
            let status = check(endpoint(&b, &mut value)?).await?;
            let ok = status == "verified";
            if method == Method::PUT
                && !ok
                && !(status == "model_required" && value["model"].is_null())
            {
                return Ok(json!({"ok":false,"status":status}));
            }
            let config = record.save(&s, &b, Some((&value, status, &timestamp()?)))?;
            Ok(json!({"ok":ok,"status":status,"configuration":config}))
        }
        .await,
    )
}
fn auto(b: &str, v: &Value) -> bool {
    b == "gemini"
        && v["base_url"].as_str().is_some_and(|url| {
            matches!(
                url,
                "https://generativelanguage.googleapis.com"
                    | "https://generativelanguage.googleapis.com/v1"
                    | "https://generativelanguage.googleapis.com/v1beta"
            )
        })
}
fn default_model(b: &str, v: &Value) -> Value {
    if auto(b, v) && v["model"].is_null() {
        json!("auto")
    } else {
        v["model"].clone()
    }
}
async fn catalog(t: Endpoint) -> Result<Value> {
    match t {
        Endpoint::Standard(t) => {
            let service =
                agentsdock_providers::endpoint::Service::new(1).map_err(|_| unavailable())?;
            service
                .discover(t)
                .map_err(|_| unavailable())?
                .wait()
                .await
                .map_err(|_| unavailable())
        }
        Endpoint::Google(g) => Ok(g.catalog().await),
        Endpoint::Cursor(key) => Ok(accounts::cursor_catalog(&key).await),
    }
}
async fn models(
    State(s): State<Arc<ServiceState>>,
    Path(b): Path<String>,
    request: Request,
) -> Response {
    response(model_request(s, b, request).await)
}
async fn model_request(s: Arc<ServiceState>, b: String, request: Request) -> Result<Value> {
    let method = request.method().clone();
    if method == Method::POST && !matches!(b.as_str(), "claude" | "opencode" | "gemini") {
        return Err(error(400, "Use this provider's native model check."));
    }
    let mut session = None;
    if method == Method::GET {
        let mut id = None;
        for (k, v) in form_urlencoded::parse(request.uri().query().unwrap_or("").as_bytes()) {
            if k != "session_id" || id.is_some() || v.is_empty() || v.len() > 256 {
                return Err(invalid());
            }
            id = Some(v.into_owned())
        }
        if let Some(id) = id {
            session = Some(
                s.sessions
                    .snapshot()
                    .await?
                    .records
                    .get(&id)
                    .map(|v| v.as_ref().clone())
                    .filter(|r| r["backend"] == b)
                    .ok_or_else(|| error(404, "Chat not found."))?,
            );
        }
    }
    let payload = if method == Method::GET {
        Value::Null
    } else {
        let v = body(request).await?;
        if v.as_object().unwrap().len() != 2
            || v.get("expected_revision").is_none()
            || v.get("model").is_none()
            || !(v["model"].is_null() || v["model"].as_str().is_some_and(|m| !m.trim().is_empty()))
        {
            return Err(invalid());
        }
        v
    };
    if b == "codex" {
        let service = crate::admin_codex_provider::service(&s)?;
        if method == Method::PUT {
            let expected = payload["expected_revision"].as_str().ok_or_else(stale)?;
            return service
                .default_model(
                    expected.to_owned(),
                    payload["model"].as_str().map(String::from),
                    timestamp()?,
                )?
                .wait()
                .await;
        }
        let store = service.store();
        let now = chrono::Utc::now().timestamp_millis() as f64 / 1000.;
        let selected = match session.as_ref() {
            Some(row) => store.for_session(row, now),
            None => store.selection(None),
        }
        .map_err(|e| error(e.status, e.message))?
        .ok_or_else(|| error(409, "Connect a custom API first."))?;
        use agentsdock_providers::endpoint::{Authentication, Protocol};
        let t = selected
            .endpoint_target(Protocol::Responses, Authentication::Bearer)
            .map_err(|_| unavailable())?;
        let result = catalog(Endpoint::Standard(t)).await?;
        if session.is_none()
            && store
                .selection(None)
                .map_err(|_| unavailable())?
                .is_none_or(|r| r.credential_id() != selected.credential_id())
        {
            return Err(stale());
        }
        store
            .record_catalog(
                &agentsdock_providers::codex::credentials::capabilities::Subject::saved(&selected),
                &result,
                now,
            )
            .map_err(|_| unavailable())?;
        return Ok(
            json!({"backend":b,"revision":selected.credential_id(),"check_available":false,"models":result["models"],"default_model":selected.public()["model"],"discovery_status":result["discovery_status"]}),
        );
    }
    let cache = settings(&s, &b)?;
    let mut guard = if method != Method::GET {
        Some(lock(cache)?)
    } else {
        None
    };
    let mut current = Record::read(&s, &b, None)?;
    let mut value = current.selected(&s, &b, session.as_ref())?;
    let r = revision(&value["revision"])?;
    if let Some(ref mut evidence) = guard {
        if revision(&payload["expected_revision"])? != r {
            return Err(stale());
        }
        value["model"] = payload["model"].clone();
        let target = endpoint(&b, &mut value)?;
        if method == Method::POST {
            let model = value["model"]
                .as_str()
                .filter(|m| *m != "auto")
                .ok_or_else(invalid)?;
            let status = check(target).await?;
            if Record::read(&s, &b, None)?.value["revision"] != r {
                return Err(stale());
            }
            evidence
                .checks
                .push_back((r, model.to_owned(), Instant::now(), status));
            if evidence.checks.len() > 512 {
                evidence.checks.pop_front();
            }
            return Ok(
                json!({"backend":b,"revision":r,"model":model,"status":status,"scope":"text_request"}),
            );
        }
        let saved = current.save(
            &s,
            &b,
            Some((
                &value,
                value["last_result"].as_str().ok_or_else(unavailable)?,
                value["checked_at"].as_str().ok_or_else(unavailable)?,
            )),
        )?;
        evidence.carry(r);
        return Ok(
            json!({"backend":b,"revision":saved["revision"],"default_model":default_model(&b,&saved)}),
        );
    }
    let result = catalog(endpoint(&b, &mut value)?).await?;
    let mut cache = cache.lock().await;
    if Record::read(&s, &b, None)?.selected(&s, &b, session.as_ref())?["revision"] != r {
        return Err(stale());
    }
    let mut result = cache.remember(r, result);
    if auto(&b, &value) {
        let list = result["models"].as_array_mut().ok_or_else(unavailable)?;
        list.retain(|m| m["value"] != "auto");
        list.insert(0, json!({"value":"auto","label":"Auto (Gemini CLI)"}));
        list.truncate(512);
    }
    Ok(
        json!({"backend":b,"revision":r,"default_model":default_model(&b,&value),"models":result["models"],"discovery_status":result["discovery_status"],"check_available":b!="cursor"}),
    )
}
