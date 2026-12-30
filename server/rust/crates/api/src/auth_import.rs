//! Explicit native admin imports only. Never inspect the desktop's account
//! database or log a request body, CLI output, or filesystem error.
use super::{
    ServiceState,
    admin_codex_provider::{error, response},
};
use agentsdock_sessions::registry::{Error, Result};
use agentsdock_storage::private_directory::Directory;
use axum::{Router, body::Bytes, extract::State, response::Response, routing::post};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::{Value, json};
use std::{env, path::PathBuf, sync::Arc};
fn invalid() -> Error {
    error(400, "Invalid CLI authentication document")
}
fn unavailable() -> Error {
    error(503, "CLI credential storage unavailable")
}
fn jwt(v: &Value) -> Result<Value> {
    let s = v
        .as_str()
        .filter(|s| (20..=8192).contains(&s.len()))
        .ok_or_else(invalid)?;
    let p: Vec<_> = s.split('.').collect();
    if p.len() != 3
        || p.iter().any(|v| {
            v.is_empty()
                || !v
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        })
    {
        return Err(invalid());
    }
    let payload = URL_SAFE_NO_PAD.decode(p[1]).map_err(|_| invalid())?;
    serde_json::from_slice::<Value>(&payload)
        .ok()
        .filter(Value::is_object)
        .ok_or_else(invalid)
}
fn cursor(v: &Value) -> Result<Value> {
    if !v["apiKey"].is_null() {
        if !v["accessToken"].is_null()
            || !v["refreshToken"].is_null()
            || !v["apiKey"].as_str().is_some_and(|s| {
                (1..=8192).contains(&s.len())
                    && !s.chars().any(|c| c.is_whitespace() || c.is_control())
            })
        {
            return Err(invalid());
        }
        return Ok(json!({"apiKey":v["apiKey"]}));
    }
    for key in ["accessToken", "refreshToken"] {
        let c = jwt(&v[key])?;
        if c["iss"] != "https://authentication.cursor.sh"
            || c["exp"]
                .as_f64()
                .is_none_or(|x| x <= chrono::Utc::now().timestamp() as f64 + 60.)
        {
            return Err(invalid());
        }
    }
    Ok(json!({"accessToken":v["accessToken"],"refreshToken":v["refreshToken"]}))
}
fn codex(v: &Value) -> Result<Value> {
    if (!v["auth_mode"].is_null() && v["auth_mode"] != "chatgpt")
        || (!v["OPENAI_API_KEY"].is_null() && v["OPENAI_API_KEY"] != "PROXY_MANAGED")
    {
        return Err(invalid());
    }
    let t = &v["tokens"];
    let account = t["account_id"]
        .as_str()
        .filter(|s| s.len() == 36 && uuid::Uuid::parse_str(s).is_ok())
        .ok_or_else(invalid)?;
    let refresh = t["refresh_token"]
        .as_str()
        .filter(|s| {
            (20..=2048).contains(&s.len())
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._~-".contains(&c))
        })
        .ok_or_else(invalid)?;
    let mut tokens = json!({"account_id":account,"refresh_token":refresh});
    for key in ["access_token", "id_token"] {
        if key == "id_token" && t.get(key).is_none() {
            continue;
        }
        let payload = jwt(&t[key])?;
        let claim = &payload["https://api.openai.com/auth"]["chatgpt_account_id"];
        if !claim.is_null()
            && !claim
                .as_str()
                .is_some_and(|c| c.eq_ignore_ascii_case(account))
        {
            return Err(invalid());
        }
        tokens[key] = t[key].clone()
    }
    if let Some(raw) = t.get("oauth_provenance") {
        if raw.as_object().is_none_or(|m| m.len() != 2)
            || !matches!(
                raw["issuer"].as_str(),
                Some("https://auth.openai.com" | "https://auth.api.openai.org")
            )
            || !raw["client_id"]
                .as_str()
                .and_then(|s| s.strip_prefix("app_"))
                .is_some_and(|s| {
                    (10..=64).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric())
                })
        {
            return Err(invalid());
        }
        tokens["oauth_provenance"] = raw.clone()
    }
    if let Some(raw) = t.get("login_owner_id") {
        if !raw.as_str().is_some_and(|s| {
            (16..=128).contains(&s.len())
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        }) {
            return Err(invalid());
        }
        tokens["login_owner_id"] = raw.clone()
    }
    let at = v["last_refresh"]
        .as_str()
        .and_then(|x| chrono::DateTime::parse_from_rfc3339(x).ok())
        .map(|x| x.to_utc())
        .unwrap_or_else(chrono::Utc::now);
    Ok(
        json!({"auth_mode":"chatgpt","OPENAI_API_KEY":null,"tokens":tokens,"last_refresh":at.to_rfc3339_opts(chrono::SecondsFormat::AutoSi,true)}),
    )
}
fn cursor_root() -> Result<PathBuf> {
    let home = std::env::home_dir().ok_or_else(unavailable)?;
    #[cfg(windows)]
    let root = env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData/Roaming"))
        .join("Cursor");
    #[cfg(target_os = "macos")]
    let root = home.join(".cursor");
    #[cfg(not(any(windows, target_os = "macos")))]
    let root = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("cursor");
    Ok(root)
}
fn save(path: PathBuf, doc: Value) -> Result<()> {
    if !path.is_absolute() || path.parent().is_none() {
        return Err(unavailable());
    }
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(&path)
        .map_err(|_| unavailable())?;
    let dir = Directory::open(&path, false).map_err(|_| unavailable())?;
    let old = dir.read("auth.json", 65536).map_err(|_| unavailable())?;
    dir.write(
        "auth.json",
        doc.to_string().as_bytes(),
        old.as_deref(),
        65536,
    )
    .map_err(|_| unavailable())
}
async fn import<const CODEX: bool>(State(s): State<Arc<ServiceState>>, body: Bytes) -> Response {
    response(
        async {
            if body.len() > if CODEX { 32768 } else { 65536 } {
                return Err(error(413, "Authentication file too large"));
            }
            let v: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
            let doc = if CODEX { codex(&v)? } else { cursor(&v)? };
            let _lock = s
                .provider_settings
                .2
                .try_lock()
                .map_err(|_| error(409, "An import is in progress"))?;
            s.ownership.validate().map_err(|_| unavailable())?;
            if CODEX {
                if [
                    "CODEX_ACCESS_TOKEN",
                    "CODEX_API_KEY",
                    "OPENAI_API_KEY",
                    "OPENAI_IDENTITY_TOKEN_FILE",
                ]
                .iter()
                .any(|key| env::var_os(key).is_some_and(|v| !v.is_empty()))
                {
                    return Err(error(422, "Environment credentials are configured"));
                }
                let path = s.codex_home.clone().ok_or_else(unavailable)?;
                let manager = s.codex_manager.clone().ok_or_else(unavailable)?;
                let client = s
                    .codex_connections
                    .as_ref()
                    .ok_or_else(unavailable)?
                    .account_client()
                    .await?;
                let config = client
                    .request("config/read", json!({"includeLayers":false}))
                    .await;
                client.close().await;
                let cfg = config.map_err(|_| unavailable())?.value;
                if !cfg["config"].is_object()
                    || cfg["config"]["cli_auth_credentials_store"]
                        .as_str()
                        .is_some_and(|mode| mode != "file")
                {
                    return Err(error(422, "Codex file-backed sign-in required"));
                }
                manager.reload_login().await?;
                tokio::task::spawn_blocking(move || manager.with_idle_login(|| save(path, doc)))
                    .await
                    .map_err(|_| unavailable())??;
            } else {
                tokio::task::spawn_blocking(move || save(cursor_root()?, doc))
                    .await
                    .map_err(|_| unavailable())??;
            }
            Ok(json!({"imported":true}))
        }
        .await,
    )
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/admin/codex/auth/import", post(import::<true>))
        .route("/api/admin/cursor/auth/import", post(import::<false>))
}
