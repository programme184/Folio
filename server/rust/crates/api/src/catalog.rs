//! Read normal account metadata separately from the saved custom endpoint.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_providers::codex::Client;
use agentsdock_sessions::registry::{Error, Result};
use axum::{
    extract::State,
    http::{HeaderValue, header},
    response::Response,
};
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
pub(super) fn permit() -> Option<tokio::sync::SemaphorePermit<'static>> {
    SLOTS.try_acquire().ok()
}
fn unavailable() -> Error {
    error(503, "Codex account metadata unavailable")
}
fn safe(v: &Value) -> Option<&str> {
    v.as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
}
fn project(v: &Value) -> Result<Value> {
    let required = v["requiresOpenaiAuth"].as_bool().ok_or_else(unavailable)?;
    let a = &v["account"];
    if !a.is_null() && !a.is_object() {
        return Err(unavailable());
    }
    let mode = if a.is_null() {
        "none"
    } else {
        match a["type"].as_str() {
            Some(t @ ("apiKey" | "chatgpt")) => t,
            _ => "other",
        }
    };
    let mut email = None;
    let mut plan = None;
    if mode == "chatgpt" {
        email = safe(&a["email"]).filter(|e| {
            e.len() <= 254
                && e.bytes().all(|b| b.is_ascii_graphic())
                && e.split_once('@').is_some_and(|(user, host)| {
                    !user.is_empty()
                        && !host.contains('@')
                        && host
                            .split_once('.')
                            .is_some_and(|(a, b)| !a.is_empty() && !b.is_empty())
                })
        });
        plan = safe(&a["planType"]).filter(|v| {
            matches!(
                *v,
                "free"
                    | "go"
                    | "plus"
                    | "pro"
                    | "team"
                    | "business"
                    | "enterprise"
                    | "edu"
                    | "unknown"
            )
        })
    }
    Ok(
        json!({"available":true,"auth_mode":mode,"email":email,"plan_type":plan,"requires_openai_auth":required,"login_reload_available":false}),
    )
}
async fn status(c: &Client) -> Result<Value> {
    project(
        &c.request("account/read", json!({"refreshToken":false}))
            .await
            .map_err(|_| unavailable())?
            .value,
    )
}
fn respond(result: Result<Value>) -> Response {
    let mut res = response(result);
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}
pub async fn auth(State(s): State<Arc<ServiceState>>) -> Response {
    respond(account(&s).await)
}
pub async fn disabled_key() -> Response {
    respond(Err(error(
        409,
        "API key sign-in is disabled because it changes the shared Codex CLI login. Configure a custom endpoint for a new chat.",
    )))
}
pub async fn reload_login(State(s): State<Arc<ServiceState>>, body: axum::body::Bytes) -> Response {
    respond(
        async {
            if body.len() > 1024 || serde_json::from_slice::<Value>(&body).ok() != Some(json!({})) {
                return Err(error(
                    400,
                    "Send an empty JSON object to reload Codex sign-in",
                ));
            }
            s.ownership.validate().map_err(|_| unavailable())?;
            s.codex_manager
                .as_ref()
                .ok_or_else(unavailable)?
                .reload_login()
                .await?;
            let mut v = account(&s).await?;
            v["login_reload_pending"] = json!(false);
            Ok(v)
        }
        .await,
    )
}
async fn account(s: &ServiceState) -> Result<Value> {
    if s.codex_manager.is_none() {
        return Ok(
            json!({"available":false,"auth_mode":"none","requires_openai_auth":true,"email":null,"plan_type":null}),
        );
    }
    let _permit = permit().ok_or_else(unavailable)?;
    let client = s
        .codex_connections
        .as_ref()
        .ok_or_else(unavailable)?
        .account_client()
        .await?;
    let result = status(&client).await;
    client.close().await;
    let mut v = result?;
    v["login_reload_available"] = json!(true);
    Ok(v)
}
async fn models(c: &Client) -> Result<Vec<Value>> {
    let mut rows = vec![];
    let mut cursor = Value::Null;
    for _ in 0..8 {
        let page = c
            .request(
                "model/list",
                json!({"cursor":cursor,"limit":100,"includeHidden":false}),
            )
            .await
            .map_err(|_| unavailable())?
            .value;
        let data = page["data"]
            .as_array()
            .filter(|v| v.len() <= 100)
            .ok_or_else(unavailable)?;
        rows.extend(data.iter().cloned());
        if page["nextCursor"].is_null() {
            return Ok(rows);
        }
        cursor = page["nextCursor"].clone();
        if !cursor.is_string() {
            return Err(unavailable());
        }
    }
    Err(unavailable())
}
fn options(rows: &[Value]) -> Value {
    let default = json!({"value":"","label":"Server default"});
    let mut models = vec![default.clone()];
    let mut efforts = vec![default.clone()];
    let mut per_model = json!({});
    let mut primary = None;
    let mut ids = HashSet::new();
    let mut levels = HashSet::new();
    for row in rows {
        if row["hidden"] == true {
            continue;
        }
        let Some(id) = safe(&row["model"]).or_else(|| safe(&row["id"])) else {
            continue;
        };
        if !ids.insert(id) {
            continue;
        }
        let mut supported = vec![default.clone()];
        for entry in row["supportedReasoningEfforts"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let Some(level) = safe(&entry["reasoningEffort"]) else {
                continue;
            };
            let option = json!({"value":level,"label":level});
            if levels.insert(level) {
                efforts.push(option.clone())
            }
            supported.push(option);
        }
        per_model[id] = json!(supported);
        if row["isDefault"] == true {
            primary = Some((id, safe(&row["defaultReasoningEffort"])))
        }
        models.push(
            json!({"value":id,"label":safe(&row["displayName"]).unwrap_or(id),"efforts":supported}),
        );
    }
    json!({"models":models,"efforts":efforts,"model_efforts":per_model,"model_source":"Codex model/list",
        "effort_source":"Codex model/list","default_model":primary.map(|p|p.0),"default_effort":primary.and_then(|p|p.1)})
}
async fn discover(s: Arc<ServiceState>) -> Result<Value> {
    let _permit = permit().ok_or_else(unavailable)?;
    let service = s.codex_connections.as_ref().ok_or_else(unavailable)?;
    let store = service.store();
    let installed = s.codex_manager.is_some();
    let custom = tokio::task::spawn_blocking(move || {
        store.catalog(
            installed,
            None,
            false,
            chrono::Utc::now().timestamp() as f64,
        )
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())?;
    let mut account = None;
    let mut listed = None;
    if installed && let Ok(client) = service.account_client().await {
        account = status(&client).await.ok();
        listed = models(&client).await.ok();
        client.close().await;
    }
    let ts = super::session_creation::timestamp()?;
    let credentials = account.as_ref().is_some_and(|a| a["auth_mode"] != "none");
    let ready = account
        .as_ref()
        .is_some_and(|a| a["requires_openai_auth"] == false || credentials);
    let (status, message) = if !installed {
        ("missing", "Codex CLI unavailable")
    } else if account.is_none() {
        ("error", "Codex account check failed")
    } else if ready {
        ("ready", "Codex is available")
    } else {
        ("unauthenticated", "Sign in to Codex")
    };
    let mut entry = options(listed.as_deref().unwrap_or_default());
    entry["custom_provider"] = custom;
    entry["available"] = json!(ready);
    entry["native_credentials_present"] = json!(credentials);
    entry["discovery_status"] = json!(if listed.is_some() {
        "ready"
    } else {
        "unavailable"
    });
    entry["diagnostic"] = json!({"backend":"codex","status":status,"available":ready,"installed":installed,"authenticated":credentials,"message":message,"checked_at":ts});
    // The desktop discards the entire catalog when a required backend has
    // no models array. Never substitute cached choices for an absent list.
    let claude = json!({"available":false,"models":[],"efforts":[],"model_efforts":{},
        "discovery_status":"unavailable","diagnostic":{"backend":"claude","status":"unavailable",
        "available":false,"message":"Claude model discovery unavailable","checked_at":ts}});
    Ok(json!({"backends":{"codex":entry,"claude":claude},"generated_at":ts}))
}
pub async fn get(State(s): State<Arc<ServiceState>>) -> Response {
    respond(
        tokio::spawn(discover(s))
            .await
            .map_err(|_| unavailable())
            .and_then(|r| r),
    )
}

#[test]
fn picker_filters_hidden_and_account_secrets() {
    let raw = json!({"account":{"type":"apiKey","email":"private","token":"private"},"requiresOpenaiAuth":true});
    assert!(!project(&raw).unwrap().to_string().contains("private"));
    let data = options(&[
        json!({"model":"hidden","hidden":true}),
        json!({"model":"visible","isDefault":true,"supportedReasoningEfforts":[{"reasoningEffort":"high"}]}),
    ]);
    assert_eq!(data["models"].as_array().unwrap().len(), 2);
    assert_eq!(data["model_efforts"]["visible"][1]["value"], "high");
}
