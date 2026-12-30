//! Only index public timeline fields. Never search raw provider logs or side chats.
use super::{ServiceState, native_turn_events};
use agentsdock_sessions::{application_events, scalar::truth};
use agentsdock_storage::private_directory::Directory;
use axum::{
    Json, Router,
    extract::{Path, RawQuery, State},
    http::StatusCode,
    routing::get,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};
type Failure = (StatusCode, Json<Value>);
type Result<T> = std::result::Result<T, Failure>;
static SEARCHES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/chats/search", get(chats))
        .route("/api/search", get(global))
        .route("/api/sessions/{id}/search", get(session))
        .route("/api/sessions/{id}/timeline-event/{event}", get(anchor))
}
fn unavailable<T>(_: T) -> Failure {
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({"detail":"Timeline search unavailable"})),
    )
}
fn bad() -> Failure {
    (
        StatusCode::UNPROCESSABLE_ENTITY,
        Json(json!({"detail":"Invalid search parameters"})),
    )
}
fn missing() -> Failure {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"detail":"Session not found"})),
    )
}
struct Query {
    q: String,
    limit: usize,
    exclude: Option<String>,
}
impl Query {
    fn parse(raw: Option<String>, titles: bool) -> Result<Self> {
        let mut values: HashMap<String, String> =
            form_urlencoded::parse(raw.as_deref().unwrap_or_default().as_bytes())
                .into_owned()
                .collect();
        let q = values.remove("q").unwrap_or_default();
        let count = q.chars().count();
        let exclude = values.remove("exclude_session_id");
        if titles && (count > 240 || exclude.as_ref().is_some_and(|v| v.chars().count() > 128))
            || !titles && !(2..=500).contains(&count)
            || q.contains('\0')
        {
            return Err(bad());
        }
        let limit = values
            .get("limit")
            .map_or(Ok(if titles { 20 } else { 40 }), |v| {
                v.parse::<usize>()
                    .ok()
                    .filter(|v| (1..=100).contains(v))
                    .ok_or_else(bad)
            })?;
        Ok(Self { q, limit, exclude })
    }
}
fn active(row: &Value) -> bool {
    !truth(&row["archived"]) && !truth(&row["_fork_initializing"])
}
pub(super) fn identity(state: &ServiceState) -> Result<String> {
    let root = Directory::open(&state.state_directory, true).map_err(unavailable)?;
    let name = "server-identity";
    if root.read(name, 256).map_err(unavailable)?.is_none() {
        let machine = ["/etc/machine-id", "/var/lib/dbus/machine-id"]
            .into_iter()
            .filter(|_| cfg!(unix))
            .find_map(|p| {
                std::fs::read_to_string(p)
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .or_else(|| std::env::var("COMPUTERNAME").ok())
            .or_else(|| std::env::var("HOSTNAME").ok())
            .ok_or_else(|| unavailable(()))?;
        let path = crate::session_creation::session_path(
            state.state_directory.canonicalize().map_err(unavailable)?,
        );
        let hash = format!(
            "{:x}",
            Sha256::digest(format!("{}|{}", machine.trim(), path.display()))
        );
        // Another simultaneous first request may already have published the identity.
        let _ = root.write(name, format!("{}\n", &hash[..24]).as_bytes(), None, 256);
    }
    let bytes = root
        .read(name, 256)
        .map_err(unavailable)?
        .ok_or_else(|| unavailable(()))?;
    let id = std::str::from_utf8(&bytes).map_err(unavailable)?.trim();
    if id.len() != 24
        || !id
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(unavailable(()));
    }
    Ok(id.into())
}
fn compact(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
async fn chats(State(s): State<Arc<ServiceState>>, RawQuery(raw): RawQuery) -> Result<Json<Value>> {
    let query = Query::parse(raw, true)?;
    s.ownership.validate().map_err(unavailable)?;
    let rows = s.sessions.snapshot().await.map_err(unavailable)?;
    let needle = compact(&query.q).to_lowercase();
    let mut candidates = Vec::new();
    for (id, row) in rows.records.iter() {
        if !active(row) || query.exclude.as_ref() == Some(id) {
            continue;
        }
        let title = row["title"]
            .as_str()
            .filter(|v| !v.is_empty())
            .unwrap_or("Untitled");
        let folder = row["folder"].as_str().filter(|v| !v.is_empty());
        let lower = title.to_lowercase();
        let rank = if lower.starts_with(&needle) {
            0
        } else if lower.contains(&needle) {
            1
        } else if folder.is_some_and(|f| f.to_lowercase().contains(&needle)) {
            2
        } else {
            continue;
        };
        let sort = row["sort_order"].as_f64().unwrap_or(0.);
        let backend = row["backend"].as_str().unwrap_or(&s.default_backend);
        candidates.push((
            rank,
            sort,
            lower,
            json!({"id":id,"title":title,"folder":folder,"backend":backend,
            "cross_chat_handoff_supported":false,"updated_at":row["updated_at"]}),
        ));
    }
    candidates.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| b.1.total_cmp(&a.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    let truncated = candidates.len() > query.limit;
    let chats: Vec<_> = candidates
        .into_iter()
        .take(query.limit)
        .map(|r| r.3)
        .collect();
    let server = tokio::task::spawn_blocking(move || identity(&s))
        .await
        .map_err(unavailable)??;
    Ok(Json(
        json!({"chats":chats,"query":query.q,"limit":query.limit,"truncated":truncated,"server_identity":server}),
    ))
}
pub(super) async fn events(s: &ServiceState, id: &str, row: &Value) -> Result<Vec<Value>> {
    if truth(&row["_fork_initializing"]) {
        return Ok(vec![]);
    }
    if native_turn_events::enabled(s, row) {
        return Ok(native_turn_events::snapshot(s, id, 0)
            .await
            .ok_or_else(|| unavailable(()))?
            .events);
    }
    let root = s.state_directory.clone();
    let row = row.clone();
    tokio::task::spawn_blocking(move || {
        application_events::Store::open(&root).and_then(|store| store.read(&row))
    })
    .await
    .map_err(unavailable)?
    .map_err(unavailable)
}
async fn anchor(
    State(s): State<Arc<ServiceState>>,
    Path((id, target)): Path<(String, String)>,
) -> Result<Json<Value>> {
    s.ownership.validate().map_err(unavailable)?;
    let rows = s.sessions.snapshot().await.map_err(unavailable)?;
    let row = rows.records.get(&id).ok_or_else(missing)?;
    let anchor=events(&s,&id,row).await?.into_iter().find(|e|e["id"]==target&&e["session_id"]==id&&e["seq"].as_u64().is_some_and(|n|n>0))
        .map(|e|json!({"session_id":id,"event_id":target,"seq":e["seq"],"ts":e["ts"],"role":"system","snippet":""}));
    Ok(Json(json!({"event":anchor})))
}
async fn session(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>> {
    search(s, Some(id), Query::parse(raw, false)?).await
}
async fn global(
    State(s): State<Arc<ServiceState>>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>> {
    search(s, None, Query::parse(raw, false)?).await
}
fn terms(mut input: &str) -> Vec<(String, bool)> {
    let mut terms = Vec::new();
    while !input.trim_start().is_empty() {
        input = input.trim_start();
        if let Some((phrase, tail)) = input
            .strip_prefix('"')
            .and_then(|rest| rest.split_once('"'))
            && !phrase.is_empty()
        {
            terms.push((phrase.to_lowercase(), true));
            input = tail;
        } else {
            let end = input.find(char::is_whitespace).unwrap_or(input.len());
            terms.push((input[..end].to_lowercase(), false));
            input = &input[end..];
        }
    }
    terms
}
fn snippet(text: &str, words: &[(String, bool)]) -> String {
    let chars: Vec<_> = text.chars().collect();
    if chars.len() <= 260 {
        return text.into();
    }
    let low = text.to_lowercase();
    let center = words
        .iter()
        .filter_map(|(word, _)| low.find(word))
        .min()
        .map_or(0, |i| low[..i].chars().count());
    let start = center.saturating_sub(260 / 3).min(chars.len() - 260);
    let end = start + 260;
    format!(
        "{}{}{}",
        if start > 0 { "…" } else { "" },
        chars[start..end].iter().collect::<String>().trim(),
        if end < chars.len() { "…" } else { "" }
    )
}
fn searchable(event: &Value) -> Option<(&'static str, String)> {
    let (role, field) = match event["type"].as_str()? {
        "turn_started" => ("user", "prompt"),
        "assistant_text" => ("assistant", "text"),
        "turn_finished" => ("assistant", "result_text"),
        "reasoning_summary" => ("trace", "text"),
        "error" => ("error", "message"),
        "file_uploaded" => return Some(("file", compact(event["file"]["filename"].as_str()?))),
        _ => return None,
    };
    Some((role, compact(event[field].as_str()?)))
}
// Keep FTS scratch state private to this query and bounded to a single chat.
// Only published events are visible, including those committed since startup.
fn matches(
    events: Vec<Value>,
    id: &str,
    query: &Query,
    global: bool,
) -> rusqlite::Result<Vec<Value>> {
    let words = terms(&query.q);
    if words.is_empty() {
        return Ok(vec![]);
    }
    let expression = words
        .iter()
        .map(|(word, phrase)| {
            format!(
                "\"{}\"{}",
                word.replace('"', "\"\""),
                if *phrase { "" } else { "*" }
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    let mut db = Connection::open_in_memory()?;
    db.execute_batch("CREATE VIRTUAL TABLE timeline USING fts5(text,event_id UNINDEXED,seq UNINDEXED,ts UNINDEXED,role UNINDEXED,tokenize='unicode61 remove_diacritics 2')")?;
    let tx = db.transaction()?;
    {
        let mut insert = tx.prepare("INSERT INTO timeline VALUES(?,?,?,?,?)")?;
        let revisions: std::collections::HashMap<_, _> = events
            .iter()
            .filter(|e| e["type"] == "prompt_revised" && e["session_id"] == id)
            .filter_map(|e| {
                Some((
                    e["replaces_prompt_event_id"].as_str()?,
                    e["prompt"].as_str()?,
                ))
            })
            .collect();
        for event in &events {
            if event["session_id"] != id {
                continue;
            }
            if let Some((role, text)) = searchable(event) {
                let text = if event["type"] == "turn_started" {
                    revisions
                        .get(event["id"].as_str().unwrap_or_default())
                        .copied()
                        .unwrap_or(&text)
                } else {
                    &text
                };
                if text.is_empty() {
                    continue;
                }
                insert.execute(params![
                    text,
                    event["id"].as_str().unwrap_or_default(),
                    event["seq"].as_i64().unwrap_or_default(),
                    event["ts"].as_str().unwrap_or_default(),
                    role
                ])?;
            }
        }
    }
    tx.commit()?;
    let sql = if global {
        "SELECT event_id,seq,ts,role,text,count(*) OVER() FROM timeline WHERE timeline MATCH ? ORDER BY ts DESC,seq DESC LIMIT 1"
    } else {
        "SELECT event_id,seq,ts,role,text,0 FROM timeline WHERE timeline MATCH ? ORDER BY seq DESC LIMIT ?"
    };
    let mut stmt = db.prepare(sql)?;
    let mut parameters = vec![expression];
    if !global {
        parameters.push(query.limit.to_string());
    }
    stmt.query_map(rusqlite::params_from_iter(parameters),|r|{
        let mut result=json!({"session_id":id,"event_id":r.get::<_,String>(0)?,"seq":r.get::<_,i64>(1)?,"ts":r.get::<_,String>(2)?,"role":r.get::<_,String>(3)?,"snippet":snippet(&r.get::<_,String>(4)?,&words)});
        if global{result["match_count"]=json!(r.get::<_,i64>(5)?);}
        Ok(result)
    })?.collect()
}
async fn search(s: Arc<ServiceState>, target: Option<String>, query: Query) -> Result<Json<Value>> {
    let _permit = SEARCHES.try_acquire().map_err(unavailable)?;
    s.ownership.validate().map_err(unavailable)?;
    let rows = s.sessions.snapshot().await.map_err(unavailable)?;
    if target
        .as_ref()
        .is_some_and(|id| !rows.records.contains_key(id))
    {
        return Err(missing());
    }
    let global = target.is_none();
    let query = Arc::new(query);
    let mut results = vec![];
    for (id, row) in rows.records.iter() {
        if target.as_ref().is_some_and(|t| t != id) || global && !active(row) {
            continue;
        }
        let published = events(&s, id, row).await?;
        let q = query.clone();
        let id = id.to_owned();
        results.extend(
            tokio::task::spawn_blocking(move || matches(published, &id, &q, global))
                .await
                .map_err(unavailable)?
                .map_err(unavailable)?,
        );
    }
    let mut reply = json!({"query":query.q});
    if let Some(id) = target {
        reply["session_id"] = json!(id)
    } else {
        let current = s.sessions.snapshot().await.map_err(unavailable)?;
        results.retain(|v| {
            v["session_id"]
                .as_str()
                .and_then(|id| current.records.get(id))
                .is_some_and(|r| active(r))
        });
        results.sort_by_cached_key(|v| {
            std::cmp::Reverse((
                v["ts"].as_str().unwrap_or_default().to_owned(),
                v["seq"].as_u64(),
            ))
        });
        results.truncate(query.limit);
    }
    reply["results"] = json!(results);
    Ok(Json(reply))
}
#[test]
fn search_phrases_prefixes_and_private_fields() {
    let query = Query {
        q: "\"hello world\" caf".into(),
        limit: 10,
        exclude: None,
    };
    let events = vec![
        json!({"type":"turn_started","id":"a","seq":1,"session_id":"s","prompt":"Hello WORLD café"}),
        json!({"type":"turn_started","id":"b","seq":2,"session_id":"s","prompt":"hello other world café"}),
        json!({"type":"reasoning_text","id":"hidden","seq":3,"session_id":"s","text":"hello world café"}),
        json!({"type":"assistant_text","id":"c","seq":4,"session_id":"other","text":"hello world café"}),
    ];
    let rows = matches(events, "s", &query, true).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["event_id"], "a");
    assert_eq!(rows[0]["match_count"], 1);
}
