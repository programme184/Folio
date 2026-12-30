//! Session-owned attachments. Only the committed journal confers ownership.
//! Never use the metadata's path as authority for opening a file.
use super::*;
use crate::{native_turn_events, session_creation, turn_queue};
use agentsdock_storage::private_directory::Directory;
use axum::{
    extract::Multipart,
    http::{HeaderMap, Method},
};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use std::fs::File as Attachment;
use tokio::io::AsyncWriteExt;
pub(crate) mod artifacts;

pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/api/sessions/{id}/files",
            get(list).post(upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/api/sessions/{id}/files/{file}", get(download))
        .route("/api/sessions/{id}/files/{file}/event", get(event))
        .route("/api/sessions/{id}/links/file", get(link))
        .route("/api/files/{file}", get(legacy))
}
fn missing() -> Failure {
    fail(
        StatusCode::NOT_FOUND,
        "file_not_found",
        "File not found in session.",
    )
}
fn unavailable<T>(_: T) -> Failure {
    fail(
        StatusCode::SERVICE_UNAVAILABLE,
        "files_unavailable",
        "Attachment storage is unavailable.",
    )
}
fn malformed<T>(_: T) -> Failure {
    fail(
        StatusCode::BAD_REQUEST,
        "invalid_upload",
        "Upload one file in the file field.",
    )
}
pub(crate) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
}
pub(crate) fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && !name.eq_ignore_ascii_case("meta.json")
        && !name.contains(['/', '\\', ':', '\0'])
        && !name.ends_with(['.', ' '])
        && !name.chars().any(char::is_control)
}
pub(crate) fn safe_name(input: &str) -> String {
    let clean: String = input
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-. _".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let mut name = clean.trim_matches([' ', '.']).to_owned();
    if name.is_empty() {
        name = "file".into()
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if name.eq_ignore_ascii_case("meta.json")
        || matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.len() == 4
            && stem.as_bytes()[3].is_ascii_digit())
    {
        name.insert(0, '_')
    }
    name
}
pub(crate) fn media(name: &str) -> String {
    mime_guess::from_path(name)
        .first_or_octet_stream()
        .to_string()
}
fn root(state: &ServiceState) -> Result<Directory> {
    state.ownership.validate().map_err(unavailable)?;
    Directory::open(&state.state_directory, true)
        .and_then(|d| d.child("files", true))
        .map_err(unavailable)
}
pub(crate) fn open(state: &ServiceState, id: &str, key: &str) -> Result<(Value, Attachment)> {
    if !valid_id(key) {
        return Err(missing());
    }
    let dir = root(state)?.open_child(key, true).map_err(|_| missing())?;
    let raw = dir
        .read("meta.json", 64 * 1024)
        .map_err(|_| missing())?
        .ok_or_else(missing)?;
    let mut record: Value = serde_json::from_slice(&raw).map_err(|_| missing())?;
    if record["session_id"] != id || record["id"] != key {
        return Err(missing());
    }
    let name = record["filename"]
        .as_str()
        .filter(|s| valid_name(s))
        .ok_or_else(missing)?
        .to_owned();
    let file = dir.open_read(&name).map_err(|_| missing())?;
    let meta = file.metadata().map_err(unavailable)?;
    if !meta.is_file() || record["size"] != meta.len() {
        return Err(missing());
    }
    record["path"] = json!(state.state_directory.join("files").join(key).join(&name));
    record["content_type"] = json!(media(&name));
    Ok((record, file))
}
async fn session(state: &ServiceState, id: &str, write: bool) -> Result<()> {
    let rows = state.sessions.snapshot().await.map_err(unavailable)?;
    let row = rows.records.get(id).ok_or_else(missing)?;
    if !native_turn_events::enabled(state, row) {
        return Err(unavailable(()));
    }
    if write && agentsdock_sessions::scalar::truth(&row["archived"]) {
        return Err(fail(
            StatusCode::CONFLICT,
            "workspace_read_only",
            "Archived chats cannot accept uploads.",
        ));
    }
    Ok(())
}
async fn history(state: &ServiceState, id: &str) -> Result<Vec<Value>> {
    session(state, id, false).await?;
    Ok(native_turn_events::snapshot(state, id, 0)
        .await
        .ok_or_else(|| unavailable(()))?
        .events)
}
fn record<'a>(event: &'a Value, id: &str) -> Option<&'a Value> {
    let file = match event["type"].as_str() {
        Some("file_uploaded") => &event["file"],
        Some("artifact_created") => &event["artifact"],
        _ => return None,
    };
    (file["session_id"] == id && file["id"].is_string()).then_some(file)
}
pub(crate) fn owns(events: &[Value], id: &str, key: &str) -> bool {
    events
        .iter()
        .any(|e| record(e, id).is_some_and(|r| r["id"] == key))
}
async fn event(
    State(s): State<Arc<ServiceState>>,
    Path((id, key)): Path<(String, String)>,
) -> Result<Json<Value>> {
    let events = history(&s, &id).await?;
    let event = events
        .iter()
        .find(|e| record(e, &id).is_some_and(|r| r["id"] == key))
        .ok_or_else(missing)?;
    Ok(Json(json!({"event":event})))
}
async fn list(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>> {
    let q = query(raw);
    let prefix = q
        .get("content_prefix")
        .map_or("", String::as_str)
        .trim()
        .to_ascii_lowercase();
    let mut all = Vec::new();
    for event in history(&s, &id).await? {
        if let Some(file) = record(&event, &id)
            && file["content_type"]
                .as_str()
                .unwrap_or("")
                .to_ascii_lowercase()
                .starts_with(&prefix)
        {
            let mut file = file.clone();
            for k in ["id", "seq", "type"] {
                file[format!("event_{k}")] = event[k].clone();
            }
            all.push(file);
        }
    }
    all.sort_by_cached_key(|f| {
        std::cmp::Reverse((
            f["created_at"].as_str().unwrap_or("").to_owned(),
            f["filename"].as_str().unwrap_or("").to_owned(),
        ))
    });
    let total = all.len();
    let (offset, limit) = if q.contains_key("limit") {
        (
            number(&q, "offset", 0, 0, usize::MAX)?,
            number(&q, "limit", 1, 1, 200)?,
        )
    } else {
        (0, total)
    };
    let page: Vec<_> = all.into_iter().skip(offset).take(limit).collect();
    Ok(Json(
        json!({"files":page,"total":total,"offset":offset,"limit":limit,"has_more":offset.saturating_add(limit)<total}),
    ))
}

pub(crate) struct Pending {
    path: PathBuf,
    name: String,
    committed: bool,
}
impl Drop for Pending {
    fn drop(&mut self) {
        if !self.committed {
            let _ = std::fs::remove_file(self.path.join(&self.name));
            let _ = std::fs::remove_file(self.path.join("meta.json"));
            let _ = std::fs::remove_dir(&self.path);
        }
    }
}
impl Pending {
    #[cfg(feature = "interactive-shares")]
    pub(crate) fn new_guest(path: PathBuf, name: String) -> Self {
        Self {
            path,
            name,
            committed: false,
        }
    }
    pub(crate) fn keep(&mut self) {
        self.committed = true
    }
}
pub(crate) fn clone_attachment(
    s: &ServiceState,
    parent: &str,
    child: &str,
    key: &str,
) -> Result<(Value, Pending)> {
    let (record, mut src) = open(s, parent, key)?;
    copy_file(s, child, record, &mut src)
}
fn copy_file(
    s: &ServiceState,
    child: &str,
    mut record: Value,
    src: &mut Attachment,
) -> Result<(Value, Pending)> {
    let _root = root(s)?;
    let name = record["filename"].as_str().ok_or_else(missing)?.to_owned();
    let id = format!("file_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let path = s.state_directory.join("files").join(&id);
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(&path).map_err(unavailable)?;
    let pending = Pending {
        path: path.clone(),
        name: name.clone(),
        committed: false,
    };
    let dir = root(s)?.open_child(&id, true).map_err(unavailable)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut dst = opts.open(path.join(&name)).map_err(unavailable)?;
    let size = record["size"].as_u64().ok_or_else(missing)?;
    let copied = std::io::copy(
        &mut std::io::Read::take(src, size.saturating_add(1)),
        &mut dst,
    )
    .map_err(unavailable)?;
    if record["size"] != copied {
        return Err(missing());
    }
    dst.sync_all().map_err(unavailable)?;
    record["id"] = json!(id);
    record["session_id"] = json!(child);
    record["path"] = json!(path.join(&name));
    dir.write("meta.json", record.to_string().as_bytes(), None, 64 * 1024)
        .map_err(unavailable)?;
    Ok((record, pending))
}
async fn upload(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    mut form: Multipart,
) -> Result<Json<Value>> {
    session(&s, &id, true).await?;
    let mut field = form
        .next_field()
        .await
        .map_err(malformed)?
        .ok_or_else(|| malformed(()))?;
    if field.name() != Some("file") {
        return Err(malformed(()));
    }
    let extended = field
        .headers()
        .get("content-disposition")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.split(';')
                .find_map(|p| p.trim().strip_prefix("filename*=UTF-8''"))
        })
        .and_then(|v| percent_decode_str(v).decode_utf8().ok());
    let name = safe_name(
        extended
            .as_deref()
            .or_else(|| field.file_name())
            .unwrap_or("upload"),
    );
    if !valid_name(&name) {
        return Err(malformed(()));
    }
    let key = format!("file_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let parent = root(&s)?;
    let path = s.state_directory.join("files").join(&key);
    let builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(&path).map_err(unavailable)?;
    let mut pending = Pending {
        path: path.clone(),
        name: name.clone(),
        committed: false,
    };
    let dir = parent.open_child(&key, true).map_err(unavailable)?;
    let mut opts = tokio::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    opts.mode(0o600);
    let mut file = opts.open(path.join(&name)).await.map_err(unavailable)?;
    let max = std::env::var("AGENTSDOCK_MAX_UPLOAD_BYTES")
        .ok()
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(25 * 1024 * 1024 * 1024);
    let mut size = 0u64;
    while let Some(bytes) = field.chunk().await.map_err(malformed)? {
        size = size.saturating_add(bytes.len() as u64);
        if size > max {
            return Err(fail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "file_too_large",
                "Attachment exceeds the configured upload limit.",
            ));
        }
        file.write_all(&bytes).await.map_err(unavailable)?;
    }
    drop(field);
    if form.next_field().await.map_err(malformed)?.is_some() {
        return Err(malformed(()));
    }
    file.flush().await.map_err(unavailable)?;
    file.sync_all().await.map_err(unavailable)?;
    drop(file);
    let meta = json!({"id":key,"session_id":id,"filename":name,"kind":"upload","path":path.join(&name),"size":size,"content_type":media(&name),"created_at":session_creation::timestamp().map_err(unavailable)?});
    tokio::spawn(async move{
        let receipts=s.turn_receipts.as_ref().ok_or_else(||unavailable(()))?;
        let _gate=receipts.lifecycle(&id).await.map_err(unavailable)?;
        session(&s,&id,true).await?;
        dir.write("meta.json",meta.to_string().as_bytes(),None,64*1024).map_err(unavailable)?;
        open(&s,&id,&key)?;
        turn_queue::publish(&s,&id,json!({"type":"file_uploaded","id":uuid::Uuid::new_v4().simple().to_string(),"backend":"codex","ts":meta["created_at"],"file":meta})).await.map_err(unavailable)?;
        pending.committed=true;
        drop(pending);
        Ok(Json(json!({"file":meta})))
    }).await.map_err(unavailable)?
}
async fn serve(
    s: Arc<ServiceState>,
    id: String,
    key: String,
    method: Method,
    headers: HeaderMap,
) -> Result<Response> {
    if !owns(&history(&s, &id).await?, &id, &key) {
        return Err(missing());
    }
    tokio::task::spawn_blocking(move || {
        let (record, file) = open(&s, &id, &key)?;
        let name = record["filename"].as_str().ok_or_else(missing)?;
        let disposition = format!(
            "inline; filename*=UTF-8''{}",
            utf8_percent_encode(name, NON_ALPHANUMERIC)
        );
        let mut response =
            media::stream(file, &media(name), &disposition, true, &method, &headers)?;
        response.headers_mut().insert(
            "Content-Security-Policy",
            "sandbox; default-src 'none'".parse().unwrap(),
        );
        Ok(response)
    })
    .await
    .map_err(unavailable)?
}
async fn download(
    State(s): State<Arc<ServiceState>>,
    Path((id, key)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
) -> Result<Response> {
    serve(s, id, key, method, headers).await
}
async fn legacy(
    State(s): State<Arc<ServiceState>>,
    Path(key): Path<String>,
    RawQuery(raw): RawQuery,
    method: Method,
    headers: HeaderMap,
) -> Result<Response> {
    if !valid_id(&key) {
        return Err(missing());
    }
    let id = if let Some(id) = query(raw).remove("session_id") {
        id
    } else {
        let raw = root(&s)?
            .open_child(&key, true)
            .and_then(|d| d.read("meta.json", 64 * 1024))
            .map_err(|_| missing())?
            .ok_or_else(missing)?;
        let meta: Value = serde_json::from_slice(&raw).map_err(|_| missing())?;
        meta["session_id"].as_str().ok_or_else(missing)?.to_owned()
    };
    serve(s, id, key, method, headers).await
}
async fn link(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    method: Method,
    headers: HeaderMap,
) -> Result<Response> {
    let q = query(raw);
    let target = q
        .get("target")
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .ok_or_else(invalid_path)?;
    let basename = target.rsplit(['/', '\\']).next().unwrap_or("");
    let events = history(&s, &id).await?;
    let mut exact = vec![];
    let mut names = vec![];
    for f in events.iter().filter_map(|e| record(e, &id)) {
        if f["id"] == target || f["path"] == target || f["source_path"] == target {
            exact.push(f)
        }
        if f["filename"] == basename || f["title"] == basename {
            names.push(f)
        }
    }
    let matched = if exact.is_empty() { names } else { exact };
    let key = match matched.as_slice() {
        [f] => f["id"].as_str().ok_or_else(missing)?,
        [] => return Err(missing()),
        _ => {
            return Err(fail(
                StatusCode::CONFLICT,
                "ambiguous_link",
                "More than one file matches this link.",
            ));
        }
    };
    serve(s, id, key.to_owned(), method, headers).await
}
pub(crate) fn prompt(state: &ServiceState, id: &str, request: &Value) -> Result<String> {
    let mut prompt = request["prompt"].as_str().unwrap_or("").to_string();
    if let Some(keys) = request["file_ids"].as_array().filter(|v| !v.is_empty()) {
        prompt.push_str("\n\n[Attached files]\n");
        for key in keys {
            let (file, _) = open(state, id, key.as_str().ok_or_else(missing)?)?;
            prompt.push_str(&format!(
                "- {} ({}, {})\n",
                file["path"].as_str().ok_or_else(missing)?,
                file["filename"].as_str().ok_or_else(missing)?,
                file["content_type"].as_str().ok_or_else(missing)?
            ));
        }
        prompt.push_str("Use these local paths directly when needed.\n");
    }
    Ok(prompt)
}
#[test]
fn uploads_keep_unicode_but_cannot_replace_metadata_or_name_devices() {
    assert_eq!(safe_name("报告 01.md"), "报告 01.md");
    for raw in [
        "..",
        "meta.json",
        "Meta.JSON",
        "COM1.txt",
        "Lpt3",
        "a:b",
        r"sub\name",
        "../name",
    ] {
        let name = safe_name(raw);
        assert_ne!(name, raw);
        assert!(valid_name(&name));
    }
}
