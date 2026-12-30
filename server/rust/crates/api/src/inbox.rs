//! Desktop inbox reads never consume provider unread receipts.
pub(crate) mod cancellation;
pub(crate) mod deletion;
pub(crate) mod exchange;
pub(crate) mod handoff;
pub(crate) mod mcp;
pub(crate) mod policy;
pub(crate) mod references;
pub(crate) mod team_mail;
pub(crate) mod wake;
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use agentsdock_mailbox::Mailbox;
use agentsdock_sessions::{
    deletion::routes,
    registry::{Error, Records},
    scalar::truth,
};
use axum::{
    extract::{Path, RawQuery, State},
    response::Response,
};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashMap, sync::Arc};
type Result<T> = std::result::Result<T, Error>;
fn unavailable<T>(_: T) -> Error {
    error(503, "Mailbox storage unavailable")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn authorization_requires_both_members_and_no_pending_grant() {
        let grant = |peer: &str, a: &str, b: &str| {
            json!({"backend":"codex","provider_cross_chat_routes":[{
            "route_id":format!("route_{}",a.repeat(32)),"paired_route_id":format!("route_{}",b.repeat(32)),
            "target_session_id":peer,"revision":format!("rev_{}","f".repeat(32)),
            "pair_id":format!("pair_{}","0".repeat(32)),"alias":"peer","actions":["instruction"]}]})
        };
        let mut rows = Records::new();
        rows.insert("me".into(), Arc::new(grant("other", "a", "b")));
        rows.insert("other".into(), Arc::new(grant("me", "b", "c")));
        assert!(peers(&rows, "me").is_empty());
        rows.insert("other".into(), Arc::new(grant("me", "b", "a")));
        assert_eq!(peers(&rows, "me").len(), 1);
        Arc::make_mut(rows.get_mut("other").unwrap())["_pending_provider_cross_chat_route_grant"] =
            json!({});
        assert!(peers(&rows, "me").is_empty());
        assert_eq!(title(&json!({"title":" a\u{202e}b\n  c"})), "a b c");
    }
}
fn title(row: &Value) -> String {
    let clean = row["title"]
        .as_str()
        .unwrap_or("")
        .chars()
        .take(640)
        .map(|c| {
            use unicode_general_category::{GeneralCategory::*, get_general_category};
            if matches!(
                get_general_category(c),
                Control
                    | Format
                    | PrivateUse
                    | Surrogate
                    | Unassigned
                    | LineSeparator
                    | ParagraphSeparator
            ) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>();
    let label = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if label.is_empty() {
        "Untitled chat".into()
    } else {
        label.chars().take(160).collect()
    }
}

fn configured(row: &Value) -> Vec<Value> {
    if !row["_pending_provider_cross_chat_route_grant"].is_null() {
        return vec![];
    }
    routes::normalize(&row["provider_cross_chat_routes"])
}
fn grants(row: &Value) -> Vec<Value> {
    let mut grants = configured(row);
    if let Some(raw) = row.get("_revoked_provider_cross_chat_route_ids") {
        let Some(ids) = raw.as_array() else {
            return vec![];
        };
        if ids.iter().any(|v| {
            !v.as_str()
                .and_then(|s| s.strip_prefix("route_"))
                .is_some_and(|s| {
                    s.len() == 32
                        && s.bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                })
        }) {
            return vec![];
        }
        grants.retain(|r| !ids.contains(&r["route_id"]));
    }
    grants
}

fn peers(rows: &Records, id: &str) -> HashMap<String, String> {
    let mut allowed = HashMap::new();
    let Some(row) = rows.get(id).filter(|r| !truth(&r["archived"])) else {
        return allowed;
    };
    for route in grants(row) {
        let (Some(pair), Some(peer)) = (
            route["pair_id"].as_str(),
            route["target_session_id"].as_str(),
        ) else {
            continue;
        };
        let Some(other) = rows.get(peer) else {
            continue;
        };
        if peer == id
            || truth(&other["_fork_initializing"])
            || (!truth(&other["archived"]) && other["backend"] != "codex")
        {
            continue;
        }
        if grants(other).iter().any(|r| {
            r["pair_id"] == pair
                && r["route_id"] == route["paired_route_id"]
                && r["paired_route_id"] == route["route_id"]
                && r["target_session_id"] == id
        }) {
            allowed.insert(pair.to_string(), peer.to_string());
        }
    }
    allowed
}

fn page(db: &mut Connection, rows: &Records, id: &str, cursor: i64, limit: i64) -> Result<Value> {
    let allowed = peers(rows, id);
    let pairs = allowed.keys().cloned().collect::<Vec<_>>();
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(unavailable)?;
    let mailbox = Mailbox::new(&tx);
    let listed = mailbox
        .list_messages(id, None, &pairs, cursor, limit, false)
        .map_err(unavailable)?;
    let mut senders = mailbox
        .list_senders(id, &pairs, "", 25, false)
        .map_err(unavailable)?;
    let mut messages = vec![];
    for row in listed["messages"]
        .as_array()
        .ok_or_else(|| unavailable(()))?
    {
        let body = row["body"].as_str().ok_or_else(|| unavailable(()))?;
        let source = row["source_session_id"]
            .as_str()
            .ok_or_else(|| unavailable(()))?;
        if allowed
            .get(row["conversation_id"].as_str().unwrap_or(""))
            .map(String::as_str)
            != Some(source)
        {
            return Err(unavailable(()));
        }
        messages.push(json!({"message_id":row["message_id"],"conversation_id":row["conversation_id"],"conversation_mode":"async_route_v1","delivery_mode":"mailbox",
            "source_session_id":source,"source_title":title(&rows[source]),"target_session_id":id,"state":if truth(&row["read_at"]){"read"}else{"unread"},
            "created_at":row["created_at"],"received_at":row["stored_at"],"read_at":row["read_at"],"reply_to_message_id":row["in_reply_to_message_id"],
            "body":body,"body_chars":body.chars().count(),"body_sha256":format!("{:x}",Sha256::digest(body.as_bytes())),
            "message_revision":row["message_revision"],"message_edited_by_user":row["message_edited_by_user"]}));
    }
    for sender in senders["senders"]
        .as_array_mut()
        .ok_or_else(|| unavailable(()))?
    {
        let peer = sender["source_session_id"]
            .as_str()
            .ok_or_else(|| unavailable(()))?;
        if !allowed.values().any(|s| s == peer) {
            return Err(unavailable(()));
        }
        sender["source_title"] = json!(title(&rows[peer]));
    }
    tx.commit().map_err(unavailable)?;
    Ok(
        json!({"session_id":id,"messages":messages,"senders":senders["senders"],"has_more":listed["has_more"],"next_cursor":listed["next_after_seq"].as_i64().map(|n|n.to_string())}),
    )
}
fn project_route(s: &ServiceState, rows: &Records, source: &Value, route: &Value) -> Value {
    let target = rows.get(route["target_session_id"].as_str().unwrap_or(""));
    let backend = target
        .map(|r| {
            r["backend"]
                .as_str()
                .filter(|b| !b.is_empty())
                .unwrap_or(&s.default_backend)
                .trim()
                .to_ascii_lowercase()
        })
        .filter(|b| {
            matches!(
                b.as_str(),
                "codex" | "claude" | "gemini" | "cursor" | "opencode"
            )
        });
    let reason = match target {
        _ if truth(&source["archived"]) => Some("source_archived"),
        None => Some("target_missing"),
        Some(t) if truth(&t["_fork_initializing"]) => Some("target_deleting"),
        Some(t) if truth(&t["archived"]) => Some("target_archived"),
        _ if backend.is_none() => Some("unsupported_backend"),
        Some(t) if !super::native_turn_events::enabled(s, t) => Some("unsupported_transport"),
        _ => None,
    };
    json!({"route_id":route["route_id"],"revision":route["revision"],"alias":route["alias"],"target_session_id":route["target_session_id"],
                "actions":route["actions"],"created_at":route["created_at"],"updated_at":route["updated_at"],
                "target":{"title":target.map(|r|r["title"].as_str().filter(|t|!t.is_empty()).unwrap_or("Untitled")),
                "folder":target.and_then(|r|r["folder"].as_str().filter(|t|!t.is_empty())),"backend":backend,"available":reason.is_none(),"unavailable_reason":reason}})
}
pub(super) async fn routes_snapshot(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    response(
        async {
            let mut unlimited = false;
            for (key, value) in form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes()) {
                if key == "unlimited_routes" {
                    unlimited = match value.to_ascii_lowercase().as_str() {
                        "1" | "true" | "t" | "yes" | "y" | "on" => true,
                        "0" | "false" | "f" | "no" | "n" | "off" => false,
                        _ => return Err(error(422, "invalid unlimited_routes")),
                    }
                }
            }
            let rows = s.sessions.snapshot().await?.records;
            let source = rows
                .get(&id)
                .ok_or_else(|| error(404, "session not found"))?;
            let public = configured(source)
                .iter()
                .map(|route| project_route(&s, &rows, source, route))
                .collect::<Vec<_>>();
            Ok(json!({"routes":public,"max_routes":(!unlimited).then_some(16)}))
        }
        .await,
    )
}
pub(super) async fn read(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    response(async{
        let snap=s.sessions.snapshot().await?;
        if !snap.records.contains_key(&id){return Err(error(404,"chat was not found"))}
        let bad=||error(400,"invalid mailbox page");
        let mut cursor=0;
        let mut limit=25;
        for (k,v) in form_urlencoded::parse(raw.as_deref().unwrap_or("").as_bytes()){
            match k.as_ref(){
                "cursor" if !v.is_empty()=>{
                    if v.len()>19 || !v.bytes().all(|b|b.is_ascii_digit()){return Err(bad())}
                    cursor=v.parse::<i64>().map_err(|_|bad())?;
                }
                "limit"=>limit=v.parse::<i64>().map_err(|_|error(422,"invalid limit"))?,
                _=>()
            }
        }
        if !(1..=25).contains(&limit){return Err(bad())}
        let state=s.clone();
        let result=tokio::task::spawn_blocking(move||{
            state.ownership.validate().map_err(unavailable)?;
            let path=state.state_directory.join("cross_chat.sqlite3");
            if !path.try_exists().map_err(unavailable)?{
                return Ok(json!({"session_id":id,"messages":[],"senders":[],"has_more":false,"next_cursor":null}))
            }
            let mut db=Connection::open_with_flags(path,OpenFlags::SQLITE_OPEN_READ_WRITE|OpenFlags::SQLITE_OPEN_NOFOLLOW).map_err(unavailable)?;
            page(&mut db,&snap.records,&id,cursor,limit)
        }).await.map_err(unavailable)??;
        if s.sessions.snapshot().await?.revision!=snap.revision{return Err(error(409,"Session changed; refresh the inbox"))}
        Ok(result)
    }.await)
}
