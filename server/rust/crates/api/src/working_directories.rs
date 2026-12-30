//! Read-only server-local completion for the new-chat working directory.
use super::ServiceState;
use agentsdock_sessions::scalar::{casefold, trim};
use axum::{
    Json,
    extract::{RawQuery, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
#[cfg(unix)]
use std::path::Path;
use std::{collections::HashMap, fs, io::ErrorKind, sync::Arc};
use tokio::sync::Semaphore;

const MAX_LIMIT: usize = 50;
const SCAN_LIMIT: usize = 5_000;
static SCANS: Semaphore = Semaphore::const_new(8);

pub async fn complete(
    State(state): State<Arc<ServiceState>>,
    RawQuery(query): RawQuery,
) -> Response {
    if state.ownership.validate().is_err() {
        return error(StatusCode::SERVICE_UNAVAILABLE, "state ownership changed");
    }
    let query = query.unwrap_or_default();
    let query: HashMap<_, _> = form_urlencoded::parse(query.as_bytes()).collect();
    let raw = query.get("path").map_or("", |value| value.as_ref());
    let path_limit = setting("WORKSPACE_PATH_MAX_CHARS")
        .and_then(|value| value.parse().ok())
        .unwrap_or(4096);
    if raw.chars().count() > path_limit {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "working directory path is too long",
        );
    }
    let limit = query
        .get("limit")
        .map_or(Some(24), |value| value.parse().ok());
    let Some(limit) = limit.filter(|limit| (1..=MAX_LIMIT).contains(limit)) else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "limit must be between 1 and 50",
        );
    };
    if query
        .get("remote_host")
        .is_some_and(|value| !value.is_empty())
    {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "native remote directory completion is unavailable",
        );
    }
    let raw = trim(raw);
    if raw.contains('\0') {
        return error(
            StatusCode::BAD_REQUEST,
            "working directory paths cannot contain NUL bytes",
        );
    }
    #[cfg(windows)]
    if raw.replace('/', "\\").starts_with("\\\\") {
        return error(StatusCode::BAD_REQUEST, "Use a local drive path.");
    }
    let Ok(permit) = SCANS.try_acquire() else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "directory completion is busy",
        );
    };
    let raw = raw.to_owned();
    match tokio::task::spawn_blocking(move || {
        let _permit = permit;
        scan(&raw, limit)
    })
    .await
    {
        Ok(body) => Json(body).into_response(),
        Err(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "directory completion failed",
        ),
    }
}

fn error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({"detail":message}))).into_response()
}

fn setting(suffix: &str) -> Option<String> {
    ["AGENTSDOCK", "ZENITHBOT"].iter().find_map(|prefix| {
        std::env::var(format!("{prefix}_{suffix}"))
            .ok()
            .filter(|v| !v.is_empty())
    })
}

#[cfg(unix)]
fn expand_home(path: &str, home: &str) -> String {
    let Some(path_tail) = path.strip_prefix('~') else {
        return path.into();
    };
    let (user, tail) = path_tail.split_once('/').unwrap_or((path_tail, ""));
    let expanded = if user.is_empty() {
        Some(home.to_owned())
    } else {
        user_home(user)
    };
    match expanded {
        Some(expanded) if tail.is_empty() => expanded,
        Some(expanded) => format!("{}/{tail}", expanded.trim_end_matches('/')),
        None => path.into(),
    }
}

#[cfg(unix)]
fn user_home(name: &str) -> Option<String> {
    use std::ffi::{CStr, CString};
    let name = CString::new(name).ok()?;
    let mut record = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut result = std::ptr::null_mut();
    let mut buf = vec![0; 64 * 1024];
    // SAFETY: the name is NUL terminated and the outputs and buffer are valid
    // for this call. Copy the password record's directory before buf drops.
    unsafe {
        if libc::getpwnam_r(
            name.as_ptr(),
            record.as_mut_ptr(),
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        ) != 0
            || result.is_null()
            || (*result).pw_dir.is_null()
        {
            return None;
        }
        CStr::from_ptr((*result).pw_dir)
            .to_str()
            .ok()
            .map(str::to_owned)
    }
}

#[cfg(unix)]
fn resolve(raw: &str) -> (String, String, String, bool) {
    let home = std::env::home_dir()
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or_else(|| "/tmp".into());
    let configured = setting("AGENT_CWD").map(|path| expand_home(&path, &home));
    let default = configured
        .as_deref()
        .filter(|path| Path::new(path).is_dir())
        .or_else(|| Path::new(&home).is_dir().then_some(home.as_str()))
        .unwrap_or("/tmp");
    let expanded = if raw.is_empty() {
        default.to_owned()
    } else {
        expand_home(raw, &home)
    };
    let source = if expanded.starts_with('/') || raw.is_empty() {
        expanded
    } else {
        format!("{default}/{expanded}")
    };
    let normalized = normalize(&source);
    let exists = Path::new(&normalized).is_dir();
    let (base, prefix) = if exists {
        (normalized.as_str(), "")
    } else {
        normalized
            .rsplit_once('/')
            .map_or(("/", normalized.as_str()), |(base, prefix)| {
                (
                    if base.is_empty() {
                        "/"
                    } else if base == "/" && normalized.starts_with("//") {
                        "//"
                    } else {
                        base
                    },
                    prefix,
                )
            })
    };
    (
        normalized.clone(),
        base.to_owned(),
        prefix.to_owned(),
        exists,
    )
}

#[cfg(windows)]
fn resolve(raw: &str) -> (String, String, String, bool) {
    use std::path::PathBuf;
    let home = std::env::home_dir().unwrap_or_else(std::env::temp_dir);
    let default = setting("AGENT_CWD")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(|| home.clone());
    let input = raw.replace('/', "\\");
    let path = match input.as_str() {
        "" => default,
        "~" => home,
        value if value.starts_with("~\\") => home.join(&value[2..]),
        value
            if value.len() == 2
                && value.as_bytes()[0].is_ascii_alphabetic()
                && value.ends_with(':') =>
        {
            PathBuf::from(format!("{value}\\"))
        }
        value => default.join(value),
    };
    let resolved = std::path::absolute(&path).unwrap_or(path);
    let name = resolved.to_string_lossy().into_owned();
    if resolved.is_dir() {
        return (name.clone(), name, String::new(), true);
    }
    let base = resolved
        .parent()
        .unwrap_or(&resolved)
        .to_string_lossy()
        .into_owned();
    let prefix = resolved
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    (name, base, prefix, false)
}

fn scan(raw: &str, limit: usize) -> Value {
    let (normalized, base, prefix, exists) = resolve(raw);
    let mut candidates = Vec::new();
    let mut truncated = false;
    let mut message = None;
    match fs::read_dir(&base) {
        Ok(entries) => {
            let folded_prefix = casefold(&prefix);
            for (index, entry) in entries.enumerate() {
                if index == SCAN_LIMIT {
                    truncated = true;
                    break;
                }
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(error) => {
                        message = Some(scan_error(error.kind()));
                        candidates.clear();
                        break;
                    }
                };
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !prefix.starts_with('.') && name.starts_with('.') {
                    continue;
                }
                let folded = casefold(&name);
                if !folded.starts_with(&folded_prefix) {
                    continue;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                if kind.is_dir() || (kind.is_symlink() && entry.path().is_dir()) {
                    candidates.push((folded, name, kind.is_symlink()));
                }
            }
        }
        Err(error) => message = Some(scan_error(error.kind())),
    }
    candidates.sort_unstable();
    truncated |= candidates.len() > limit;
    let suggestions: Vec<_> = candidates
        .into_iter()
        .take(limit)
        .map(|(_, name, symlink)| {
            let slash = std::path::MAIN_SEPARATOR_STR;
            let separator = if base.ends_with(slash) { "" } else { slash };
            json!({"name":name,"path":format!("{base}{separator}{name}{slash}"),"symlink":symlink})
        })
        .collect();
    let response = json!({"input":raw,"resolved_path":normalized,"exists":exists,"base_path":base,
        "suggestions":suggestions,"truncated":truncated,"message":message});
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetLogicalDrives() -> u32;
        }
        // SAFETY: this API takes no pointers and returns a drive bitmask.
        let mask = unsafe { GetLogicalDrives() };
        let mut response = response;
        response["drives"] = json!(
            (b'A'..=b'Z')
                .filter(|d| mask & (1u32 << (d - b'A')) != 0)
                .map(|d| format!("{}:{}", d as char, std::path::MAIN_SEPARATOR))
                .collect::<Vec<_>>()
        );
        response
    }
    #[cfg(not(windows))]
    response
}

#[cfg(unix)]
fn normalize(path: &str) -> String {
    let root = if path.starts_with("//") && !path.starts_with("///") {
        "//"
    } else if path.starts_with('/') {
        "/"
    } else {
        ""
    };
    let mut components = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => (),
            ".." if components.last().is_some_and(|last| *last != "..") => {
                components.pop();
            }
            ".." if !root.is_empty() => (),
            part => components.push(part),
        }
    }
    if root.is_empty() && components.is_empty() {
        ".".into()
    } else {
        format!("{root}{}", components.join("/"))
    }
}

fn scan_error(kind: ErrorKind) -> &'static str {
    match kind {
        ErrorKind::NotFound => "Parent directory not found.",
        ErrorKind::NotADirectory => "Parent path is not a directory.",
        ErrorKind::PermissionDenied => "Permission denied while reading this directory.",
        _ => "This directory could not be read.",
    }
}
