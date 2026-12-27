use super::*;
use std::{io::ErrorKind, os::windows::fs::MetadataExt, path::Prefix};

pub(super) fn preview_enabled(_: &ServiceState) -> bool {
    std::env::var("AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW").as_deref() == Ok("1")
}
pub(super) fn std_io_error(e: std::io::Error) -> Failure {
    match e.kind() {
        ErrorKind::NotFound => fail(
            StatusCode::NOT_FOUND,
            "workspace_file_not_found",
            "Workspace path not found.",
        ),
        ErrorKind::PermissionDenied => fail(
            StatusCode::FORBIDDEN,
            "workspace_permission_denied",
            "Workspace access denied.",
        ),
        ErrorKind::Other | ErrorKind::InvalidInput => invalid_path(),
        _ => fail(
            StatusCode::INTERNAL_SERVER_ERROR,
            "workspace_io_error",
            "Could not access workspace path.",
        ),
    }
}
pub(super) fn modified_ns(m: &Metadata) -> i64 {
    m.last_write_time()
        .saturating_sub(116444736000000000)
        .saturating_mul(100)
        .min(i64::MAX as u64) as i64
}
impl Workspace {
    pub(super) fn open(&self) -> Result<OwnedFd> {
        let mut components = self.root.components();
        let Some(Component::Prefix(p)) = components.next() else {
            return Err(invalid_path());
        };
        if !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
            || components.next() != Some(Component::RootDir)
        {
            return Err(invalid_path());
        }
        let mut root = PathBuf::from(p.as_os_str());
        root.push("\\");
        let mut dir = OwnedFd::open(&root, false).map_err(std_io_error)?;
        for part in components {
            let Component::Normal(name) = part else {
                return Err(invalid_path());
            };
            dir = dir
                .open_child(name.to_str().ok_or_else(invalid_path)?, false)
                .map_err(std_io_error)?;
        }
        Ok(dir)
    }
}
pub(super) fn open_directory(parent: &OwnedFd, name: &str) -> Result<OwnedFd> {
    parent.open_child(name, false).map_err(std_io_error)
}
pub(super) fn directory_entries(fd: &OwnedFd, prefix: &str, archived: bool) -> Result<Vec<Value>> {
    let mut entries = Vec::new();
    for (i, item) in fd.read_entries().map_err(std_io_error)?.enumerate() {
        if i >= MAX_ENTRIES {
            return Err(fail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "workspace_directory_too_large",
                "Workspace directory has too many entries.",
            ));
        }
        let item = item.map_err(std_io_error)?;
        let Ok(name) = item.file_name().into_string() else {
            continue;
        };
        let meta = item.metadata().map_err(std_io_error)?;
        let kind = if meta.file_attributes() & 0x400 != 0 {
            "symlink"
        } else if meta.is_dir() {
            "directory"
        } else if meta.is_file() {
            "file"
        } else {
            continue;
        };
        let path = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        entries.push(json!({"name":name,"path":path,"kind":kind,"hidden":name.starts_with('.')||meta.file_attributes()&2!=0,
        "revision":entry::windows_revision(&meta),"size":(kind=="file").then_some(meta.len()),"mtime_ns":modified_ns(&meta),
        "writable":kind=="file" && !archived && !meta.permissions().readonly() && fd.open_regular(&name).is_ok()}));
    }
    entries.sort_by_cached_key(|e| {
        (
            e["kind"] != "directory",
            e["name"].as_str().unwrap().to_lowercase(),
        )
    });
    Ok(entries)
}
