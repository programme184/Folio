//! Synchronized Codex side conversations. The receipt and running exchange
//! commit together before detached work starts, even if the HTTP peer leaves.
use super::ServiceState;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::{delete, get},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;
pub(crate) mod provider;
mod questions;
pub use questions::Questions;
type Error = (StatusCode, Json<Value>);
type Result<T> = std::result::Result<T, Error>;
fn err(status: u16, message: &str) -> Error {
    (
        StatusCode::from_u16(status).unwrap(),
        Json(json!({"detail":message})),
    )
}
fn storage<T>(_: T) -> Error {
    err(503, "Side chat storage unavailable")
}
fn invalid() -> Error {
    err(400, "Invalid side question request")
}
fn stale() -> Error {
    err(409, "Side chat changed; refresh before sending")
}
fn identifier(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}
fn uid() -> String {
    uuid::Uuid::new_v4().simple().to_string()
}
fn now() -> Result<String> {
    super::session_creation::timestamp().map_err(storage)
}
fn digest(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
#[derive(Default)]
pub struct Store(Mutex<Inner>);
impl Store {
    pub(crate) fn active(&self, id: &str) -> bool {
        self.0.lock().map_or(true, |s| s.active.contains_key(id))
    }
}
#[derive(Default)]
struct Inner {
    db: Option<Connection>,
    active: HashMap<String, (String, CancellationToken)>,
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .merge(questions::routes())
        .route("/api/sessions/{id}/side-chat", get(read).post(submit))
        .route(
            "/api/sessions/{id}/side-chat/requests/{request}",
            delete(cancel),
        )
        .route("/api/sessions/{id}/side-chat/{chat}", delete(clear))
        .layer(DefaultBodyLimit::max(512 * 1024))
}
fn open(state: &ServiceState) -> Result<Connection> {
    let path = state.state_directory.join("side_chats.sqlite3");
    let mut db = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | rusqlite::OpenFlags::SQLITE_OPEN_CREATE
            | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(storage)?;
    let tx = db.transaction().map_err(storage)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS chats (owner TEXT, session TEXT, document TEXT NOT NULL, PRIMARY KEY(owner,session));
    CREATE TABLE IF NOT EXISTS receipts (owner TEXT,session TEXT,request TEXT,side_chat TEXT NOT NULL,question TEXT NOT NULL,PRIMARY KEY(owner,session,request));
    CREATE TABLE IF NOT EXISTS provider_threads (thread TEXT PRIMARY KEY);").map_err(storage)?;
    let version: i64 = tx
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(storage)?;
    if version == 0 {
        let mut stmt = tx
            .prepare("SELECT rowid,question FROM receipts")
            .map_err(storage)?;
        let old = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(storage)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(storage)?;
        for (rowid, text) in old {
            tx.execute(
                "UPDATE receipts SET question=? WHERE rowid=?",
                params![digest(&text), rowid],
            )
            .map_err(storage)?;
        }
        tx.execute_batch("PRAGMA user_version=1").map_err(storage)?;
    } else if version != 1 {
        return Err(storage(()));
    }
    tx.commit().map_err(storage)?;
    Ok(db)
}
enum Action {
    Read,
    Submit(Value),
    Cancel(String),
    Clear(String),
    Thread(String, String, String),
    Progress(String, Value),
    Finish(String, String, Option<String>),
}
async fn apply(state: Arc<ServiceState>, id: String, action: Action) -> Result<Json<Value>> {
    if !state.native_desktop_preview {
        return Err(err(503, "Side chat preview unavailable"));
    }
    if !identifier(&id) {
        return Err(invalid());
    }
    let gate = state
        .turn_receipts
        .as_ref()
        .ok_or_else(|| storage(()))?
        .lifecycle(&id)
        .await
        .map_err(storage)?;
    let rows = state.sessions.snapshot().await.map_err(storage)?;
    let row = rows
        .records
        .get(&id)
        .ok_or_else(|| err(404, "Chat not found"))?
        .clone();
    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let _gate = gate;
        transaction(state, id, action, &row, handle)
    })
    .await
    .map_err(storage)?
}
fn transaction(
    state: Arc<ServiceState>,
    id: String,
    action: Action,
    row: &Value,
    handle: tokio::runtime::Handle,
) -> Result<Json<Value>> {
    state.ownership.validate().map_err(storage)?;
    let mut locked = state.side_chats.0.lock().map_err(storage)?;
    let Inner { db, active } = &mut *locked;
    if db.is_none() {
        *db = Some(open(&state)?);
    }
    let tx = db.as_mut().unwrap().transaction().map_err(storage)?;
    let owner = digest(&state.token);
    let raw: Option<String> = tx
        .query_row(
            "SELECT document FROM chats WHERE owner=? AND session=?",
            params![owner, id],
            |r| r.get(0),
        )
        .optional()
        .map_err(storage)?;
    let mut doc: Value = match raw.as_ref() {
        Some(text) => serde_json::from_str(text).map_err(storage)?,
        None => {
            json!({"session_id":id,"side_chat_id":uid(),"revision":0,"exchanges":[],"last_request_id":null,"_provider_state":null})
        }
    };
    let chat = doc["side_chat_id"]
        .as_str()
        .ok_or_else(|| storage(()))?
        .to_owned();
    let rev = doc["revision"].as_u64().ok_or_else(|| storage(()))?;
    let mut changed = false;
    let mut start = None;
    let mut stop = false;
    let mut finished = false;
    let running = doc["exchanges"]
        .as_array()
        .ok_or_else(|| storage(()))?
        .iter()
        .position(|x| x["status"] == "running");
    if let Some(i) = running.filter(|_| !active.contains_key(&id)) {
        complete(&mut doc, i, "interrupted", None)?;
        changed = true;
    }
    match action {
        Action::Read => (),
        Action::Submit(body) => {
            let req = body["request_id"].as_str().ok_or_else(invalid)?;
            let hash = validate(&body)?;
            if body["side_chat_id"] != chat {
                return Err(stale());
            }
            let previous: Option<(String,String)> = tx.query_row(
                "SELECT side_chat,question FROM receipts WHERE owner=? AND session=? AND request=?",
                params![owner,id,req],|r|Ok((r.get(0)?,r.get(1)?))
            ).optional().map_err(storage)?;
            if let Some((old, question)) = previous {
                if old != chat || question != hash {
                    return Err(stale());
                }
            } else {
                if active.contains_key(&id) || doc["last_request_id"] != body["after_request_id"] {
                    return Err(stale());
                }
                if row["backend"] != "codex"
                    || agentsdock_sessions::scalar::truth(&row["archived"])
                    || state.codex_manager.is_none()
                {
                    return Err(err(409, "Side chat requires an active Codex session"));
                }
                let parent =
                    agentsdock_sessions::provider_settings::restoration_parent(row, "codex")
                        .ok_or_else(|| err(409, "Start the main conversation first"))?;
                if let Some(saved) = doc["_provider_state"]["codex"]["thread_id"].as_str() {
                    let known: bool = tx
                        .query_row(
                            "SELECT EXISTS(SELECT 1 FROM provider_threads WHERE thread=?)",
                            [saved],
                            |r| r.get(0),
                        )
                        .map_err(storage)?;
                    if !known || saved == parent {
                        return Err(stale());
                    }
                }
                tx.execute(
                    "INSERT INTO receipts VALUES(?,?,?,?,?)",
                    params![owner, id, req, chat, hash],
                )
                .map_err(storage)?;
                let time = now()?;
                let mut exchange = json!({"backend":"codex","request_id":req,"question":body["question"],"status":"running","created_at":time,"updated_at":time});
                for k in ["model", "effort"] {
                    if let Some(v) = body.get(k) {
                        exchange["runtime_settings"][k] = v.clone();
                    }
                }
                doc["exchanges"].as_array_mut().unwrap().push(exchange);
                start = Some((parent, body));
                changed = true;
            }
        }
        Action::Cancel(req) => {
            if !identifier(&req) {
                return Err(invalid());
            }
            tx.execute(
                "INSERT OR IGNORE INTO receipts VALUES(?,?,?,?,?)",
                params![owner, id, req, chat, digest("")],
            )
            .map_err(storage)?;
            if let Some(i) = running.filter(|i| {
                doc["exchanges"][*i]["request_id"] == req
                    && doc["exchanges"][*i]["status"] == "running"
            }) {
                complete(&mut doc, i, "cancelled", None)?;
                stop = true;
                changed = true;
            }
        }
        Action::Clear(target) => {
            if !identifier(&target) {
                return Err(invalid());
            }
            if target == chat {
                doc["side_chat_id"] = json!(uid());
                doc["exchanges"] = json!([]);
                doc["last_request_id"] = Value::Null;
                doc["_provider_state"] = Value::Null;
                stop = true;
                changed = true;
            }
        }
        Action::Thread(req, parent, thread) => {
            tx.execute(
                "INSERT OR IGNORE INTO provider_threads VALUES(?)",
                [&thread],
            )
            .map_err(storage)?;
            if running.is_some_and(|i| doc["exchanges"][i]["request_id"] == req) {
                doc["_provider_state"] =
                    json!({"codex":{"thread_id":thread,"parent_thread_id":parent}});
                changed = true;
            }
        }
        Action::Progress(req, activity) => {
            if let Some(i) = running.filter(|i| doc["exchanges"][*i]["request_id"] == req) {
                doc["exchanges"][i]["activity"] = activity;
                doc["exchanges"][i]["updated_at"] = json!(now()?);
                changed = true;
            }
        }
        Action::Finish(req, status, answer) => {
            finished = active.get(&id).is_some_and(|(r, _)| *r == req);
            if let Some(i) =
                running.filter(|i| finished && doc["exchanges"][*i]["request_id"] == req)
            {
                complete(&mut doc, i, &status, answer)?;
                changed = true;
            }
        }
    }
    if changed {
        doc["revision"] = json!(rev.saturating_add(1));
    }
    if raw.is_none() || changed {
        tx.execute(
            "INSERT OR REPLACE INTO chats VALUES(?,?,?)",
            params![owner, id, doc.to_string()],
        )
        .map_err(storage)?;
    }
    tx.commit().map_err(storage)?;
    if stop && let Some((_, token)) = active.get(&id) {
        token.cancel();
    }
    if finished {
        active.remove(&id);
    }
    if let Some((parent, body)) = start {
        let token = CancellationToken::new();
        active.insert(
            id.clone(),
            (body["request_id"].as_str().unwrap().into(), token.clone()),
        );
        handle.spawn(provider::run(
            state.clone(),
            id.clone(),
            parent,
            row.clone(),
            doc.clone(),
            body,
            token,
        ));
    }
    if changed {
        state.events.publish(
            json!({"type":"side_chat_updated","session_id":id,"revision":doc["revision"]}),
        );
    }
    doc.as_object_mut()
        .ok_or_else(|| storage(()))?
        .retain(|k, _| !k.starts_with('_'));
    for k in ["model", "effort"] {
        if doc.get(k).is_none() && row[k].is_string() {
            doc[k] = row[k].clone();
        }
    }
    Ok(Json(doc))
}
fn complete(doc: &mut Value, i: usize, status: &str, answer: Option<String>) -> Result<()> {
    let item = &mut doc["exchanges"][i];
    item["status"] = json!(status);
    item["updated_at"] = json!(now()?);
    if let Some(text) = answer {
        item["answer"] = json!(text);
    }
    if status == "failed" {
        item["error"] = json!("Side chat provider failed");
    }
    if let Some(activity) = item["activity"].as_array_mut() {
        for part in activity {
            part["status"] = json!("completed");
        }
    }
    let req = item["request_id"].clone();
    let settings = item["runtime_settings"].clone();
    doc["last_request_id"] = req;
    if status == "completed" {
        for k in ["model", "effort"] {
            if settings[k].is_string() {
                doc[k] = settings[k].clone();
                doc["exchanges"][i][k] = settings[k].clone();
            }
        }
    }
    Ok(())
}
fn validate(body: &Value) -> Result<String> {
    let obj = body.as_object().ok_or_else(invalid)?;
    if obj.keys().any(|k| {
        !matches!(
            k.as_str(),
            "request_id" | "question" | "side_chat_id" | "after_request_id" | "model" | "effort"
        )
    }) {
        return Err(invalid());
    }
    for k in ["request_id", "side_chat_id", "after_request_id"] {
        if k == "after_request_id" && body[k].is_null() {
            continue;
        }
        if !body[k].as_str().is_some_and(identifier) {
            return Err(invalid());
        }
    }
    let question = body["question"]
        .as_str()
        .filter(|q| !q.trim().is_empty())
        .ok_or_else(invalid)?;
    let mut settings = vec![];
    for k in ["effort", "model"] {
        if let Some(v) = body.get(k) {
            let s = v.as_str().ok_or_else(invalid)?;
            if s.chars().count() > 256
                || s.chars().any(|c| c < ' ')
                || s.trim() != s
                || (k == "model" && s.is_empty())
                || (k == "effort"
                    && !matches!(
                        s,
                        "" | "none"
                            | "minimal"
                            | "low"
                            | "medium"
                            | "high"
                            | "xhigh"
                            | "max"
                            | "ultra"
                    ))
            {
                return Err(invalid());
            }
            settings.push(format!("{}: {}", json!(k), v));
        }
    }
    if settings.is_empty() {
        return Ok(digest(question));
    }
    Ok(digest(&format!(
        "[{}, {{{}}}]",
        json!(question),
        settings.join(", ")
    )))
}
async fn read(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Result<Json<Value>> {
    apply(s, id, Action::Read).await
}
async fn submit(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Result<(StatusCode, Json<Value>)> {
    Ok((
        StatusCode::ACCEPTED,
        apply(s, id, Action::Submit(body)).await?,
    ))
}
async fn cancel(
    State(s): State<Arc<ServiceState>>,
    Path((id, req)): Path<(String, String)>,
) -> Result<Json<Value>> {
    apply(s, id, Action::Cancel(req)).await
}
async fn clear(
    State(s): State<Arc<ServiceState>>,
    Path((id, chat)): Path<(String, String)>,
) -> Result<Json<Value>> {
    apply(s, id, Action::Clear(chat)).await
}
#[test]
fn receipt_uses_python_json_order_and_spaces() {
    let mut body = json!({"request_id":"r","side_chat_id":"s","question":"问题"});
    assert_eq!(validate(&body).unwrap(), digest("问题"));
    body["model"] = json!("example");
    body["effort"] = json!("medium");
    assert_eq!(
        validate(&body).unwrap(),
        digest(r#"["问题", {"effort": "medium", "model": "example"}]"#)
    );
    body["effort"] = json!("unknown");
    assert!(validate(&body).is_err());
}
