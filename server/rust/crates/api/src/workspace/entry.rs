use super::*;

pub(super) async fn create(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    with_workspace(state, id, move |ws| create_entry(ws, body)).await
}
pub(super) fn create_entry(ws: Workspace, body: Value) -> Result<Value> {
    if ws.archived {
        return Err(fail(
            StatusCode::CONFLICT,
            "workspace_read_only",
            "Archived chats cannot edit files.",
        ));
    }
    let path = body["path"].as_str().ok_or_else(invalid_path)?;
    let parts = parts(path)?;
    let (name, dirs) = parts.split_last().ok_or_else(invalid_path)?;
    let kind = body["kind"].as_str().unwrap_or_default();
    if !matches!(kind, "directory" | "file") {
        return Err(fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_workspace_entry_kind",
            "Expected file or directory.",
        ));
    }
    let _guard = WRITES.lock().expect("workspace writer");
    let parent = ws.directory(dirs)?;
    let handle = create_new(&parent, name, kind == "directory").map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            fail(
                StatusCode::CONFLICT,
                "workspace_entry_exists",
                "Workspace entry already exists.",
            )
        } else {
            std_io_error(error)
        }
    })?;
    let meta = handle.metadata().map_err(std_io_error)?;
    if meta.is_dir() != (kind == "directory") || meta.is_file() != (kind == "file") {
        return Err(conflict());
    }
    #[cfg(unix)]
    {
        let visible = fs::statat(&parent, *name, AtFlags::SYMLINK_NOFOLLOW).map_err(io_error)?;
        let opened = fs::fstat(&handle).map_err(io_error)?;
        if visible.st_dev != opened.st_dev || visible.st_ino != opened.st_ino {
            return Err(conflict());
        }
        fs::fsync(&parent).map_err(io_error)?;
    }
    #[cfg(unix)]
    let rev = revision(
        meta.dev(),
        meta.ino(),
        meta.len(),
        modified_ns(&meta) as i128,
    );
    #[cfg(windows)]
    let rev = windows_revision(&meta);
    let mut result = json!({"root":ws.root,"entry":{"name":name,"kind":kind,"path":path,
            "size":meta.is_file().then_some(meta.len()),"mtime_ns":modified_ns(&meta),"hidden":name.starts_with('.'),
            "writable":meta.is_file() && !meta.permissions().readonly(),"revision":rev}});
    if meta.is_file() {
        let text = TextFile::from_file(handle)?;
        result["file"] = text.response(&ws, path, name);
    }
    Ok(result)
}

#[cfg(unix)]
pub(super) fn revision(
    dev: impl std::fmt::Display,
    ino: impl std::fmt::Display,
    len: impl std::fmt::Display,
    mtime: i128,
) -> String {
    format!("{:x}", Sha256::digest(format!("{dev}:{ino}:{len}:{mtime}")))
}
#[cfg(windows)]
pub(super) fn windows_revision(meta: &Metadata) -> String {
    use std::os::windows::fs::MetadataExt;
    format!(
        "{:x}",
        Sha256::digest(format!(
            "{}:{}:{}:{}",
            meta.creation_time(),
            meta.last_write_time(),
            meta.len(),
            meta.file_attributes()
        ))
    )
}

#[cfg(unix)]
fn create_new(parent: &OwnedFd, name: &str, dir: bool) -> std::io::Result<File> {
    let file = if dir {
        fs::mkdirat(parent, name, Mode::from_raw_mode(0o777))?;
        File::from(fs::openat(
            parent,
            name,
            READ_FLAGS | OFlags::DIRECTORY,
            Mode::empty(),
        )?)
    } else {
        File::from(fs::openat(
            parent,
            name,
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::from_raw_mode(0o666),
        )?)
    };
    file.sync_all()?;
    Ok(file)
}
#[cfg(windows)]
fn create_new(parent: &OwnedFd, name: &str, dir: bool) -> std::io::Result<std::fs::File> {
    parent.create_entry(name, dir)
}
