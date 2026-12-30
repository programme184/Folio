//! The provider transport and live turn are both mandatory. Desktop credentials
//! cannot be exchanged for a provider scope.
use super::{
    ServiceState, alerts,
    inbox::mcp::{self, Scope},
    jobs,
    session_metadata::{error, response},
};
use agentsdock_sessions::registry::{Error, Result};
use axum::{
    Router,
    body::Bytes,
    extract::State,
    http::{HeaderMap, Method, Uri},
    response::Response,
    routing::{get, patch, post},
};
use serde_json::{Value, json};
use std::sync::Arc;
fn invalid() -> Error {
    error(422, "Invalid provider tool request")
}
pub(crate) async fn helper(
    s: Arc<ServiceState>,
    owner: Scope,
    r: &Value,
    args: &[&str],
) -> Result<Value> {
    let stdin = r["stdin"].as_str().unwrap_or("");
    match r["helper"].as_str() {
        Some("publish") if args.is_empty() => {
            crate::workspace::files::artifacts::publish(
                s,
                owner,
                serde_json::from_str(stdin).map_err(|_| invalid())?,
            )
            .await
        }
        Some("notify") => {
            let opts = mcp::options(
                args,
                &["--level", "--message", "--message-stdin", "--request-id"],
            )?;
            let text = match (
                opts.get("--message"),
                opts.contains_key("--message-stdin"),
                stdin,
            ) {
                (Some(text), false, "") => *text,
                (None, true, text) => text,
                _ => return Err(invalid()),
            };
            let body = json!({"level":opts.get("--level").unwrap_or(&"normal"),"request_id":opts.get("--request-id"),"message":text});
            alerts::notify(&s, &owner, &body, false).await
        }
        Some("jobs") => {
            let (method, key, body, q) = match args {
                ["list"] if stdin.is_empty() => ("GET", None, Value::Null, String::new()),
                ["runs", jid, rest @ ..] if stdin.is_empty() => {
                    let opts =
                        mcp::options(rest, &["--limit", "--before-seq", "--timeline-group-id"])?;
                    let mut q = form_urlencoded::Serializer::new(String::new());
                    for (k, v) in opts {
                        q.append_pair(&k[2..].replace('-', "_"), v);
                    }
                    ("GET", Some(*jid), Value::Null, q.finish())
                }
                ["create"] => (
                    "POST",
                    None,
                    serde_json::from_str(stdin).map_err(|_| invalid())?,
                    String::new(),
                ),
                ["update", jid] => (
                    "PATCH",
                    Some(*jid),
                    serde_json::from_str(stdin).map_err(|_| invalid())?,
                    String::new(),
                ),
                ["delete", jid] if stdin.is_empty() => {
                    ("DELETE", Some(*jid), Value::Null, String::new())
                }
                _ => return Err(invalid()),
            };
            jobs::provider(s, owner, method, key.map(String::from), body, &q).await
        }
        _ => Err(invalid()),
    }
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    let router = Router::new();
    #[cfg(feature = "team-member")]
    let router = router
        .route("/api/agent/team/mentions", get(endpoint))
        .route("/api/agent/team/messages", get(endpoint))
        .route("/api/agent/team/messages/{message_id}", get(endpoint))
        .route("/api/agent/team/skills", get(endpoint))
        .route("/api/agent/team/skills/{slug}", get(endpoint))
        .route("/api/agent/team/routes", get(endpoint))
        .route("/api/agent/team/routes/{route_id}", post(endpoint))
        .route("/api/agent/team-mail/routes", get(endpoint))
        .route("/api/agent/team-mail/routes/{route_id}", post(endpoint));
    router
        .route("/api/agent/sessions/{id}/notifications", post(endpoint))
        .route("/api/agent/sessions/{id}/artifacts", post(endpoint))
        .route("/api/agent/sessions/{id}/emergency-alerts", post(endpoint))
        .route(
            "/api/agent/sessions/{id}/jobs",
            get(endpoint).post(endpoint),
        )
        .route(
            "/api/agent/sessions/{id}/jobs/{jid}",
            patch(endpoint).delete(endpoint),
        )
        .route("/api/agent/sessions/{id}/jobs/{jid}/runs", get(endpoint))
        .route("/api/agent/chats", post(endpoint))
        .route(
            "/api/agent/cross-chat/exchanges/{exchange_id}/legs/{leg}/live-response",
            get(endpoint),
        )
        .route(
            "/api/agent/cross-chat/exchanges/{exchange_id}/responses",
            post(endpoint),
        )
        .route("/api/agent/cross-chat/handoffs", post(endpoint))
        .route(
            "/api/cross-chat/exchanges/{exchange_id}/responses",
            post(endpoint),
        )
        .route("/api/cross-chat/handoffs", post(endpoint))
        .route("/api/agent/cross-chat/routes", get(endpoint))
        .route("/api/agent/cross-chat/inbox", get(endpoint))
        .route("/api/agent/cross-chat/inbox/read", post(endpoint))
        .route(
            "/api/agent/cross-chat/routes/{route}/handoffs",
            post(endpoint),
        )
}
async fn endpoint(
    State(s): State<Arc<ServiceState>>,
    m: Method,
    h: HeaderMap,
    u: Uri,
    b: Bytes,
) -> Response {
    let owner = match Scope::transport(&s, &h, &u) {
        Ok(o) => o,
        Err(e) => return response(Err(e)),
    };
    response(
        tokio::spawn(dispatch(s, owner, m, u, b))
            .await
            .unwrap_or_else(|_| Err(error(503, "Provider tool unavailable"))),
    )
}
async fn dispatch(
    s: Arc<ServiceState>,
    owner: Scope,
    m: Method,
    u: Uri,
    b: Bytes,
) -> Result<Value> {
    if b.len() > 512 * 1024 || (!b.is_empty() && (m == Method::GET || m == Method::DELETE)) {
        return Err(invalid());
    }
    let v: Value = if b.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&b).map_err(|_| invalid())?
    };
    let path = u
        .path()
        .strip_prefix("/api/agent/")
        .or_else(|| u.path().strip_prefix("/api/"))
        .ok_or_else(invalid)?
        .split('/')
        .collect::<Vec<_>>();
    let q = u.query().unwrap_or("");
    let mut args = Vec::<String>::new();
    let mut input = Value::Null;
    match path.as_slice() {
        #[cfg(feature = "team-member")]
        ["team" | "team-mail", ..] => {
            return crate::team_network::member::provider::dispatch(s, owner, &path, q, v).await;
        }
        ["sessions", id, tail @ ..] if *id == owner.id => {
            return match tail {
                ["notifications"] | ["emergency-alerts"] => {
                    alerts::notify(&s, &owner, &v, tail[0] == "emergency-alerts").await
                }
                ["artifacts"] => crate::workspace::files::artifacts::publish(s, owner, v).await,
                ["jobs", rest @ ..] => {
                    jobs::provider(
                        s,
                        owner,
                        m.as_str(),
                        rest.first().map(|k| k.to_string()),
                        v,
                        q,
                    )
                    .await
                }
                _ => Err(invalid()),
            };
        }
        ["chats"] => return crate::session_creation::from_agent(s, owner, v).await,
        ["cross-chat", "handoffs"] => {
            return crate::inbox::exchange::submit(s, owner, None, v).await;
        }
        ["cross-chat", "exchanges", eid, "responses"] => {
            return crate::inbox::exchange::submit(s, owner, Some(eid), v).await;
        }
        ["cross-chat", "exchanges", eid, "legs", leg, "live-response"] => {
            return crate::inbox::exchange::poll(s, owner, eid, leg, q).await;
        }
        ["cross-chat", "routes"] => args.push("list".into()),
        ["cross-chat", "inbox"] => {
            args.push("inbox".into());
            for (k, v) in form_urlencoded::parse(q.as_bytes()) {
                if k != "cursor" {
                    return Err(invalid());
                }
                args.extend(["--cursor".into(), v.into_owned()])
            }
        }
        ["cross-chat", "inbox", "read"] => {
            args.push("read".into());
            for (k, opt) in [
                ("source_session_id", "--sender"),
                ("request_id", "--request-id"),
                ("after_seq", "--cursor"),
                ("limit", "--limit"),
            ] {
                if let Some(field) = v.get(k) {
                    args.extend([
                        opt.into(),
                        match field {
                            Value::String(t) => t.clone(),
                            Value::Number(n) => n.to_string(),
                            _ => return Err(invalid()),
                        },
                    ])
                }
            }
        }
        ["cross-chat", "routes", route, "handoffs"] => {
            if v["mode"] != "async_route_v1"
                || v["wait_for_response"] == true
                || !v["response_timeout_seconds"].is_null()
                || v["artifact_grants"]
                    .as_array()
                    .is_some_and(|a| !a.is_empty())
                || (!v["action"].is_null()
                    && !matches!(v["action"].as_str(), Some("instruction" | "request_reply")))
            {
                return Err(invalid());
            }
            args.extend([
                if v["action"] == "request_reply" {
                    "ask".into()
                } else {
                    "send".into()
                },
                "--route".into(),
                route.to_string(),
                "--idempotency-key".into(),
                v["idempotency_key"]
                    .as_str()
                    .ok_or_else(invalid)?
                    .to_owned(),
                "--message-stdin".into(),
            ]);
            if let Some(t) = v["reply_to_message_id"].as_str() {
                args.extend(["--reply-to".into(), t.to_owned()])
            }
            input = v["body"].clone();
        }
        _ => return Err(error(403, "Invalid session scope")),
    }
    mcp::handle(
        s,
        owner,
        json!({"helper":"chats","arguments":args,"stdin":input}),
    )
    .await
}
