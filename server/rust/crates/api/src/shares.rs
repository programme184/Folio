//! Read-only snapshots. Only an authenticated native client may publish.
//! Guest requests never create a database or accept a desktop token.
#[cfg(feature = "interactive-shares")]
mod interactive;
use super::{
    ServiceState,
    session_metadata::{error, response},
    workspace::{files, media},
};
use agentsdock_sessions::registry::{Error, Result};
use agentsdock_storage::private_directory::Directory;
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{delete, get, post},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use hmac::{Hmac, Mac};
use rusqlite::{Connection, OpenFlags as Flags, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    io::{BufRead, BufReader, Read},
    sync::Arc,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
type S = State<Arc<ServiceState>>;
type P = Path<String>;
const WARNING: &str = "Anyone with the link and access token can copy this snapshot. Review it for secrets. Sent videos are included. Revocation cannot erase saved copies.";
const COOKIE: &str = "AgentsDock-View";
static WORK: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
fn bad() -> Error {
    error(400, "Invalid snapshot options")
}
fn changed() -> Error {
    error(409, "Chat changed or unavailable. Preview again.")
}
fn missing() -> Error {
    error(404, "Shared conversation unavailable")
}
fn failed<T>(_: T) -> Error {
    error(503, "Snapshot storage unavailable")
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn valid(id: &str) -> bool {
    id.strip_prefix("share_").is_some_and(|x| {
        x.len() == 32
            && x.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    })
}
fn token(t: &str) -> bool {
    t.len() == 43 && files::valid_id(t)
}
fn origin(s: &str) -> Result<String> {
    let u = url::Url::parse(s).map_err(|_| bad())?;
    if !matches!(u.scheme(), "http" | "https")
        || u.host_str().is_none()
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path() != "/"
        || s.contains(['\\', '@', '?', '#'])
        || s.chars().any(char::is_whitespace)
    {
        return Err(bad());
    }
    Ok(u.origin().ascii_serialization())
}
async fn worker<T: Send + 'static>(f: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    let permit = WORK.try_acquire().map_err(failed)?;
    tokio::task::spawn_blocking(move || {
        let _p = permit;
        f()
    })
    .await
    .map_err(failed)?
}
fn database(s: &ServiceState, create: bool, write: bool) -> Result<Connection> {
    let db = open_store(s, create, write, "public-chat-shares", "snapshots.sqlite3")?;
    snapshot_schema(db, create)
}
fn open_store(
    s: &ServiceState,
    create: bool,
    write: bool,
    folder: &str,
    filename: &str,
) -> Result<Connection> {
    s.ownership.validate().map_err(failed)?;
    let root = Directory::open(&s.state_directory, true).map_err(failed)?;
    let dir = if create {
        root.child(folder, true).map_err(failed)?
    } else {
        root.open_child(folder, true).map_err(|_| missing())?
    };
    let path = s.state_directory.join(folder).join(filename);
    if create && !path.try_exists().map_err(failed)? {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(e)),
        }
    }
    let file = dir.open_read(filename).map_err(|_| missing())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = file.metadata().map_err(failed)?;
        if m.nlink() != 1 || m.mode() & 0o077 != 0 {
            return Err(missing());
        }
    }
    drop(file);
    let flags = if write {
        Flags::SQLITE_OPEN_READ_WRITE
    } else {
        Flags::SQLITE_OPEN_READ_ONLY
    };
    let db =
        Connection::open_with_flags(path, flags | Flags::SQLITE_OPEN_NOFOLLOW).map_err(failed)?;
    db.busy_timeout(Duration::from_secs(2)).map_err(failed)?;
    db.execute_batch("PRAGMA foreign_keys=ON; PRAGMA trusted_schema=OFF;")
        .map_err(failed)?;
    Ok(db)
}
fn snapshot_schema(db: Connection, create: bool) -> Result<Connection> {
    if create {
        db.execute_batch("CREATE TABLE IF NOT EXISTS public_chat_shares(share_id TEXT PRIMARY KEY,session_id TEXT NOT NULL,token_hash BLOB NOT NULL UNIQUE CHECK(length(token_hash)=32),title TEXT NOT NULL,created_at REAL NOT NULL,expires_at REAL,message_count INTEGER NOT NULL CHECK(message_count>=1),snapshot_json BLOB NOT NULL,snapshot_sha256 BLOB NOT NULL CHECK(length(snapshot_sha256)=32));
 CREATE TABLE IF NOT EXISTS public_chat_share_revocations(share_id TEXT PRIMARY KEY REFERENCES public_chat_shares(share_id),revoked_at REAL NOT NULL);
 CREATE TABLE IF NOT EXISTS public_chat_share_pages(share_id TEXT NOT NULL REFERENCES public_chat_shares(share_id) DEFERRABLE INITIALLY DEFERRED,page_index INTEGER NOT NULL CHECK(page_index>=1),snapshot_json BLOB NOT NULL,snapshot_sha256 BLOB NOT NULL CHECK(length(snapshot_sha256)=32),PRIMARY KEY(share_id,page_index));").map_err(failed)?
    }
    Ok(db)
}
fn video(s: &ServiceState, id: &str, key: &str) -> Option<(Value, std::fs::File)> {
    sent_attachment(s, id, key, false)
}
fn sent_attachment(
    s: &ServiceState,
    id: &str,
    key: &str,
    interactive: bool,
) -> Option<(Value, std::fs::File)> {
    let (rec, file) = files::open(s, id, key).ok()?;
    let mime = rec["content_type"].as_str()?;
    let video = matches!(
        mime,
        "video/mp4" | "video/webm" | "video/quicktime" | "video/ogg"
    );
    if (!video && !interactive) || s.token.is_empty() {
        return None;
    }
    let m = file.metadata().ok()?;
    if m.len() == 0 {
        return None;
    }
    #[cfg(unix)]
    let revision = {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 {
            return None;
        }
        let v = json!([
            rec["filename"],
            mime,
            id,
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime() * 1000000000 + m.mtime_nsec(),
            m.ctime() * 1000000000 + m.ctime_nsec(),
            m.uid(),
            m.mode()
        ]);
        let mut ascii = String::new();
        for c in v.to_string().chars() {
            if c.is_ascii() {
                ascii.push(c)
            } else {
                for x in c.encode_utf16(&mut [0; 2]) {
                    ascii.push_str(&format!("\\u{x:04x}"))
                }
            }
        }
        format!("{:x}", Sha256::digest(ascii.as_bytes()))
    };
    #[cfg(windows)]
    let revision = format!(
        "{:x}",
        Sha256::digest(format!(
            "{:?}:{:?}:{}:{}:{}",
            agentsdock_storage::private_directory::identity(&file).ok()?,
            m.modified().ok()?,
            m.len(),
            rec["filename"],
            mime
        ))
    );
    let encoded = B64.encode(json!([1, id, key, revision]).to_string());
    let mut derive = Hmac::<Sha256>::new_from_slice(s.token.as_bytes()).ok()?;
    let tag = if video { "video" } else { "file" };
    derive.update(if video {
        b"agentsdock-chat-video-v1"
    } else {
        b"agentsdock-chat-file-v1"
    });
    let mut sign = Hmac::<Sha256>::new_from_slice(&derive.finalize().into_bytes()).ok()?;
    sign.update(encoded.as_bytes());
    Some((
        json!({"id":format!("{tag}_{encoded}.{:x}",sign.finalize().into_bytes()),"filename":rec["filename"],"content_type":mime,"size":m.len()}),
        file,
    ))
}

fn transcript(s: &ServiceState, id: &str, limit: Option<u64>) -> Result<Value> {
    project(s, id, limit, false)
}
fn project(s: &ServiceState, id: &str, limit: Option<u64>, interactive: bool) -> Result<Value> {
    let file = super::native_turn_events::event_directory(&s.state_directory, id)
        .ok_or_else(changed)?
        .open_read("events.jsonl")
        .map_err(|_| changed())?;
    let meta = file.metadata().map_err(failed)?;
    let end = limit.unwrap_or(meta.len());
    if (!interactive && end == 0) || end > meta.len() || end > 128 * 1024 * 1024 {
        return Err(changed());
    }
    let mut reader = BufReader::new((&file).take(end));
    let mut bytes = 0u64;
    let mut hash = Sha256::new();
    let mut messages = Vec::new();
    let mut private = HashSet::<String>::new();
    let mut outputs = HashMap::<String, Vec<String>>::new();
    let mut raw = Vec::new();
    let mut seq = 0u64;
    loop {
        raw.clear();
        if reader.read_until(b'\n', &mut raw).map_err(failed)? == 0 {
            break;
        }
        if !raw.ends_with(b"\n") {
            if limit.is_some() {
                return Err(changed());
            }
            break;
        }
        bytes += raw.len() as u64;
        hash.update(&raw);
        let e: Value = serde_json::from_slice(&raw).map_err(|_| changed())?;
        seq += 1;
        if e["session_id"] != id || e["seq"] != seq {
            return Err(changed());
        }
        let run = e["run_id"].as_str().unwrap_or("");
        let kind = e["type"].as_str().ok_or_else(changed)?;
        if super::fork_memory::internal(&e)
            || e["cross_chat_exchange_status"] == true
            || e["exchange_leg_kind"] == "status"
            || e["metadata_only"] == true
        {
            if !run.is_empty() {
                private.insert(run.to_owned());
            }
            continue;
        }
        if private.contains(run)
            || !agentsdock_chat::egress::is_client_visible_event(&e)
            || !agentsdock_chat::egress::event_files_belong_to_session(&e, id)
        {
            continue;
        }
        let human = kind == "turn_started"
            || kind == "turn_steered"
                && e["provider_user_authored"] == true
                && e["native_steer"] == true;
        let text = if human {
            outputs.remove(run);
            let p = super::local_sessions::human_text(e["prompt"].as_str().unwrap_or(""));
            if p.trim_start().starts_with("[AgentsDock delivery ")
                || p.contains("[AgentsDock provider authority]")
                || p.starts_with("[AgentsDock context]")
            {
                private.insert(run.into());
                continue;
            }
            p
        } else {
            match kind {
                "assistant_text" => e["text"].as_str().unwrap_or(""),
                "turn_finished" => e["result_text"].as_str().unwrap_or(""),
                "artifact_created" => "",
                _ => continue,
            }
        };
        let mut videos = vec![];
        let mut attachments = vec![];
        if kind == "artifact_created"
            || human && (e["purpose"].is_null() || e["native_goal_steer"] == true)
        {
            let mut seen = HashSet::new();
            let keys = if kind == "artifact_created" {
                vec![&e["artifact"]["id"]]
            } else {
                e["display_file_ids"]
                    .as_array()
                    .or_else(|| e["file_ids"].as_array())
                    .into_iter()
                    .flatten()
                    .collect()
            };
            for key in keys.into_iter().filter_map(Value::as_str) {
                if seen.insert(key)
                    && let Some((v, _)) = sent_attachment(s, id, key, interactive)
                {
                    if v["id"].as_str().is_some_and(|k| k.starts_with("video_")) {
                        videos.push(v)
                    } else {
                        attachments.push(v)
                    }
                }
            }
        }
        if videos.is_empty() && attachments.is_empty() && text.trim().is_empty() {
            continue;
        }
        if !human && kind != "artifact_created" {
            let normal = text.split_whitespace().collect::<Vec<_>>().join(" ");
            let prior = outputs.entry(run.into()).or_default();
            if kind == "turn_finished" && (prior.contains(&normal) || prior.join(" ") == normal) {
                continue;
            }
            prior.push(normal);
        }
        let mut msg = json!({"role":if human{"user"}else{"assistant"},"text":text});
        if !attachments.is_empty() {
            msg["files"] = json!(attachments)
        }
        if !videos.is_empty() {
            msg["videos"] = json!(videos)
        }
        if let Some(ts) = e["ts"]
            .as_f64()
            .or_else(|| {
                chrono::DateTime::parse_from_rfc3339(e["ts"].as_str()?)
                    .ok()
                    .map(|d| d.timestamp_micros() as f64 / 1e6)
            })
            .filter(|v| *v >= 0.0)
        {
            msg["timestamp"] = json!(ts)
        }
        messages.push(msg)
    }
    let after = file.metadata().map_err(failed)?;
    if (!interactive && messages.is_empty())
        || after.len() < meta.len()
        || after.len() == meta.len() && after.modified().ok() != meta.modified().ok()
    {
        return Err(changed());
    }
    let mut digest = Sha256::new();
    digest.update(b"agentsdock-public-chat-preview-v2\0");
    digest.update(hash.finalize());
    digest.update(b"\0");
    digest.update(Sha256::digest(
        serde_json::to_vec(&messages).map_err(failed)?,
    ));
    Ok(
        json!({"messages":messages,"through_bytes":bytes,"digest":format!("{:x}",digest.finalize()),"warning":WARNING}),
    )
}

struct ShareOptions<'a> {
    base: String,
    title: &'a str,
    created: f64,
    expires: Option<f64>,
}

impl<'a> ShareOptions<'a> {
    fn parse(listener: impl std::fmt::Display, body: &'a Value) -> Result<Self> {
        let base = match body.get("base_url") {
            Some(value) => origin(value.as_str().ok_or_else(bad)?)?,
            None => origin(&format!("http://{listener}"))?,
        };
        let title = match &body["title"] {
            Value::Null => "Shared conversation",
            value => value.as_str().ok_or_else(bad)?,
        };
        let created = now();
        let expires = match &body["expires_at"] {
            Value::Null => None,
            value => Some(
                value.as_f64()
                    .filter(|t| *t > created && *t <= 253402300799.0)
                    .ok_or_else(bad)?,
            ),
        };
        Ok(Self { base, title, created, expires })
    }

    // Snapshot titles historically normalize whitespace. Invitations preserve it.
    fn title(&self, trim: bool) -> Result<&str> {
        let title = if trim { self.title.trim() } else { self.title };
        if title.trim().is_empty() || title.chars().count() > 256 {
            return Err(bad());
        }
        Ok(title)
    }
}

fn access_token() -> Result<String> {
    let mut secret = [0; 32];
    getrandom::fill(&mut secret).map_err(failed)?;
    Ok(B64.encode(secret))
}

fn publish(s: &ServiceState, id: &str, options: ShareOptions<'_>, body: &Value) -> Result<Value> {
    if !body.as_object().is_some_and(|m| {
        m.keys().all(|k| {
            matches!(
                k.as_str(),
                "confirmed_public"
                    | "base_url"
                    | "through_bytes"
                    | "digest"
                    | "title"
                    | "expires_at"
            )
        })
    }) || body["confirmed_public"] != true
    {
        return Err(bad());
    }
    let title = options.title(true)?;
    let base = &options.base;
    let at = options.created;
    let expires = options.expires;
    let reviewed = body.get("through_bytes").is_some() || body.get("digest").is_some();
    if reviewed && (!body["through_bytes"].is_u64() || !body["digest"].is_string()) {
        return Err(bad());
    }
    let snap = transcript(s, id, body["through_bytes"].as_u64())?;
    if reviewed && snap["digest"] != body["digest"] {
        return Err(changed());
    }
    let messages = snap["messages"].as_array().ok_or_else(changed)?;
    let share = format!("share_{}", uuid::Uuid::new_v4().simple());
    let token = access_token()?;
    let hash = Sha256::digest(token.as_bytes());
    let mut db = database(s, true, true)?;
    let tx = db.transaction().map_err(failed)?;
    let mut offset = 0;
    let mut page = 0;
    while offset < messages.len() {
        let first = offset;
        let mut size = title.len() + 80;
        while offset < messages.len() && offset - first < 100 {
            let n = messages[offset].to_string().len() + 1;
            if offset != first && size + n > 2 * 1024 * 1024 {
                break;
            }
            offset += 1;
            size += n;
        }
        let data = json!({"messages":&messages[first..offset],"title":title,"created_at":at})
            .to_string()
            .into_bytes();
        let checksum = Sha256::digest(&data);
        if page == 0 {
            tx.execute("INSERT INTO public_chat_shares(share_id,session_id,token_hash,title,created_at,expires_at,message_count,snapshot_json,snapshot_sha256) VALUES(?,?,?,?,?,?,?,?,?)",params![share,id,&hash[..],title,at,expires,messages.len() as i64,data,&checksum[..]]).map_err(failed)?;
        } else {
            tx.execute(
                "INSERT INTO public_chat_share_pages VALUES(?,?,?,?)",
                params![share, page, data, &checksum[..]],
            )
            .map_err(failed)?;
        }
        page += 1;
    }
    tx.commit().map_err(failed)?;
    let path = format!("/shared-chat/{share}");
    Ok(
        json!({"share_id":share,"title":title,"created_at":at,"expires_at":expires,"revoked_at":null,"message_count":messages.len(),"path":path,"url":format!("{base}{path}"),"access_token":token,"token_url":format!("{base}/share/{token}"),"warning":WARNING}),
    )
}
fn list(s: &ServiceState, id: &str) -> Result<Value> {
    let db = match database(s, false, false) {
        Ok(db) => db,
        Err(e) if e.status == 404 => return Ok(json!({"shares":[]})),
        Err(e) => return Err(e),
    };
    let mut q=db.prepare("SELECT s.share_id,s.title,s.created_at,s.expires_at,s.message_count,r.revoked_at FROM public_chat_shares s LEFT JOIN public_chat_share_revocations r USING(share_id) WHERE s.session_id=? ORDER BY s.created_at DESC,s.share_id DESC LIMIT 100").map_err(failed)?;
    let shares=q.query_map([id],|r|Ok(json!({"share_id":r.get::<_,String>(0)?,"session_id":id,"title":r.get::<_,String>(1)?,"created_at":r.get::<_,f64>(2)?,"expires_at":r.get::<_,Option<f64>>(3)?,"message_count":r.get::<_,i64>(4)?,"revoked_at":r.get::<_,Option<f64>>(5)?}))).map_err(failed)?.collect::<rusqlite::Result<Vec<_>>>().map_err(failed)?;
    Ok(json!({"shares":shares}))
}
fn revoke(s: &ServiceState, id: &str, share: &str) -> Result<Value> {
    if !valid(share) {
        return Err(missing());
    }
    let db = database(s, false, true)?;
    let exists: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM public_chat_shares WHERE session_id=? AND share_id=?)",
            params![id, share],
            |r| r.get(0),
        )
        .map_err(failed)?;
    if !exists {
        return Err(missing());
    }
    db.execute(
        "INSERT OR IGNORE INTO public_chat_share_revocations VALUES(?,?)",
        params![share, now()],
    )
    .map_err(failed)?;
    Ok(json!({"revoked":true}))
}
async fn capture(s: Arc<ServiceState>, id: String, body: Value, preview: bool) -> Result<Value> {
    if !files::valid_id(&id) || s.token.is_empty() {
        return Err(missing());
    }
    let _lock = s
        .turn_receipts
        .as_ref()
        .ok_or_else(changed)?
        .lifecycle(&id)
        .await?;
    let row = super::codex_controls::session(&s, &id).await?;
    if !super::native_turn_events::enabled(&s, &row) || row["_fork_initializing"] == true {
        return Err(changed());
    }
    worker(move || {
        if preview {
            if body != json!({}) {
                return Err(bad());
            }
            return transcript(&s, &id, None);
        }
        publish(&s, &id, ShareOptions::parse(&s.listener, &body)?, &body)
    })
    .await
}
fn admin_result(value: Result<Value>, created: bool) -> Response {
    let success = value.is_ok();
    let mut r = response(value);
    if created && success {
        *r.status_mut() = StatusCode::CREATED
    }
    r.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store"),
    );
    r
}
pub(super) fn admin() -> Router<Arc<ServiceState>> {
    let router = Router::new();
    #[cfg(feature = "interactive-shares")]
    let router = router.merge(interactive::admin());
    router
        .route(
            "/api/admin/chat-shares/{id}/preview",
            post(
                |State(s): S, Path(id): P, Json(body): Json<Value>| async move {
                    admin_result(capture(s, id, body, true).await, false)
                },
            ),
        )
        .route(
            "/api/admin/chat-shares/{id}",
            get(|State(s): S, Path(id): P| async move {
                admin_result(worker(move || list(&s, &id)).await, false)
            })
            .post(
                |State(s): S, Path(id): P, Json(body): Json<Value>| async move {
                    admin_result(capture(s, id, body, false).await, true)
                },
            ),
        )
        .route(
            "/api/admin/chat-shares/{id}/{share}",
            delete(
                |State(s): S, Path((id, share)): Path<(String, String)>| async move {
                    admin_result(worker(move || revoke(&s, &id, &share)).await, false)
                },
            ),
        )
        .layer(DefaultBodyLimit::max(8192))
}
struct Page {
    session: String,
    index: u32,
    count: u32,
    content: Value,
}
fn read(s: &ServiceState, access: &str, share: Option<&str>, index: Option<u32>) -> Result<Page> {
    if !token(access) || share.is_some_and(|v| !valid(v)) || s.token.is_empty() {
        return Err(missing());
    }
    let db = database(s, false, false)?;
    let digest = Sha256::digest(access.as_bytes());
    let (id,session,mut bytes,mut checksum):(String,String,Vec<u8>,Vec<u8>)=db.query_row("SELECT share_id,session_id,snapshot_json,snapshot_sha256 FROM public_chat_shares s WHERE token_hash=? AND (? IS NULL OR share_id=?) AND (expires_at IS NULL OR expires_at>?) AND NOT EXISTS(SELECT 1 FROM public_chat_share_revocations r WHERE r.share_id=s.share_id)",params![&digest[..],share,share,now()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).map_err(|_|missing())?;
    let count: u32 = if db
        .table_exists(None, "public_chat_share_pages")
        .map_err(failed)?
    {
        db.query_row(
            "SELECT count(*)+1 FROM public_chat_share_pages WHERE share_id=?",
            [&id],
            |r| r.get(0),
        )
        .map_err(failed)?
    } else {
        1
    };
    let index = index.unwrap_or(count - 1);
    if index >= count {
        return Err(missing());
    }
    if index > 0 {
        (bytes,checksum)=db.query_row("SELECT snapshot_json,snapshot_sha256 FROM public_chat_share_pages WHERE share_id=? AND page_index=?",params![id,index],|r|Ok((r.get(0)?,r.get(1)?))).map_err(|_|missing())?
    }
    if checksum[..] != Sha256::digest(&bytes)[..] {
        return Err(missing());
    }
    let content: Value = serde_json::from_slice(&bytes).map_err(failed)?;
    if !content["messages"].is_array() {
        return Err(missing());
    }
    Ok(Page {
        session,
        index,
        count,
        content,
    })
}

fn locked(mut r: Response) -> Response {
    for (key, value) in [
        ("cache-control", "no-store"),
        ("referrer-policy", "no-referrer"),
        ("x-content-type-options", "nosniff"),
        ("x-frame-options", "DENY"),
        ("cross-origin-resource-policy", "same-origin"),
        (
            "content-security-policy",
            "default-src 'none'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; style-src 'unsafe-inline'; media-src 'self'",
        ),
    ] {
        r.headers_mut()
            .insert(key, header::HeaderValue::from_static(value));
    }
    r
}
fn unavailable() -> Response {
    locked((StatusCode::NOT_FOUND, "Shared conversation unavailable.").into_response())
}
fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}
fn shell(content: &str) -> Response {
    locked(Html(format!("<!doctype html><html lang=en><meta charset=utf-8><meta name=viewport content='width=device-width,initial-scale=1'><title>Folio · Shared conversation</title><style>html{{color-scheme:light dark}}body{{font:16px/1.65 system-ui;max-width:48rem;margin:4vh auto;padding:0 1.2rem;overflow-wrap:anywhere}}article{{white-space:pre-wrap;padding:1rem 0;border-bottom:1px solid #8885}}b{{display:block;color:#38956b}}video,input{{max-width:100%}}input,button{{font:inherit;padding:.5rem}}nav{{display:flex;gap:1.5rem;margin:2rem 0}}</style><main>{content}</main></html>")).into_response())
}
fn form(id: &str, denied: bool) -> Response {
    let mut r = shell(&format!(
        "<h1>Shared conversation</h1><form action='/shared-chat/{id}/unlock' method=post><label>Access token<br><input type=password name=access_token required autocomplete=off maxlength=43></label><p><label><input type=checkbox name=remember value=1> Remember for 30 days</label></p><button>Open conversation</button></form>{}",
        if denied { "<p>Access denied.</p>" } else { "" }
    ));
    if denied {
        *r.status_mut() = StatusCode::FORBIDDEN
    }
    r
}
fn cookie(h: &HeaderMap) -> Option<String> {
    let mut values = h
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .filter(|(k, _)| *k == COOKIE);
    let t = values.next()?.1;
    (token(t) && values.next().is_none()).then(|| t.into())
}
fn redirect(path: &str, page: u32) -> Response {
    locked(
        (
            StatusCode::SEE_OTHER,
            [(
                header::LOCATION,
                format!("{path}?page={page}#conversation-end"),
            )],
        )
            .into_response(),
    )
}
fn render(page: Page, path: &str) -> Response {
    let mut view = format!(
        "<h1>{}</h1>",
        escape(
            page.content["title"]
                .as_str()
                .unwrap_or("Shared conversation")
        )
    );
    for (i, m) in page.content["messages"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
    {
        let who = if m["role"] == "user" {
            "User"
        } else {
            "Assistant"
        };
        view.push_str(&format!(
            "<article><b>{who}</b>{}",
            escape(m["text"].as_str().unwrap_or(""))
        ));
        for (v, _) in m["videos"].as_array().into_iter().flatten().enumerate() {
            view.push_str(&format!(
                "<video controls preload=metadata src='{path}/media/{}/{i}/{v}'></video>",
                page.index
            ))
        }
        view.push_str("</article>")
    }
    view.push_str("<nav id=conversation-end>");
    if page.index > 0 {
        view.push_str(&format!(
            "<a href='{path}?page={}'>Previous</a>",
            page.index - 1
        ))
    }
    view.push_str(&format!("Page {} of {}", page.index + 1, page.count));
    if page.index + 1 < page.count {
        view.push_str(&format!(
            "<a href='{path}?page={}'>Next</a>",
            page.index + 1
        ))
    }
    view.push_str("</nav>");
    shell(&view)
}
async fn view<const DIRECT: bool>(
    State(s): S,
    Path(key): P,
    h: HeaderMap,
    RawQuery(q): RawQuery,
) -> Response {
    let index = match q.as_deref() {
        Some(v) if !v.is_empty() => {
            let Some(n) = v
                .strip_prefix("page=")
                .filter(|n| n.len() <= 10 && n.bytes().all(|c| c.is_ascii_digit()))
                .and_then(|n| n.parse::<u32>().ok())
            else {
                return unavailable();
            };
            Some(n)
        }
        _ => None,
    };
    if !DIRECT && !valid(&key) {
        return unavailable();
    }
    let path = if DIRECT {
        format!("/share/{key}")
    } else {
        format!("/shared-chat/{key}")
    };
    let (access, share) = if DIRECT {
        (key.clone(), None)
    } else if let Some(t) = cookie(&h) {
        (t, Some(key.clone()))
    } else {
        return form(&key, false);
    };
    match worker(move || read(&s, &access, share.as_deref(), index)).await {
        Ok(p) if index.is_none() => redirect(&path, p.index),
        Ok(p) => render(p, &path),
        Err(_) if !DIRECT => form(&key, false),
        Err(_) => unavailable(),
    }
}
async fn unlock(
    State(s): S,
    Path(id): P,
    h: HeaderMap,
    RawQuery(q): RawQuery,
    body: Bytes,
) -> Response {
    if !valid(&id) || q.is_some() {
        return unavailable();
    }
    let single = |name: &str| {
        let mut it = h.get_all(name).iter();
        let v = it.next()?.to_str().ok()?;
        it.next().is_none().then_some(v)
    };
    let Some(base) = single("host").and_then(|v| origin(&format!("http://{v}")).ok()) else {
        return unavailable();
    };
    if single("origin") != Some(base.as_str())
        || matches!(single("sec-fetch-site"), Some("cross-site" | "same-site"))
        || single("content-type").and_then(|v| v.split(';').next())
            != Some("application/x-www-form-urlencoded")
    {
        return form(&id, true);
    }
    let mut access = None;
    let mut remember = false;
    for (k, v) in form_urlencoded::parse(&body) {
        match k.as_ref() {
            "access_token" if access.is_none() && token(&v) => access = Some(v.into_owned()),
            "remember" if !remember && v == "1" => remember = true,
            _ => return form(&id, true),
        }
    }
    let Some(t) = access else {
        return form(&id, true);
    };
    let (sid, secret) = (id.clone(), t.clone());
    let Ok(page) = worker(move || read(&s, &secret, Some(&sid), None)).await else {
        return form(&id, true);
    };
    let path = format!("/shared-chat/{id}");
    let mut r = redirect(&path, page.index);
    let value = format!(
        "{COOKIE}={t}; Path={path}; HttpOnly; SameSite=Strict{}",
        if remember { "; Max-Age=2592000" } else { "" }
    );
    if let Ok(v) = header::HeaderValue::from_str(&value) {
        r.headers_mut().insert(header::SET_COOKIE, v);
    }
    r
}
async fn stream<const DIRECT: bool>(
    State(s): S,
    Path((key, n, m, v)): Path<(String, u32, usize, usize)>,
    method: Method,
    h: HeaderMap,
) -> Response {
    if h.get("sec-fetch-site")
        .is_some_and(|v| v != "same-origin" && v != "none")
    {
        return unavailable();
    }
    let (access, share) = if DIRECT {
        (key, None)
    } else if let Some(t) = cookie(&h) {
        (t, Some(key))
    } else {
        return unavailable();
    };
    worker(move || {
        let page = read(&s, &access, share.as_deref(), Some(n))?;
        let item = &page.content["messages"][m]["videos"][v];
        let encoded = item["id"]
            .as_str()
            .and_then(|v| v.strip_prefix("video_"))
            .and_then(|v| v.split_once('.'))
            .map(|v| v.0)
            .ok_or_else(missing)?;
        let data: Value = serde_json::from_slice(&B64.decode(encoded).map_err(|_| missing())?)
            .map_err(|_| missing())?;
        let (expected, file) =
            video(&s, &page.session, data[2].as_str().ok_or_else(missing)?).ok_or_else(missing)?;
        if &expected != item {
            return Err(missing());
        }
        let r = media::stream(
            file,
            item["content_type"].as_str().ok_or_else(missing)?,
            "inline",
            true,
            &method,
            &h,
        )
        .map_err(|_| missing())?;
        Ok(locked(r))
    })
    .await
    .unwrap_or_else(|_| unavailable())
}
pub(super) fn guest() -> Router<Arc<ServiceState>> {
    let router = Router::new();
    #[cfg(feature = "interactive-shares")]
    let router = router.merge(interactive::guest());
    router
        .route("/share/{token}", get(view::<true>))
        .route("/shared-chat/{share}", get(view::<false>))
        .route("/shared-chat/{share}/unlock", post(unlock))
        .route(
            "/share/{token}/media/{page}/{message}/{video}",
            get(stream::<true>),
        )
        .route(
            "/shared-chat/{share}/media/{page}/{message}/{video}",
            get(stream::<false>),
        )
        .layer(DefaultBodyLimit::max(1024))
}
