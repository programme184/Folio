//! Private per-chat display snapshots. Legacy inserts never override a tombstone.
use super::{ServiceState, search, session_creation};
use agentsdock_storage::private_directory::Directory;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, put},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex},
};
const FILE: &str = "pinned-items.json";
const MAX: usize = 96 * 1024 * 1024;
static WRITE: Mutex<()> = Mutex::new(());
type Failure = (StatusCode, Json<Value>);
type Result<T> = std::result::Result<T, Failure>;
pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/sessions/{id}/pins", get(list))
        .route("/api/sessions/{id}/pins/{item}", put(save).delete(remove))
}
fn error(status: u16, code: &str) -> Failure {
    (
        StatusCode::from_u16(status).unwrap(),
        Json(json!({"detail":{"code":code}})),
    )
}
fn unavailable<T>(_: T) -> Failure {
    error(503, "pinned_items_unavailable")
}
fn invalid() -> Failure {
    error(422, "invalid_pin")
}
fn valid_item(item: &str) -> bool {
    item.split_once(':').is_some_and(|(kind, key)| {
        matches!(kind, "message" | "file")
            && (1..=256).contains(&key.len())
            && key.as_bytes()[0].is_ascii_alphanumeric()
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
    })
}
fn revision(headers: &HeaderMap) -> Result<Option<u64>> {
    let Some(raw) = headers.get("if-match") else {
        return Ok(None);
    };
    let bad = || error(400, "invalid_pin_revision");
    let s = raw.to_str().map_err(|_| bad())?.trim();
    let digits = s
        .strip_prefix('"')
        .and_then(|v| v.strip_suffix('"'))
        .unwrap_or(s);
    if headers.get_all("if-match").iter().count() != 1
        || !digits.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(bad());
    }
    Ok(Some(digits.parse().map_err(|_| bad())?))
}
fn clean(mut pin: Value, session: &str, item: &str) -> Result<Value> {
    let object = pin.as_object_mut().ok_or_else(invalid)?;
    for (alias, field) in [
        ("session_id", "sessionId"),
        ("event_id", "eventId"),
        ("file_id", "fileId"),
        ("file_session_id", "fileSessionId"),
        ("created_at", "createdAt"),
    ] {
        if let Some(value) = object.remove(alias)
            && object.insert(field.into(), value).is_some()
        {
            return Err(invalid());
        }
    }
    if object.keys().any(|k| {
        !matches!(
            k.as_str(),
            "id" | "kind"
                | "sessionId"
                | "eventId"
                | "fileId"
                | "fileSessionId"
                | "title"
                | "subtitle"
                | "body"
                | "createdAt"
                | "filename"
                | "content_type"
                | "path"
                | "source_path"
        )
    }) {
        return Err(invalid());
    }
    if !valid_item(item) || !pin["createdAt"].as_u64().is_some_and(|v| v < 1 << 53) {
        return Err(invalid());
    }
    if pin["sessionId"] != session || pin["id"] != item {
        return Err(error(409, "pin_identity_mismatch"));
    }
    let (kind, key) = item.split_once(':').ok_or_else(invalid)?;
    if pin["kind"] != kind {
        return Err(invalid());
    }
    let title = pin["title"]
        .as_str()
        .ok_or_else(invalid)?
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if title.is_empty() || title.chars().count() > 1000 {
        return Err(invalid());
    }
    pin["title"] = json!(title);
    for (k, limit) in [
        ("eventId", 256),
        ("fileId", 256),
        ("fileSessionId", 128),
        ("subtitle", 2000),
        ("body", 24000),
        ("filename", 4096),
        ("content_type", 512),
        ("path", 4096),
        ("source_path", 4096),
    ] {
        if pin[k].is_null() {
            pin[k] = Value::Null;
            continue;
        }
        let v = pin[k].as_str().ok_or_else(invalid)?;
        if v.chars().count() > limit {
            return Err(invalid());
        }
        if v.trim().is_empty() {
            pin[k] = Value::Null;
        } else if !matches!(k, "body" | "subtitle") {
            if v.chars().any(char::is_control) {
                return Err(invalid());
            }
            pin[k] = json!(v.trim());
        }
    }
    if kind == "message" {
        if pin["eventId"] != key
            || [
                "fileId",
                "fileSessionId",
                "filename",
                "content_type",
                "path",
                "source_path",
            ]
            .iter()
            .any(|k| !pin[*k].is_null())
        {
            return Err(invalid());
        }
    } else {
        if pin["fileId"] != key || !pin["eventId"].is_null() || !pin["body"].is_null() {
            return Err(invalid());
        }
        pin["fileSessionId"] = json!(session);
    }
    Ok(pin)
}
fn load(bytes: Option<&[u8]>, id: &str) -> Result<Value> {
    let Some(raw) = bytes else {
        return Ok(
            json!({"schema_version":1,"pins":[],"revision":0,"tombstones":{},"updated_at":null,"legacy_imports_closed":false}),
        );
    };
    let mut state: Value = serde_json::from_slice(raw).map_err(unavailable)?;
    let rev = state["revision"].as_u64().ok_or_else(|| unavailable(()))?;
    if state["schema_version"] != 1
        || (!state["updated_at"].is_null() && !state["updated_at"].is_string())
        || state
            .get("legacy_imports_closed")
            .is_some_and(|v| !v.is_boolean())
    {
        return Err(unavailable(()));
    }
    let pins = state["pins"]
        .as_array_mut()
        .filter(|v| v.len() <= 500)
        .ok_or_else(|| unavailable(()))?;
    let mut seen = HashSet::new();
    for p in pins {
        let key = p["id"].as_str().ok_or_else(|| unavailable(()))?.to_owned();
        if !seen.insert(key.clone()) {
            return Err(unavailable(()));
        }
        *p = clean(p.take(), id, &key).map_err(unavailable)?;
    }
    let tombstones = state["tombstones"]
        .as_object()
        .filter(|v| v.len() <= 10000)
        .ok_or_else(|| unavailable(()))?;
    for (key, t) in tombstones {
        if !valid_item(key)
            || seen.contains(key)
            || !t["revision"].as_u64().is_some_and(|n| n > 0 && n <= rev)
            || !t["deleted_at"].as_str().is_some_and(|s| !s.is_empty())
        {
            return Err(unavailable(()));
        }
    }
    Ok(state)
}
fn response(state: &Value, conflict: bool) -> Response {
    let mut data = json!({"revision":state["revision"],"updatedAt":state["updated_at"],"pins":state["pins"],"capabilityVersion":1});
    let mut result = if conflict {
        data["code"] = json!("pin_revision_conflict");
        (StatusCode::CONFLICT, Json(json!({"detail":data}))).into_response()
    } else {
        Json(data).into_response()
    };
    let revision = state["revision"].to_string();
    let headers = result.headers_mut();
    headers.insert("cache-control", "no-store".parse().unwrap());
    headers.insert("etag", format!("\"{revision}\"").parse().unwrap());
    headers.insert("x-agentsdock-pins-revision", revision.parse().unwrap());
    result
}
struct Change {
    item: String,
    expected: Option<u64>,
    pin: Option<Value>,
}
async fn apply(s: Arc<ServiceState>, id: String, change: Option<Change>) -> Result<Response> {
    let rows = s.sessions.snapshot().await.map_err(unavailable)?;
    let row = rows
        .records
        .get(&id)
        .ok_or_else(|| error(404, "session_not_found"))?;
    let events = if change.as_ref().is_some_and(|c| c.pin.is_some()) {
        search::events(&s, &id, row).await?
    } else {
        vec![]
    };
    tokio::task::spawn_blocking(move||{
        let _lock=WRITE.lock().map_err(unavailable)?;
        s.ownership.validate().map_err(unavailable)?;
        let dir=Directory::open(&s.state_directory,true).and_then(|d|d.open_child("sessions",true)).and_then(|d|d.open_child(&id,true)).map_err(unavailable)?;
        let old=dir.read(FILE,MAX).map_err(unavailable)?;
        let mut state=load(old.as_deref(),&id)?;
        let Some(Change{item,expected,mut pin})=change else{return Ok(response(&state,false))};
        let index=state["pins"].as_array().unwrap().iter().position(|p|p["id"]==item);
        let suppressed=state["tombstones"].get(&item).is_some()||state["legacy_imports_closed"]==true;
        if expected.is_none()&&(index.is_some()||suppressed)||pin.is_none()&&index.is_none()&&suppressed{return Ok(response(&state,false))}
        if let Some(value)=pin.as_mut(){
            if value["kind"]=="message"{
                if !events.iter().any(|e|e["id"]==value["eventId"]&&e["session_id"]==id){return Err(error(404,"pin_event_not_found"))}
            }else{
                let rec=events.iter().find(|e|e["type"]=="file_uploaded"&&e["file"]["session_id"]==id&&e["file"]["id"]==value["fileId"]).ok_or_else(||error(404,"pin_file_not_found"))?;
                for k in ["filename","content_type","path","source_path"]{value[k]=rec["file"][k].clone()}
                value["subtitle"]=Value::Null;
            }
            if index.is_some_and(|i|state["pins"][i]==*value){return Ok(response(&state,false))}
        }
        if expected.is_some_and(|v|state["revision"]!=v){return Ok(response(&state,true))}
        let revision=state["revision"].as_u64().unwrap().checked_add(1).ok_or_else(||unavailable(()))?;
        let updated=session_creation::timestamp().map_err(unavailable)?;
        let pins=state["pins"].as_array_mut().unwrap();
        if let Some(i)=index{pins.remove(i);}
        if let Some(pin)=pin{
            if pins.len()>=500{return Err(error(409,"pin_limit_reached"))}
            pins.push(pin);
            pins.sort_by_cached_key(|p|(std::cmp::Reverse(p["createdAt"].as_u64()),p["id"].as_str().unwrap_or_default().to_owned()));
            state["tombstones"].as_object_mut().unwrap().remove(&item);
        }else if state["legacy_imports_closed"]!=true{
            if state["tombstones"].as_object().unwrap().len()>=10000{
                state["tombstones"]=json!({});state["legacy_imports_closed"]=json!(true);
            }else{state["tombstones"][&item]=json!({"revision":revision,"deleted_at":updated});}
        }
        state["revision"]=json!(revision);state["updated_at"]=json!(updated);
        dir.write(FILE,state.to_string().as_bytes(),old.as_deref(),MAX).map_err(unavailable)?;
        s.events.publish(json!({"type":"timeline_pins_changed","session_id":id,"revision":revision,"updated_at":updated}));
        Ok(response(&state,false))
    }).await.map_err(unavailable)?
}
async fn list(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Result<Response> {
    apply(s, id, None).await
}
async fn save(
    State(s): State<Arc<ServiceState>>,
    Path((id, item)): Path<(String, String)>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response> {
    let expected = revision(&headers)?;
    let pin = clean(body, &id, &item)?;
    apply(
        s,
        id,
        Some(Change {
            item,
            expected,
            pin: Some(pin),
        }),
    )
    .await
}
async fn remove(
    State(s): State<Arc<ServiceState>>,
    Path((id, item)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response> {
    if !valid_item(&item) {
        return Err(error(404, "pin_not_found"));
    }
    let expected = Some(revision(&headers)?.ok_or_else(|| error(428, "pin_revision_required"))?);
    apply(
        s,
        id,
        Some(Change {
            item,
            expected,
            pin: None,
        }),
    )
    .await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn invalid_pin_cannot_cross_sessions_or_change_kind() {
        let pin = json!({"sessionId":"s","id":"message:event","kind":"message","eventId":"event","title":"ok","createdAt":1});
        assert!(clean(pin.clone(), "other", "message:event").is_err());
        assert!(clean(pin.clone(), "s", "file:event").is_err());
        let mut invalid = pin.clone();
        invalid["fileId"] = json!("file_1");
        assert!(clean(invalid, "s", "message:event").is_err());
        let bytes=json!({"schema_version":1,"revision":1,"pins":[pin],"tombstones":{"message:event":{"deleted_at":"now","revision":1}}}).to_string();
        assert!(load(Some(bytes.as_bytes()), "s").is_err());
    }
}
