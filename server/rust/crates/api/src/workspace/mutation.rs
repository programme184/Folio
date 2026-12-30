//! Relative workspace mutations. All names are resolved under pinned parents.
use super::*;

fn changed() -> Failure {
    fail(
        StatusCode::CONFLICT,
        "workspace_entry_conflict",
        "Entry changed. Refresh the workspace and try again.",
    )
}
fn mutation_error(e: std::io::Error) -> Failure {
    use std::io::ErrorKind::*;
    match e.kind() {
        AlreadyExists => fail(
            StatusCode::CONFLICT,
            "workspace_entry_exists",
            "Destination already exists.",
        ),
        DirectoryNotEmpty => fail(
            StatusCode::CONFLICT,
            "workspace_directory_not_empty",
            "Directory is not empty.",
        ),
        NotFound => fail(
            StatusCode::NOT_FOUND,
            "workspace_entry_not_found",
            "Entry not found.",
        ),
        CrossesDevices | ResourceBusy => fail(
            StatusCode::CONFLICT,
            "workspace_cross_device_delete",
            "Cannot remove a mount point.",
        ),
        _ => std_io_error(e),
    }
}
struct Item {
    identity: (u64, u64),
    revision: String,
    kind: &'static str,
    size: Option<u64>,
    modified: Option<i64>,
    writable: bool,
    #[cfg(windows)]
    handle: std::fs::File,
}
#[cfg(windows)]
fn inspect(parent: &OwnedFd, name: &str) -> Result<Item> {
    let handle = parent.mutation_handle(name).map_err(mutation_error)?;
    let identity =
        agentsdock_storage::private_directory::identity(&handle).map_err(mutation_error)?;
    let meta = handle.metadata().map_err(mutation_error)?;
    Ok(Item {
        identity,
        revision: entry::windows_revision(&meta),
        size: meta.is_file().then_some(meta.len()),
        modified: Some(modified_ns(&meta)),
        writable: meta.is_file() && !meta.permissions().readonly(),
        kind: if meta.is_dir() { "directory" } else { "file" },
        handle,
    })
}
#[cfg(unix)]
fn inspect(parent: &OwnedFd, name: &str) -> Result<Item> {
    let st = fs::statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)
        .map_err(|e| mutation_error(e.into()))?;
    let kind = match FileType::from_raw_mode(st.st_mode) {
        FileType::RegularFile => "file",
        FileType::Directory => "directory",
        FileType::Symlink => "symlink",
        _ => return Err(invalid_path()),
    };
    let ns = i128::from(st.st_mtime) * 1_000_000_000 + i128::from(st.st_mtime_nsec);
    #[allow(clippy::unnecessary_cast)]
    let identity = (st.st_dev as u64, st.st_ino as u64);
    Ok(Item {
        identity,
        revision: entry::revision(st.st_dev, st.st_ino, st.st_size, ns),
        size: (kind == "file").then_some(st.st_size as u64),
        modified: i64::try_from(ns).ok(),
        writable: kind == "file" && st.st_nlink == 1 && st.st_mode & 0o222 != 0,
        kind,
    })
}

fn validate(ws: &Workspace, revision: &str) -> Result<()> {
    if ws.archived {
        return Err(fail(
            StatusCode::CONFLICT,
            "workspace_read_only",
            "Archived chats cannot edit files.",
        ));
    }
    if revision.len() != 64 || !revision.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err(fail(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_revision",
            "Expected an entry revision.",
        ));
    }
    Ok(())
}

pub(super) async fn rename(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    with_workspace(state, id, move |ws| rename_entry(ws, body, None)).await
}
pub(super) fn rename_entry(
    ws: Workspace,
    body: Value,
    destination: Option<String>,
) -> Result<Value> {
    let path = body["path"].as_str().ok_or_else(invalid_path)?;

    let rev = body["expected_revision"].as_str().unwrap_or_default();
    validate(&ws, rev)?;
    let components = parts(path)?;
    let (name, dirs) = components.split_last().ok_or_else(invalid_path)?;
    let (target_dirs, new) = if let Some(target) = destination.as_deref() {
        let mut target_parts = parts(target)?;
        let new = target_parts.pop().ok_or_else(invalid_path)?;
        (target_parts, new)
    } else {
        (
            dirs.to_vec(),
            body["new_name"].as_str().ok_or_else(invalid_path)?,
        )
    };
    if parts(new)?.len() != 1
        || (destination.is_none() && path.len() - name.len() + new.len() > 4096)
    {
        return Err(invalid_path());
    }
    if *name == new && dirs == target_dirs {
        return Err(fail(
            StatusCode::BAD_REQUEST,
            "workspace_entry_unchanged",
            "Name is unchanged.",
        ));
    }
    let _lock = WRITES.lock().expect("workspace writer");
    let parent = ws.directory(dirs)?;
    let target = if dirs == target_dirs {
        None
    } else {
        Some(ws.directory(&target_dirs)?)
    };
    let dest = target.as_ref().unwrap_or(&parent);
    let item = inspect(&parent, name)?;
    if item.revision != rev {
        return Err(changed());
    }
    #[cfg(unix)]
    fs::renameat_with(&parent, *name, dest, new, fs::RenameFlags::NOREPLACE)
        .map_err(|e| mutation_error(e.into()))?;
    #[cfg(windows)]
    dest.rename_handle(&item.handle, new)
        .map_err(mutation_error)?;
    let expected = item.identity;
    drop(item);
    let moved = inspect(dest, new)?;
    if moved.identity != expected {
        return Err(changed());
    }
    #[cfg(unix)]
    fs::fsync(&parent).map_err(io_error)?;
    #[cfg(unix)]
    if target.is_some() {
        fs::fsync(dest).map_err(io_error)?;
    }
    let destination = destination
        .as_deref()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{}{new}", &path[..path.len() - name.len()]));
    let updated = json!({"name":new,"path":destination,"kind":moved.kind,
        "size":moved.size,"mtime_ns":moved.modified,"writable":moved.writable,
        "revision":moved.revision,"hidden":new.starts_with('.')});
    Ok(json!({"root":ws.root,"previous_path":path,"entry":updated}))
}

pub(super) async fn delete(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |ws| remove_entry(ws, query(raw))).await
}
pub(super) fn remove_entry(ws: Workspace, q: Query) -> Result<Value> {
    let path = q.get("path").ok_or_else(invalid_path)?;
    let rev = q.get("expected_revision").map_or("", String::as_str);
    validate(&ws, rev)?;
    let recursive = match q.get("recursive").map(String::as_str) {
        Some("true" | "1") => true,
        None | Some("false" | "0") => false,
        _ => return Err(invalid_path()),
    };
    let components = parts(path)?;
    let (name, dirs) = components.split_last().ok_or_else(invalid_path)?;
    let _lock = WRITES.lock().expect("workspace writer");
    let parent = ws.directory(dirs)?;
    let item = inspect(&parent, name)?;
    if item.revision != rev {
        return Err(changed());
    }
    let kind = item.kind;
    #[cfg(unix)]
    {
        let root = fs::fstat(ws.open()?).map_err(io_error)?;
        #[allow(clippy::unnecessary_cast)]
        if item.identity.0 != root.st_dev as u64 {
            return Err(changed());
        }
    }
    let mut budget = MAX_ENTRIES;
    let plan = Plan::check(
        &parent,
        name,
        item,
        recursive,
        components.len(),
        &mut budget,
    )?;
    plan.apply(&parent)?;
    Ok(json!({"root":ws.root,"path":path,"kind":kind,"removed":true}))
}

// Inspect the complete tree before the first removal. Never follow a link
// during recursion, and never delete a new child discovered after this pass.
struct Plan {
    name: String,
    identity: (u64, u64),
    revision: String,
    children: Vec<Plan>,
}

#[cfg(test)]
#[test]
fn a_replacement_after_preflight_is_never_removed() {
    let root = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&root).unwrap();
    let ws = Workspace {
        root: root.clone(),
        archived: false,
    };
    let parent = ws.open().unwrap();
    let path = root.join("original");
    std::fs::write(&path, b"before").unwrap();
    let item = inspect(&parent, "original").unwrap();
    let mut budget = MAX_ENTRIES;
    let plan = Plan::check(&parent, "original", item, false, 1, &mut budget).unwrap();
    let old = root.join("old");
    std::fs::rename(&path, &old).unwrap();
    std::fs::write(&path, b"edited").unwrap();
    assert_eq!(plan.apply(&parent).unwrap_err().0, StatusCode::CONFLICT);
    assert_eq!(std::fs::read(&path).unwrap(), b"edited");
    drop(parent);
    std::fs::remove_file(old).unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(root).unwrap();
}
impl Plan {
    fn check(
        parent: &OwnedFd,
        name: &str,
        item: Item,
        recursive: bool,
        depth: usize,
        budget: &mut usize,
    ) -> Result<Self> {
        if depth > 128 || *budget == 0 {
            return Err(fail(
                StatusCode::PAYLOAD_TOO_LARGE,
                "workspace_directory_too_large",
                "Delete request exceeds workspace limits.",
            ));
        }
        *budget -= 1;
        let identity = item.identity;
        let mut children = Vec::new();
        let directory = item.kind == "directory";
        let revision = item.revision.clone();
        drop(item);
        if directory && recursive {
            let dir = open_directory(parent, name)?;
            #[cfg(unix)]
            let names = Dir::read_from(&dir).map_err(io_error)?.map(|r| {
                r.map_err(io_error)?
                    .file_name()
                    .to_str()
                    .map(str::to_owned)
                    .map_err(|_| invalid_path())
            });
            #[cfg(windows)]
            let names = dir.read_entries().map_err(mutation_error)?.map(|r| {
                r.map_err(mutation_error)?
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid_path())
            });
            for child in names {
                let child = child?;
                if matches!(child.as_str(), "." | "..") {
                    continue;
                }
                if parts(&child)?.len() != 1 {
                    return Err(invalid_path());
                }
                let nested = inspect(&dir, &child)?;
                if nested.identity.0 != identity.0 {
                    return Err(changed());
                }
                children.push(Self::check(&dir, &child, nested, true, depth + 1, budget)?)
            }
        }
        Ok(Self {
            name: name.into(),
            identity,
            revision,
            children,
        })
    }
    fn apply(self, parent: &OwnedFd) -> Result<()> {
        let item = inspect(parent, &self.name)?;
        if item.identity != self.identity || item.revision != self.revision {
            return Err(changed());
        }
        if !self.children.is_empty() {
            drop(item);
            let dir = open_directory(parent, self.name.as_str())?;
            #[cfg(unix)]
            {
                let stat = fs::fstat(&dir).map_err(io_error)?;
                #[allow(clippy::unnecessary_cast)]
                if (stat.st_dev as u64, stat.st_ino as u64) != self.identity {
                    return Err(changed());
                }
            }
            #[cfg(windows)]
            if dir.file_identity().map_err(mutation_error)? != self.identity {
                return Err(changed());
            }
            for child in self.children {
                child.apply(&dir)?
            }
        } else {
            return unlink(parent, &self.name, item);
        }
        let current = inspect(parent, &self.name)?;
        if current.identity != self.identity {
            return Err(changed());
        }
        unlink(parent, &self.name, current)
    }
}
#[cfg(unix)]
fn unlink(parent: &OwnedFd, name: &str, item: Item) -> Result<()> {
    let flags = if item.kind == "directory" {
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    fs::unlinkat(parent, name, flags).map_err(|e| mutation_error(e.into()))?;
    fs::fsync(parent).map_err(io_error)
}
#[cfg(windows)]
fn unlink(_parent: &OwnedFd, _name: &str, item: Item) -> Result<()> {
    OwnedFd::delete_handle(&item.handle).map_err(mutation_error)
}
