//! Local import ownership spans stopped instances and parked provider IDs.
use super::*;
use std::fs::{File, Metadata};
use std::io::{self, Read};
pub(super) type Keys = HashSet<(String, String)>;
fn bad() -> io::Error {
    io::Error::other("unsafe local history metadata")
}
pub(super) fn safe(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 == 0
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: getuid has no pointer arguments or side effects.
        !meta.is_symlink() && meta.uid() == unsafe { libc::getuid() } && meta.mode() & 0o022 == 0
    }
}
pub(super) fn checked(root: &Path, path: &Path) -> io::Result<()> {
    if !root.is_absolute()
        || !path.starts_with(root)
        || path
            .components()
            .any(|v| matches!(v, std::path::Component::ParentDir))
    {
        return Err(bad());
    }
    let mut part = root.to_path_buf();
    if !safe(&part.symlink_metadata()?) {
        return Err(bad());
    }
    for component in path.strip_prefix(root).map_err(|_| bad())?.iter() {
        part.push(component);
        if !safe(&part.symlink_metadata()?) {
            return Err(bad());
        }
    }
    Ok(())
}
pub(super) fn open(root: &Path, path: &Path) -> io::Result<File> {
    checked(root, path)?;
    #[cfg(windows)]
    let file = agentsdock_storage::private_directory::Directory::open(
        path.parent().ok_or_else(bad)?,
        false,
    )?
    .open_read(path.file_name().and_then(|s| s.to_str()).ok_or_else(bad)?)?;
    #[cfg(unix)]
    let file = {
        use rustix::fs::{Mode, OFlags, open, openat};
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let mut dir = open(root, flags | OFlags::DIRECTORY, Mode::empty())?;
        for c in path
            .parent()
            .ok_or_else(bad)?
            .strip_prefix(root)
            .map_err(|_| bad())?
            .iter()
        {
            dir = openat(&dir, c, flags | OFlags::DIRECTORY, Mode::empty())?;
        }
        File::from(openat(
            dir,
            path.file_name().ok_or_else(bad)?,
            flags,
            Mode::empty(),
        )?)
    };
    let meta = file.metadata()?;
    if !meta.is_file() || !safe(&meta) {
        return Err(bad());
    }
    Ok(file)
}
pub(super) fn bytes(root: &Path, path: &Path, max: usize) -> io::Result<Vec<u8>> {
    let file = open(root, path)?;
    let meta = file.metadata()?;
    if meta.len() > max as u64 {
        return Err(bad());
    }
    let mut buf = Vec::new();
    (&file).take(max as u64 + 1).read_to_end(&mut buf)?;
    let end = file.metadata()?;
    if buf.len() as u64 != meta.len()
        || end.len() != meta.len()
        || end.modified()? != meta.modified()?
    {
        return Err(bad());
    }
    Ok(buf)
}
fn optional(root: &Path, path: &Path, max: usize) -> io::Result<Option<Vec<u8>>> {
    match bytes(root, path, max) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
pub(super) fn claim(keys: &mut Keys, row: &Value, default: &str) {
    let active = row["backend"]
        .as_str()
        .filter(|b| !b.is_empty())
        .unwrap_or(default)
        .trim()
        .to_ascii_lowercase();
    for (backend, field) in [
        ("claude", "claude_session_id"),
        ("codex", "codex_thread_id"),
        ("opencode", "opencode_session_id"),
        ("cursor", "cursor_session_id"),
        ("gemini", "gemini_session_id"),
    ] {
        let id = row[field]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                if active != backend {
                    return None;
                }
                row["provider_session_id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| row["session_id"].as_str())
            });
        if let Some(id) = id.map(str::trim).filter(|s| !s.is_empty()) {
            keys.insert((backend.into(), id.into()));
        }
    }
}
fn name(s: &str) -> io::Result<String> {
    if s.len() > 32
        || !s.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        || !s
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(bad());
    }
    Ok(s.to_owned())
}
fn instances(home: &Path) -> io::Result<HashSet<String>> {
    let mut names = HashSet::new();
    if let Some(raw) = optional(
        home,
        &home.join(".config/agents-server-manager/instances.json"),
        1024 * 1024,
    )? {
        let v: Value = serde_json::from_slice(&raw)?;
        if v["version"] != 1 {
            return Err(bad());
        }
        for (id, row) in v["instances"].as_object().ok_or_else(bad)? {
            let id = name(id)?;
            if row
                .as_object()
                .ok_or_else(bad)?
                .keys()
                .any(|k| !matches!(k.as_str(), "status" | "port"))
                || row
                    .get("port")
                    .is_some_and(|v| !v.as_u64().is_some_and(|p| (1..=65535).contains(&p)))
            {
                return Err(bad());
            }
            match row["status"].as_str() {
                Some("removed") => {}
                Some("installed" | "pending" | "failed") => {
                    names.insert(id);
                }
                _ => return Err(bad()),
            }
        }
    }
    for p in [
        ".config/agents-server/env",
        ".config/systemd/user/agents-server.service",
        "Library/LaunchAgents/com.agentsdock.server.plist",
    ] {
        if home.join(p).try_exists()? {
            names.insert("default".into());
        }
    }
    #[cfg(windows)]
    if home.join(".agentsdock/sessions.json").try_exists()? {
        names.insert("default".into());
    }
    let dir = home.join(".config/agents-server-instances");
    if dir.try_exists()? {
        checked(home, &dir)?;
        for entry in dir.read_dir()? {
            let entry = entry?;
            let id = name(entry.file_name().to_str().ok_or_else(bad)?)?;
            checked(home, &entry.path())?;
            if entry.path().join("env").try_exists()? {
                names.insert(id);
            }
            if names.len() > 256 {
                return Err(bad());
            }
        }
    }
    if names.len() > 256 {
        return Err(bad());
    }
    Ok(names)
}
fn config(home: &Path, path: &Path) -> io::Result<HashMap<String, String>> {
    let mut out = HashMap::new();
    if let Some(bytes) = optional(home, path, 1024 * 1024)? {
        for line in std::str::from_utf8(&bytes).map_err(|_| bad())?.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            if !matches!(
                k,
                "AGENTSDOCK_STATE_DIR"
                    | "AGENTS_SERVER_STATE_DIR"
                    | "ZENITHBOT_AGENT_DIR"
                    | "AGENTSDOCK_BACKEND"
                    | "ZENITHBOT_BACKEND"
            ) {
                continue;
            }
            let value = if cfg!(windows) && Path::new(v).is_absolute() {
                v.to_owned()
            } else {
                let mut values = shlex::split(v).ok_or_else(bad)?;
                if values.len() == 1 {
                    values.remove(0)
                } else {
                    v.into()
                }
            };
            if !value.is_empty() {
                out.insert(k.into(), value);
            }
        }
    }
    Ok(out)
}
pub(super) fn extend(keys: &mut Keys, home: &Path, state: &Path) -> io::Result<()> {
    let mut budget = 128 * 1024 * 1024usize;
    for id in instances(home)? {
        let (env, standard) = if id == "default" {
            (
                home.join(".config/agents-server/env"),
                home.join(".agentsdock"),
            )
        } else {
            (
                home.join(".config/agents-server-instances")
                    .join(&id)
                    .join("env"),
                home.join(".agentsdock-instances").join(&id),
            )
        };
        let settings = config(home, &env)?;
        let dir = [
            "AGENTSDOCK_STATE_DIR",
            "AGENTS_SERVER_STATE_DIR",
            "ZENITHBOT_AGENT_DIR",
        ]
        .iter()
        .find_map(|k| settings.get(*k))
        .map(PathBuf::from)
        .unwrap_or_else(|| standard.clone());
        if (id != "default" && dir != standard)
            || !dir.is_absolute()
            || dir
                .components()
                .any(|v| matches!(v, std::path::Component::ParentDir))
        {
            return Err(bad());
        }
        if dir == state
            || dir
                .canonicalize()
                .is_ok_and(|p| state.canonicalize().is_ok_and(|s| s == p))
        {
            continue;
        }
        if dir == home {
            return Err(bad());
        }
        let Some(raw) = optional(
            home,
            &dir.join("sessions.json"),
            budget.min(64 * 1024 * 1024),
        )?
        else {
            continue;
        };
        budget -= raw.len();
        let default = settings
            .get("AGENTSDOCK_BACKEND")
            .or_else(|| settings.get("ZENITHBOT_BACKEND"))
            .map_or("claude", String::as_str);
        let index: Value = serde_json::from_slice(&raw)?;
        for row in index.as_object().ok_or_else(bad)?.values() {
            if !row.is_object() {
                return Err(bad());
            }
            claim(keys, row, default);
        }
    }
    let path = state.join("side_chats.sqlite3");
    if path.try_exists()? {
        checked(state, &path)?;
        let db = readonly(&path).ok_or_else(bad)?;
        if db
            .table_exists(None, "provider_threads")
            .map_err(|_| bad())?
        {
            let mut q = db
                .prepare("SELECT thread FROM provider_threads")
                .map_err(|_| bad())?;
            for row in q
                .query_map([], |r| r.get::<_, String>(0))
                .map_err(|_| bad())?
            {
                keys.insert(("codex".into(), row.map_err(|_| bad())?));
            }
        }
    }
    Ok(())
}
