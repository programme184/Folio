//! Workspace file access confined to the selected chat's working directory.
use super::ServiceState;
pub(super) mod absolute;
mod diffs;
mod entry;
pub(super) mod files;
pub(super) mod git;
pub(super) mod intelligence;
pub(crate) mod media;
mod mutation;
pub(crate) mod observe;
pub(super) mod process_logs;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
#[cfg(unix)]
use rustix::fd::OwnedFd;
#[cfg(unix)]
use rustix::fs::{self, AtFlags, Dir, FileType, Mode, OFlags};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(unix)]
use std::{fs::File, io::Write};
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use agentsdock_storage::private_directory::Directory as OwnedFd;
use std::{
    fs::Metadata,
    io::Read,
    path::{Component, PathBuf},
    sync::{Arc, Mutex},
};
#[cfg(windows)]
use windows::*;

const MAX_TEXT: usize = 2 * 1024 * 1024;
const MAX_ENTRIES: usize = 20_000;
#[cfg(unix)]
const READ_FLAGS: OFlags = OFlags::RDONLY
    .union(OFlags::CLOEXEC)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::NONBLOCK);
static WRITES: Mutex<()> = Mutex::new(());
static WORKERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
type Failure = (StatusCode, Json<Value>);
type Result<T> = std::result::Result<T, Failure>;

#[cfg(unix)]
fn modified_ns(meta: &Metadata) -> i64 {
    meta.mtime()
        .saturating_mul(1_000_000_000)
        .saturating_add(meta.mtime_nsec())
}
pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .merge(absolute::file_routes())
        .merge(files::routes())
        .route("/api/sessions/{id}/diffs/{run}", get(diffs::patch))
        .route(
            "/api/sessions/{id}/diffs/{run}/observed-file",
            get(diffs::observed),
        )
        .route("/api/sessions/{id}/workspace", get(info))
        .route(
            "/api/sessions/{id}/workspace/entry",
            axum::routing::post(entry::create)
                .patch(mutation::rename)
                .delete(mutation::delete),
        )
        .route(
            "/api/sessions/{id}/workspace/preview",
            get(media::serve::<true, false>),
        )
        .route(
            "/api/sessions/{id}/workspace/download",
            get(media::serve::<false, false>),
        )
        .route("/api/sessions/{id}/workspace/entries", get(entries))
        .route("/api/sessions/{id}/workspace/search", get(search))
        .route(
            "/api/sessions/{id}/workspace/file",
            get(read)
                .put(write)
                .layer(DefaultBodyLimit::max(MAX_TEXT * 6 + 8192)),
        )
}

// Relative read, edit, preview and creation. Absolute workspace operations
// have separate contracts and are not implied by this version.
const WORKSPACE_VERSION: u8 = 4;
pub fn capability() -> Value {
    #[cfg(windows)]
    if std::env::var("AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW").as_deref() != Ok("1") {
        return json!({"available":false,"required":false,"version":1});
    }
    json!({
        "available": true, "required": false, "version": WORKSPACE_VERSION,
        "max_preview_file_bytes": media::limit(), "preview_media_types": media::types(),
        "max_text_file_bytes": MAX_TEXT, "relative_paths_only": true,
    })
}

fn fail(status: StatusCode, code: &str, message: &str) -> Failure {
    (
        status,
        Json(json!({"detail":{"code":code,"message":message}})),
    )
}

#[cfg(unix)]
fn io_error(error: rustix::io::Errno) -> Failure {
    use rustix::io::Errno;
    match error {
        Errno::NOENT => fail(
            StatusCode::NOT_FOUND,
            "workspace_file_not_found",
            "Workspace path not found.",
        ),
        Errno::LOOP | Errno::ACCESS | Errno::PERM => fail(
            StatusCode::FORBIDDEN,
            "workspace_permission_denied",
            "Workspace access denied.",
        ),
        Errno::NOTDIR | Errno::ISDIR | Errno::NAMETOOLONG => invalid_path(),
        _ => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "workspace_io_error",
            "Could not access workspace path.",
        ),
    }
}

#[cfg(unix)]
fn std_io_error(error: std::io::Error) -> Failure {
    io_error(rustix::io::Errno::from_io_error(&error).unwrap_or(rustix::io::Errno::IO))
}

fn invalid_path() -> Failure {
    fail(
        StatusCode::BAD_REQUEST,
        "invalid_workspace_path",
        "Use a path inside the chat working directory.",
    )
}

fn too_large() -> Failure {
    fail(
        StatusCode::PAYLOAD_TOO_LARGE,
        "workspace_file_too_large",
        "File exceeds the workspace text limit.",
    )
}

fn conflict() -> Failure {
    fail(
        StatusCode::CONFLICT,
        "workspace_revision_conflict",
        "The file changed on disk. Reload it before saving.",
    )
}

fn parts(path: &str) -> Result<Vec<&str>> {
    if path.len() > 4096 || path.contains(['\0', '\\']) || path.starts_with('/') {
        return Err(invalid_path());
    }
    if path.is_empty() {
        return Ok(Vec::new());
    }
    let parts: Vec<_> = path.split('/').collect();
    if parts.len() > 128
        || parts
            .iter()
            .any(|p| p.is_empty() || matches!(*p, "." | "..") || p.len() > 255)
    {
        return Err(invalid_path());
    }
    Ok(parts)
}

#[cfg(unix)]
fn preview_enabled(state: &ServiceState) -> bool {
    state.native_desktop_preview
}
struct Workspace {
    root: PathBuf,
    archived: bool,
}

impl Workspace {
    #[cfg(unix)]
    fn open(&self) -> Result<OwnedFd> {
        // Pin each directory from / so replacing a saved ancestor with a
        // symlink cannot silently relocate the chat's workspace.
        let mut fd =
            fs::open("/", READ_FLAGS | OFlags::DIRECTORY, Mode::empty()).map_err(io_error)?;
        for part in self.root.components() {
            if let Component::Normal(name) = part {
                fd = open_directory(&fd, name)?;
            }
        }
        Ok(fd)
    }

    fn directory(&self, parts: &[&str]) -> Result<OwnedFd> {
        let mut fd = self.open()?;
        for part in parts {
            fd = open_directory(&fd, *part)?;
        }
        Ok(fd)
    }
}

#[cfg(unix)]
fn open_directory(parent: &OwnedFd, name: impl rustix::path::Arg) -> Result<OwnedFd> {
    fs::openat(parent, name, READ_FLAGS | OFlags::DIRECTORY, Mode::empty()).map_err(io_error)
}

async fn with_workspace<F>(state: Arc<ServiceState>, id: String, work: F) -> Response
where
    F: FnOnce(Workspace) -> Result<Value> + Send + 'static,
{
    run_workspace(state, id, move |ws| {
        work(ws).map(|value| Json(value).into_response())
    })
    .await
}

async fn run_workspace<F>(state: Arc<ServiceState>, id: String, work: F) -> Response
where
    F: FnOnce(Workspace) -> Result<Response> + Send + 'static,
{
    let result = async {
        let unavailable = || {
            fail(
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace_unavailable",
                "Workspace temporarily unavailable.",
            )
        };
        if !preview_enabled(&state) || state.ownership.validate().is_err() {
            return Err(unavailable());
        }
        let permit = WORKERS.try_acquire().map_err(|_| unavailable())?;
        let rows = state.sessions.snapshot().await.map_err(|_| unavailable())?;
        let row = rows.records.get(&id).ok_or_else(|| {
            fail(
                StatusCode::NOT_FOUND,
                "session_not_found",
                "Chat not found.",
            )
        })?;
        let root = row["cwd"]
            .as_str()
            .map(PathBuf::from)
            .filter(|p| {
                p.is_absolute()
                    && !p
                        .components()
                        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
            })
            .ok_or_else(unavailable)?;
        let archived = agentsdock_sessions::scalar::truth(&row["archived"]);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            work(Workspace { root, archived })
        })
        .await
        .map_err(|_| unavailable())?
    }
    .await;
    match result {
        Ok(value) => value,
        Err(failure) => failure.into_response(),
    }
}

type Query = std::collections::HashMap<String, String>;

fn query(raw: Option<String>) -> Query {
    form_urlencoded::parse(raw.as_deref().unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

fn number(query: &Query, name: &str, default: usize, min: usize, max: usize) -> Result<usize> {
    query.get(name).map_or(Ok(default), |value| {
        value
            .parse::<usize>()
            .ok()
            .filter(|n| (min..=max).contains(n))
            .ok_or_else(invalid_path)
    })
}

async fn info(State(state): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    with_workspace(state, id, |ws| {
        ws.open()?;
        Ok(json!({
            "root":ws.root,"name":ws.root.file_name().and_then(|name| name.to_str()).unwrap_or("/"),
            "read_only":ws.archived,"capability_version":WORKSPACE_VERSION,"max_text_file_bytes":MAX_TEXT,
            "max_preview_file_bytes":media::limit(),"preview_media_types":media::types(),
        }))
    })
    .await
}

#[cfg(unix)]
fn directory_entries(fd: &OwnedFd, prefix: &str, archived: bool) -> Result<Vec<Value>> {
    let mut entries = Vec::new();
    for (index, item) in Dir::read_from(fd).map_err(io_error)?.enumerate() {
        if index >= MAX_ENTRIES + 2 {
            return Err(fail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "workspace_directory_too_large",
                "Workspace directory has too many entries.",
            ));
        }
        let item = item.map_err(io_error)?;
        let c_name = item.file_name();
        let Ok(name) = c_name.to_str() else {
            continue;
        };
        if matches!(name, "." | "..") || name.contains('\\') {
            continue;
        }
        let meta = match fs::statat(fd, c_name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat) => stat,
            Err(rustix::io::Errno::NOENT) => continue,
            Err(error) => return Err(io_error(error)),
        };
        let kind = match FileType::from_raw_mode(meta.st_mode) {
            FileType::RegularFile => "file",
            FileType::Directory => "directory",
            FileType::Symlink => "symlink",
            _ => continue,
        };
        let path = if prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{prefix}/{name}")
        };
        let mtime_ns = i128::from(meta.st_mtime) * 1_000_000_000 + i128::from(meta.st_mtime_nsec);
        entries.push(json!({
            "name":name,"path":path,"kind":kind,"hidden":name.starts_with('.'),
            "size":(kind=="file").then_some(meta.st_size),
        "revision":entry::revision(meta.st_dev,meta.st_ino,meta.st_size,mtime_ns),
            "mtime_ns":i64::try_from(mtime_ns).ok(),
            "writable":kind=="file" && !archived && meta.st_nlink==1 && meta.st_mode & 0o222 != 0,
        }));
    }
    entries.sort_by_cached_key(|entry| {
        let name = entry["name"].as_str().expect("workspace entry name");
        (
            entry["kind"] != "directory",
            name.to_lowercase(),
            name.to_owned(),
        )
    });
    Ok(entries)
}

async fn entries(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |ws| list_files(ws, query(raw))).await
}
fn list_files(ws: Workspace, q: Query) -> Result<Value> {
    let path = q.get("path").map_or("", String::as_str);
    let offset = number(&q, "offset", 0, 0, usize::MAX)?;
    let limit = number(&q, "limit", 500, 1, 1000)?;
    let fd = ws.directory(&parts(path)?)?;
    let entries = directory_entries(&fd, path, ws.archived)?;
    let total = entries.len();
    let entries: Vec<_> = entries.into_iter().skip(offset).take(limit).collect();
    Ok(
        json!({"root":ws.root,"path":path,"entries":entries,"total":total,"offset":offset,"limit":limit,"has_more":offset.saturating_add(entries.len())<total}),
    )
}

async fn search(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, |ws| {
        let q = query(raw);
        let query = q.get("q").map_or("", String::as_str);
        if query.len() > 500 {
            return Err(invalid_path());
        }
        let limit = number(&q, "limit", 100, 1, 200)?;
        search_files(&ws, query, limit)
    })
    .await
}

fn search_files(ws: &Workspace, query: &str, limit: usize) -> Result<Value> {
    use agentsdock_sessions::scalar::casefold;
    use std::time::{Duration, Instant};
    let needle = casefold(query.trim());
    let segment = format!("/{needle}");
    let mut paths = std::collections::VecDeque::from([String::new()]);
    let mut scanned = 0usize;
    let mut hits = Vec::new();
    let mut truncated = false;
    let start = Instant::now();
    let seconds = std::env::var("AGENTSDOCK_WORKSPACE_SEARCH_MAX_SECONDS")
        .ok()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(2.0);
    let timeout = Duration::try_from_secs_f64(seconds.max(0.1)).unwrap_or(Duration::MAX);
    #[cfg(target_os = "macos")]
    let private = std::env::var_os("HOME")
        .and_then(|p| PathBuf::from(p).canonicalize().ok())
        .map(|home| {
            [
                "Library",
                "Music",
                "Pictures",
                "Movies",
                "Desktop",
                "Documents",
                "Downloads",
                ".Trash",
            ]
            .map(|p| casefold(&home.join(p).to_string_lossy()))
        });
    'scan: while let Some(directory) = paths.pop_front() {
        if start.elapsed() >= timeout {
            truncated = true;
            break;
        }
        let listing = parts(&directory)
            .and_then(|p| ws.directory(&p))
            .and_then(|fd| directory_entries(&fd, &directory, ws.archived));
        let mut entries = match listing {
            Ok(list) => list,
            Err(e) if directory.is_empty() => return Err(e),
            Err(_) => {
                truncated = true;
                continue;
            }
        };
        entries.sort_by_cached_key(|e| casefold(e["name"].as_str().unwrap()));
        for entry in entries {
            if scanned == MAX_ENTRIES || (scanned.is_multiple_of(128) && start.elapsed() >= timeout)
            {
                truncated = true;
                break 'scan;
            }
            let path = entry["path"].as_str().unwrap();
            #[cfg(target_os = "macos")]
            if private
                .as_ref()
                .is_some_and(|dirs| dirs.contains(&casefold(&ws.root.join(path).to_string_lossy())))
            {
                continue;
            }
            scanned += 1;
            if entry["kind"] == "directory" {
                if !matches!(
                    entry["name"].as_str(),
                    Some(
                        ".git"
                            | ".hg"
                            | ".svn"
                            | ".cache"
                            | ".next"
                            | ".turbo"
                            | ".venv"
                            | "__pycache__"
                            | "DerivedData"
                            | "build"
                            | "dist"
                            | "node_modules"
                            | "target"
                            | "venv"
                    )
                ) {
                    paths.push_back(path.to_owned());
                }
                continue;
            }
            if entry["kind"] != "file" {
                continue;
            }
            let lower = casefold(path);
            if !lower.contains(&needle) {
                continue;
            }
            let name = lower.rsplit('/').next().unwrap();
            let rank = if needle.is_empty() || name == needle {
                0
            } else if name.starts_with(&needle) {
                1
            } else if lower.contains(&segment) {
                2
            } else if name.contains(&needle) {
                3
            } else {
                4
            };
            hits.push(((rank, path.chars().count(), lower), entry));
            if needle.is_empty() && hits.len() > limit {
                break 'scan;
            }
        }
    }
    hits.sort_by(|a, b| a.0.cmp(&b.0));
    truncated |= hits.len() > limit;
    let entries: Vec<_> = hits.into_iter().take(limit).map(|(_, item)| item).collect();
    Ok(
        json!({"root":ws.root,"query":query,"entries":entries,"scanned":scanned,"limit":limit,"truncated":truncated}),
    )
}

struct TextFile {
    metadata: Metadata,
    text: String,
    revision: String,
}

fn open_file(parent: &OwnedFd, name: &str) -> Result<std::fs::File> {
    #[cfg(windows)]
    let file = parent.open_regular(name).map_err(std_io_error)?;
    #[cfg(unix)]
    let file = File::from(fs::openat(parent, name, READ_FLAGS, Mode::empty()).map_err(io_error)?);
    Ok(file)
}
impl TextFile {
    fn open(parent: &OwnedFd, name: &str) -> Result<Self> {
        Self::from_file(open_file(parent, name)?)
    }
    fn from_file(file: std::fs::File) -> Result<Self> {
        #[cfg(windows)]
        let (volume, index) =
            agentsdock_storage::private_directory::identity(&file).map_err(std_io_error)?;
        let metadata = file.metadata().map_err(std_io_error)?;
        if !metadata.is_file() {
            return Err(invalid_path());
        }
        if metadata.len() > MAX_TEXT as u64 {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        file.take(MAX_TEXT as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(std_io_error)?;
        if bytes.len() > MAX_TEXT {
            return Err(too_large());
        }
        let mut digest = Sha256::new();
        #[cfg(windows)]
        {
            digest.update(volume.to_le_bytes());
            digest.update(index.to_le_bytes());
            digest.update(modified_ns(&metadata).to_le_bytes());
        }
        #[cfg(unix)]
        {
            digest.update(metadata.dev().to_le_bytes());
            digest.update(metadata.ino().to_le_bytes());
            digest.update(metadata.ctime().to_le_bytes());
            digest.update(metadata.ctime_nsec().to_le_bytes());
        }
        digest.update(&bytes);
        let revision = format!("{:x}", digest.finalize());
        let text = String::from_utf8(bytes)
            .ok()
            .filter(|s| !s.contains('\0'))
            .ok_or_else(|| {
                fail(
                    StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "workspace_binary_file",
                    "This workspace file is not UTF-8 text.",
                )
            })?;
        Ok(Self {
            metadata,
            text,
            revision,
        })
    }

    fn writable(&self) -> bool {
        #[cfg(windows)]
        {
            !self.metadata.permissions().readonly()
        }
        #[cfg(unix)]
        {
            self.metadata.nlink() == 1 && self.metadata.mode() & 0o222 != 0
        }
    }

    fn response(&self, ws: &Workspace, path: &str, name: &str) -> Value {
        json!({
            "root":ws.root,"path":path,"name":name,"content":self.text,"revision":self.revision,
            "size":self.text.len(),"mtime_ns":modified_ns(&self.metadata),
            "writable":!ws.archived && self.writable(),"scope":"workspace",
        })
    }
}

async fn read(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |ws| {
        read_file(ws, query(raw).get("path").map_or("", String::as_str))
    })
    .await
}
fn read_file(ws: Workspace, path: &str) -> Result<Value> {
    let parts = parts(path)?;
    let (name, dirs) = parts.split_last().ok_or_else(invalid_path)?;
    let fd = ws.directory(dirs)?;
    Ok(TextFile::open(&fd, name)?.response(&ws, path, name))
}

async fn write(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    with_workspace(state, id, move |ws| write_file(ws, body)).await
}
fn write_file(ws: Workspace, body: Value) -> Result<Value> {
    if ws.archived {
        return Err(fail(
            StatusCode::CONFLICT,
            "workspace_read_only",
            "Archived chats have read-only workspaces.",
        ));
    }
    let path = body["path"].as_str().ok_or_else(invalid_path)?;
    let parts = parts(path)?;
    let (name, dirs) = parts.split_last().ok_or_else(invalid_path)?;
    let expected = body["expected_revision"]
        .as_str()
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(conflict)?;
    let text = body["content"]
        .as_str()
        .filter(|s| !s.contains('\0'))
        .ok_or_else(invalid_path)?;
    if text.len() > MAX_TEXT {
        return Err(too_large());
    }
    let _guard = WRITES.lock().expect("workspace writer");
    let fd = ws.directory(dirs)?;
    let old = TextFile::open(&fd, name)?;
    if !old.revision.eq_ignore_ascii_case(expected) {
        return Err(conflict());
    }
    if !old.writable() {
        return Err(fail(
            StatusCode::FORBIDDEN,
            "workspace_read_only",
            "This file cannot be replaced safely.",
        ));
    }
    #[cfg(windows)]
    {
        fd.replace_text(name, text.as_bytes(), || {
            TextFile::open(&fd, name).is_ok_and(|f| f.writable() && f.revision == old.revision)
        })
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::WouldBlock {
                conflict()
            } else {
                std_io_error(e)
            }
        })?;
        Ok(TextFile::open(&fd, name)?.response(&ws, path, name))
    }
    #[cfg(unix)]
    {
        let temp = format!(".agentsdock-{}.tmp", uuid::Uuid::new_v4().simple());
        let mut file = File::from(
            fs::openat(
                &fd,
                &temp,
                OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL,
                Mode::RUSR | Mode::WUSR,
            )
            .map_err(io_error)?,
        );
        let result = (|| {
            file.write_all(text.as_bytes()).map_err(std_io_error)?;
            let created = file.metadata().map_err(std_io_error)?;
            if (created.uid(), created.gid()) != (old.metadata.uid(), old.metadata.gid()) {
                fs::fchown(
                    &file,
                    Some(rustix::process::Uid::from_raw(old.metadata.uid())),
                    Some(rustix::process::Gid::from_raw(old.metadata.gid())),
                )
                .map_err(io_error)?;
            }
            let mode = Mode::from_raw_mode((old.metadata.mode() & 0o777) as _);
            fs::fchmod(&file, mode).map_err(io_error)?;
            file.sync_all().map_err(std_io_error)?;
            let latest = TextFile::open(&fd, name)?;
            if !latest.writable()
                || latest.revision != old.revision
                || (
                    latest.metadata.dev(),
                    latest.metadata.ino(),
                    latest.metadata.ctime(),
                    latest.metadata.ctime_nsec(),
                ) != (
                    old.metadata.dev(),
                    old.metadata.ino(),
                    old.metadata.ctime(),
                    old.metadata.ctime_nsec(),
                )
            {
                return Err(conflict());
            }
            fs::renameat(&fd, &temp, &fd, *name).map_err(io_error)?;
            fs::fsync(&fd).map_err(io_error)?;
            Ok(TextFile::open(&fd, name)?.response(&ws, path, name))
        })();
        if result.is_err() {
            let _ = fs::unlinkat(&fd, &temp, AtFlags::empty());
        }
        result
    }
}
