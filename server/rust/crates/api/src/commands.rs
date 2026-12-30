//! Re-resolve native Codex skills by opaque session-bound identifiers.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_execution::codex::idle::BorrowKind;
use agentsdock_sessions::registry::{Error, Result};
use axum::{
    extract::{Path, RawQuery, State},
    response::Response,
};
use hmac::{Hmac, Mac};
use regex::Regex;
use serde_json::{Value, json};
use sha2::Sha256;
use std::{
    collections::BTreeMap,
    sync::{Arc, LazyLock},
};
const LIMIT: usize = 512;
fn sign(payload: Value) -> String {
    static KEY: LazyLock<String> = LazyLock::new(|| {
        format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        )
    });
    let mut mac = Hmac::<Sha256>::new_from_slice(KEY.as_bytes()).expect("valid HMAC key");
    mac.update(payload.to_string().as_bytes());
    format!("{:x}", mac.finalize().into_bytes())[..32].to_string()
}
fn sanitize(value: &Value, max: usize) -> String {
    static UNSAFE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\p{C}\p{Zl}\p{Zp}&&[^\r\n\t]]").unwrap());
    static LOCATION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)([A-Za-z][A-Za-z0-9+.-]*://.*)|(?:^|[^A-Za-z0-9_])(?:~[/\\]|\.\.?[/\\]|[A-Za-z]:[/\\]|/|\\\\).*").unwrap()
    });
    static EMAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\S+@\S+").unwrap());
    let safe = UNSAFE.replace_all(value.as_str().unwrap_or(""), "");
    let safe = EMAIL.replace_all(&safe, "<email>");
    let safe = LOCATION.replace(&safe, |c: &regex::Captures<'_>| {
        if c.get(1).is_some() {
            " <url>"
        } else {
            " <path>"
        }
    });
    let s = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.chars().count() > max {
        format!(
            "{}…",
            s.chars().take(max - 1).collect::<String>().trim_end()
        )
    } else {
        s
    }
}
struct Catalog {
    public: Value,
    native: BTreeMap<String, Value>,
}
fn inventory(id: &str, cwd: &str, skills: &[Value]) -> Catalog {
    static NAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_.:-]{0,127}$").unwrap());
    let mut commands = Vec::new();
    let mut native = BTreeMap::new();
    for v in skills.iter().take(LIMIT) {
        let Some(name) = v["name"].as_str().filter(|n| NAME.is_match(n)) else {
            continue;
        };
        let Some(path) = v["path"].as_str().filter(|p| {
            !p.contains('\0') && p.chars().count() <= 4096 && std::path::Path::new(p).is_absolute()
        }) else {
            continue;
        };
        if v["enabled"] == false {
            continue;
        }
        let key = format!(
            "pcmd_{}",
            sign(json!(["provider-command-v1", id, "codex", cwd, name, path]))
        );
        if native.contains_key(&key) {
            continue;
        }
        let label = sanitize(&v["interface"]["displayName"], 160);
        let short = &v["interface"]["shortDescription"];
        let description = sanitize(
            if short.as_str().is_some_and(|s| !s.is_empty()) {
                short
            } else {
                &v["description"]
            },
            800,
        );
        let scope = v["scope"]
            .as_str()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| matches!(s.as_str(), "user" | "admin" | "project" | "system"));
        commands.push(json!({"id":key,"name":name,"kind":"skill","label":if label.is_empty(){name}else{&label},
            "description":description,"scope":scope,"source":if v["pluginId"].as_str().is_some_and(|v|!v.is_empty()){"plugin"}else{"codex"},"invocation":format!("/{name}")}));
        native.insert(key, json!({"type":"skill","name":name,"path":path}));
    }
    let mut ordered = commands.iter().collect::<Vec<_>>();
    ordered.sort_by_key(|v| v["id"].as_str());
    let truncated = skills.len() > LIMIT;
    let revision = format!(
        "pcmdrev_{}",
        sign(
            json!({"backend":"codex","binding_context":id,"commands":ordered,"cwd":cwd,"truncated":truncated,"version":1})
        )
    );
    let mut support = json!({"available":true,"mode":"native"});
    if truncated {
        support["reason"] = json!("Showing the first 512 provider skills.")
    }
    Catalog {
        public: json!({"backend":"codex","commands":commands,"revision":revision,"support":support}),
        native,
    }
}
fn unavailable() -> Error {
    error(503, "Codex local skills are temporarily unavailable")
}
async fn list(s: &ServiceState, id: &str, cwd: &str, refresh: bool) -> Result<Catalog> {
    let lease = s
        .codex_manager
        .as_ref()
        .ok_or_else(unavailable)?
        .acquire(id, BorrowKind::Maintenance)
        .await
        .map_err(|_| unavailable())?;
    let runtime = lease.runtime().map_err(|_| unavailable())?;
    let raw = runtime
        .client()
        .request("skills/list", json!({"cwds":[cwd],"forceReload":refresh}))
        .await
        .map_err(|_| unavailable())?
        .value;
    let cwd = cwd.to_owned();
    let id = id.to_owned();
    tokio::task::spawn_blocking(move || {
        let path = std::path::Path::new(&cwd)
            .canonicalize()
            .map_err(|_| unavailable())?;
        let entry = raw["data"]
            .as_array()
            .ok_or_else(unavailable)?
            .iter()
            .take(32)
            .find(|v| {
                v["cwd"].as_str().is_some_and(|p| {
                    std::path::Path::new(p)
                        .canonicalize()
                        .is_ok_and(|actual| actual == path)
                })
            });
        Ok(inventory(
            &id,
            &cwd,
            entry
                .and_then(|v| v["skills"].as_array())
                .map_or(&[][..], Vec::as_slice),
        ))
    })
    .await
    .map_err(|_| unavailable())?
}
pub async fn get(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    let refresh = form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes())
        .any(|(k, v)| k == "refresh" && matches!(v.as_ref(), "true" | "1"));
    response(async{
        let _gate=s.turn_receipts.as_ref().ok_or_else(unavailable)?.lifecycle(&id).await?;
        let row=super::codex_controls::session(&s,&id).await?;
        let cwd=row["cwd"].as_str().ok_or_else(unavailable)?;
        if row["backend"]!="codex"{return Err(error(409,"Native skills require a Codex chat"))}
        match list(&s,&id,cwd,refresh).await{
            Ok(v)=>Ok(v.public),
            Err(_)=>{
                let mut v=inventory(&id,cwd,&[]).public;
                v["support"]=json!({"available":false,"mode":"unavailable","reason":"Codex local skills are temporarily unavailable."});
                Ok(v)
            }
        }
    }.await)
}
pub fn valid(selection: &Value) -> bool {
    if selection.is_null() {
        return true;
    }
    selection.as_object().is_some_and(|v| v.len() == 2)
        && [("id", "pcmd_"), ("revision", "pcmdrev_")]
            .iter()
            .all(|(k, p)| {
                selection[*k]
                    .as_str()
                    .and_then(|s| s.strip_prefix(p))
                    .is_some_and(|s| {
                        s.len() == 32
                            && s.bytes()
                                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                    })
            })
}
pub async fn input(
    s: &ServiceState,
    id: &str,
    cwd: &str,
    selection: &Value,
    prompt: &str,
) -> Result<Vec<Value>> {
    if selection.is_null() {
        return Ok(vec![json!({"type":"text","text":prompt})]);
    }
    let catalog = list(s, id, cwd, true).await?;
    if selection["revision"] != catalog.public["revision"] {
        return Err(error(
            409,
            "Skill inventory changed. Choose the command again.",
        ));
    }
    let skill = catalog
        .native
        .get(selection["id"].as_str().unwrap_or(""))
        .ok_or_else(|| error(409, "Skill not found"))?;
    let name = skill["name"].as_str().ok_or_else(unavailable)?;
    let suffix = prompt
        .strip_prefix(&format!("/{name}"))
        .filter(|s| s.is_empty() || s.starts_with([' ', '\t', '\r', '\n']))
        .ok_or_else(|| error(409, "The selected skill does not match the message"))?;
    Ok(vec![
        json!({"type":"text","text":format!("${name}{suffix}"),"text_elements":[]}),
        skill.clone(),
    ])
}
#[test]
fn selectors_are_scoped_and_metadata_redacted() {
    let v = json!({"path":std::env::temp_dir().join("SKILL.md"),"name":"example","description":"test person@example.com /private/file"});
    let a = inventory("a", ".", std::slice::from_ref(&v));
    let b = inventory("b", ".", &[v]);
    assert_ne!(a.public["revision"], b.public["revision"]);
    assert_eq!(
        a.public["commands"][0]["description"],
        "test <email> <path>"
    );
    assert!(!a.public.to_string().contains("SKILL.md"));
}
