//! Only project quota observations. Never persist native account responses.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_execution::codex::idle::BorrowKind;
use axum::{
    extract::{RawQuery, State},
    http::{HeaderValue, header},
    response::Response,
};
use serde_json::{Value, json};
use std::{collections::BTreeMap, sync::Arc};

fn unavailable(backend: &str, reason: &str, kind: &str) -> Value {
    json!({"backend":backend,"status":"unavailable","source":null,"account_kind":kind,
        "observed_at":null,"windows":[],"reason":reason})
}
fn label(s: &str) -> bool {
    !s.is_empty() && s.chars().count() <= 100 && !s.chars().any(char::is_control)
}
fn text(v: &Value) -> Option<&str> {
    v.as_str().filter(|s| label(s))
}
fn number(v: &Value, min: f64) -> Option<&Value> {
    v.as_f64().filter(|n| *n >= min).map(|_| v)
}
fn credits(v: &Value) -> Option<Value> {
    let balance = v["balance"].as_str().filter(|s| {
        let digits =
            |n: &str, max| !n.is_empty() && n.len() <= max && n.bytes().all(|b| b.is_ascii_digit());
        match s.split_once('.') {
            Some((a, b)) => digits(a, 20) && digits(b, 12),
            None => digits(s, 20),
        }
    });
    Some(
        json!({"has_credits":v["hasCredits"].as_bool()?,"unlimited":v["unlimited"].as_bool()?,"balance":balance}),
    )
}
fn snapshot(raw: &Value, at: &str) -> Value {
    let mut buckets = BTreeMap::new();
    let many = raw["rateLimitsByLimitId"].as_object();
    if let Some(map) = many {
        for (key, v) in map.iter().take(32) {
            if label(key) {
                buckets.insert(key.as_str(), v);
            }
        }
    }
    let single = &raw["rateLimits"];
    let key = text(&single["limitId"]).unwrap_or("codex");
    if single.is_object() && !many.is_some_and(|map| map.contains_key(key)) {
        buckets.insert(key, single);
    }
    let mut windows = Vec::new();
    let mut credit = None;
    for (key, bucket) in buckets {
        let name = text(&bucket["limitName"]).or_else(|| {
            if key == "codex" {
                None
            } else {
                text(&bucket["limitId"])
            }
        });
        for slot in ["primary", "secondary"] {
            let w = &bucket[slot];
            if let Some(used) = number(&w["usedPercent"], 0.) {
                windows.push(json!({"id":format!("{key}:{slot}"),"label":name,"used_percent":used,
                    "resets_at":number(&w["resetsAt"],0.),"window_minutes":number(&w["windowDurationMins"],1.),"observed_at":at}));
            }
        }
        if (credit.is_none() || key == "codex")
            && let Some(c) = credits(&bucket["credits"])
        {
            credit = Some(c);
        }
    }
    if windows.is_empty() && credit.is_none() {
        return unavailable("codex", "not_reported", "chatgpt");
    }
    let mut v = json!({"backend":"codex","status":"available","source":"codex-account","account_kind":"chatgpt","observed_at":at,"windows":windows});
    if let Some(c) = credit {
        v["credits"] = c
    }
    v
}
async fn observe(s: &ServiceState, id: &str) -> Option<Value> {
    let lease = s
        .codex_manager
        .as_ref()?
        .acquire(id, BorrowKind::Maintenance)
        .await
        .ok()?;
    let runtime = lease.runtime().ok()?;
    account(runtime.client()).await
}
async fn account(client: &agentsdock_providers::codex::Client) -> Option<Value> {
    let epoch = client.account_epoch();
    let account = client
        .request("account/read", json!({"refreshToken":false}))
        .await
        .ok()?
        .value;
    let kind = account["account"]["type"].as_str();
    if kind != Some("chatgpt") || account["requiresOpenaiAuth"] == false {
        return Some(unavailable(
            "codex",
            "account_usage_unavailable",
            match kind {
                Some("apiKey") => "api_key",
                Some("chatgpt") => "custom",
                _ => "unknown",
            },
        ));
    }
    let payload = client
        .request("account/rateLimits/read", json!({}))
        .await
        .ok()?
        .value;
    if epoch != client.account_epoch() {
        return Some(unavailable("codex", "account_changed", "unknown"));
    }
    Some(snapshot(
        &payload,
        &super::session_creation::timestamp().ok()?,
    ))
}
async fn read(s: &ServiceState, raw: &str) -> agentsdock_sessions::registry::Result<Value> {
    let query = form_urlencoded::parse(raw.as_bytes()).collect::<BTreeMap<_, _>>();
    let backend = query
        .get("backend")
        .ok_or_else(|| error(422, "Missing backend"))?
        .as_ref();
    let rows = s.sessions.snapshot().await?;
    let session = query
        .get("session_id")
        .filter(|v| !v.is_empty())
        .map(|id| {
            rows.records
                .get(id.as_ref())
                .ok_or_else(|| error(404, "session not found"))
        })
        .transpose()?;
    if !matches!(backend, "codex" | "claude") {
        return Ok(unavailable(backend, "unsupported_provider", "unknown"));
    }
    if session.is_some_and(|row| row["backend"] != backend) {
        return Ok(unavailable(backend, "selection_changed", "unknown"));
    }
    if backend == "claude" {
        return Ok(unavailable(backend, "not_reported", "unknown"));
    }
    if session
        .and_then(|r| r["codex_provider"].as_str())
        .or_else(|| query.get("codex_provider").map(|v| v.as_ref()))
        == Some("custom")
    {
        return Ok(unavailable(backend, "custom_endpoint", "custom"));
    }
    if session.is_none()
        && let Some(_permit) = super::catalog::permit()
        && let Some(service) = &s.codex_connections
        && let Ok(client) = service.account_client().await
    {
        let result = account(&client).await;
        client.close().await;
        return Ok(
            result.unwrap_or_else(|| unavailable(backend, "temporarily_unavailable", "unknown"))
        );
    }
    let candidate = session.or_else(|| {
        rows.records.values().find(|r| {
            r["backend"] == "codex" && r["codex_provider"] == "default" && r["archived"] != true
        })
    });
    if let Some(id) = candidate.and_then(|r| r["id"].as_str())
        && let Some(receipts) = &s.turn_receipts
    {
        let _guard = receipts.lifecycle(id).await?;
        let row = super::codex_controls::session(s, id).await?;
        if row["backend"] != "codex" || row["codex_provider"] != "default" {
            return Ok(unavailable(backend, "selection_changed", "unknown"));
        }
        if let Some(v) = observe(s, id).await {
            return Ok(v);
        }
    }
    Ok(unavailable(backend, "temporarily_unavailable", "unknown"))
}
pub async fn get(State(s): State<Arc<ServiceState>>, RawQuery(raw): RawQuery) -> Response {
    let mut res = response(read(&s, raw.as_deref().unwrap_or("")).await);
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

#[test]
fn quotas_are_allowlisted_and_missing_values_stay_missing() {
    let raw = json!({"accountId":"private","rateLimits":{"primary":{"usedPercent":100}},
        "rateLimitsByLimitId":{"codex":{"primary":{"usedPercent":0,"windowDurationMins":0},"secondary":{"usedPercent":false},
        "credits":{"balance":"private","hasCredits":true,"unlimited":false}},"other":{"secondary":{"usedPercent":1.5}}}});
    let out = snapshot(&raw, "date");
    assert_eq!(out["windows"].as_array().unwrap().len(), 2);
    assert_eq!(out["windows"][0]["used_percent"], 0);
    assert!(out["windows"][0]["window_minutes"].is_null());
    assert!(!out.to_string().contains("private"));
    assert_eq!(snapshot(&json!({}), "date")["reason"], "not_reported");
}
