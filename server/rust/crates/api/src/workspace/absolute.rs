//! Keep directory control native-only. Individual files use the desktop fetch transport.
use super::*;

pub(crate) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/sessions/{id}/workspace/absolute-entries", get(list))
        .route(
            "/api/sessions/{id}/workspace/absolute-entry",
            axum::routing::post(create).patch(rename).delete(remove),
        )
}

pub(super) fn file_routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route(
            "/api/sessions/{id}/workspace/absolute-file",
            get(read)
                .put(write)
                .layer(DefaultBodyLimit::max(MAX_TEXT * 6 + 8192)),
        )
        .route(
            "/api/sessions/{id}/workspace/absolute-preview",
            get(media::serve::<true, true>),
        )
}

fn local(q: &Query) -> Result<()> {
    if q.contains_key("remote_host") {
        return Err(fail(
            StatusCode::NOT_IMPLEMENTED,
            "remote_workspace_unavailable",
            "SSH file access is unavailable on this server.",
        ));
    }
    Ok(())
}

// Split before opening anything. The existing workspace code pins each directory
// from the volume root and never follows a symlink or junction.
fn split(raw: &str) -> Result<(PathBuf, String)> {
    #[cfg(windows)]
    let raw = raw.replace('\\', "/");
    let expanded;
    let raw = if let Some(rest) = raw.strip_prefix("~/") {
        let home = std::env::var(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
            .map_err(|_| invalid_path())?;
        expanded = format!(
            "{}/{rest}",
            home.trim_end_matches(['\\', '/']).replace('\\', "/")
        );
        expanded.as_str()
    } else {
        &raw[..]
    };
    #[cfg(windows)]
    let (root, relative) = {
        let bytes = raw.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || &bytes[1..3] != b":/"
            || raw[3..].contains(':')
        {
            return Err(invalid_path());
        }
        (
            PathBuf::from(format!("{}:\\", (bytes[0] as char).to_ascii_uppercase())),
            &raw[3..],
        )
    };
    #[cfg(unix)]
    let (root, relative) = (
        PathBuf::from("/"),
        raw.strip_prefix('/').ok_or_else(invalid_path)?,
    );
    parts(relative)?;
    Ok((root, relative.to_owned()))
}

pub(super) fn prepare_query(ws: &mut Workspace, q: &mut Query) -> Result<()> {
    local(q)?;
    let path = q.get_mut("path").ok_or_else(invalid_path)?;
    (ws.root, *path) = split(path)?;
    Ok(())
}

fn absolute(root: &std::path::Path, path: &str) -> PathBuf {
    root.join(path.replace('/', std::path::MAIN_SEPARATOR_STR))
}

fn check_source(cwd: &std::path::Path, root: &std::path::Path, path: &str) -> Result<()> {
    let source = absolute(root, path);
    if cwd.ancestors().any(|ancestor| {
        #[cfg(windows)]
        {
            ancestor.to_string_lossy().to_uppercase() == source.to_string_lossy().to_uppercase()
        }
        #[cfg(unix)]
        {
            ancestor == source
        }
    }) {
        return Err(fail(
            StatusCode::CONFLICT,
            "workspace_root_protected",
            "Cannot move or remove the active workspace root.",
        ));
    }
    Ok(())
}

fn output(root: &std::path::Path, mut value: Value) -> Value {
    for key in ["path", "previous_path"] {
        if let Some(path) = value[key].as_str() {
            value[key] = json!(absolute(root, path));
        }
    }
    if let Some(entry) = value.get_mut("entry") {
        if let Some(path) = entry["path"].as_str() {
            entry["path"] = json!(absolute(root, path));
        }
    }
    if let Some(file) = value.get_mut("file") {
        if let Some(path) = file["path"].as_str() {
            file["path"] = json!(absolute(root, path));
        }
        file["scope"] = json!("absolute");
    }
    value["scope"] = json!("absolute");
    value
}

async fn list(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |mut ws| {
        let mut q = query(raw);
        prepare_query(&mut ws, &mut q)?;
        let dir = absolute(&ws.root, &q["path"]);
        let mut result = list_files(ws, q)?;
        for entry in result["entries"].as_array_mut().ok_or_else(invalid_path)? {
            entry["path"] = json!(dir.join(entry["name"].as_str().ok_or_else(invalid_path)?));
        }
        result["root"] = json!(dir);
        result["path"] = json!(dir);
        result["scope"] = json!("absolute");
        Ok(result)
    })
    .await
}

async fn read(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |mut ws| {
        let mut q = query(raw);
        prepare_query(&mut ws, &mut q)?;
        let root = ws.root.clone();
        Ok(output(&root, read_file(ws, &q["path"])?))
    })
    .await
}

async fn remove(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    with_workspace(state, id, move |mut ws| {
        let mut q = query(raw);
        let cwd = ws.root.clone();
        prepare_query(&mut ws, &mut q)?;
        check_source(&cwd, &ws.root, &q["path"])?;
        let root = ws.root.clone();
        Ok(output(&root, mutation::remove_entry(ws, q)?))
    })
    .await
}

fn prepare_body(ws: &mut Workspace, raw: Option<String>, body: &mut Value) -> Result<PathBuf> {
    local(&query(raw))?;
    let (root, path) = split(body["path"].as_str().ok_or_else(invalid_path)?)?;
    ws.root = root.clone();
    body["path"] = json!(path);
    Ok(root)
}

async fn create(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    Json(mut body): Json<Value>,
) -> Response {
    with_workspace(state, id, move |mut ws| {
        let root = prepare_body(&mut ws, raw, &mut body)?;
        Ok(output(&root, entry::create_entry(ws, body)?))
    })
    .await
}

async fn write(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    Json(mut body): Json<Value>,
) -> Response {
    with_workspace(state, id, move |mut ws| {
        let root = prepare_body(&mut ws, raw, &mut body)?;
        Ok(output(&root, write_file(ws, body)?))
    })
    .await
}

async fn rename(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    Json(mut body): Json<Value>,
) -> Response {
    with_workspace(state, id, move |mut ws| {
        let cwd = ws.root.clone();
        let root = prepare_body(&mut ws, raw, &mut body)?;
        check_source(&cwd, &root, body["path"].as_str().ok_or_else(invalid_path)?)?;
        let destination = if body["destination_path"].is_null() {
            None
        } else {
            let (drive, path) = split(body["destination_path"].as_str().ok_or_else(invalid_path)?)?;
            if drive != root {
                return Err(fail(
                    StatusCode::CONFLICT,
                    "workspace_cross_device_move",
                    "Cannot move across volumes.",
                ));
            }
            Some(path)
        };
        Ok(output(
            &root,
            mutation::rename_entry(ws, body, destination)?,
        ))
    })
    .await
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protect_root_and_ancestors_only() {
        let root = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });
        let cwd = absolute(&root, "parent/project");
        for path in ["", "parent", "parent/project"] {
            assert!(check_source(&cwd, &root, path).is_err());
        }
        for path in ["parent/project/file", "parent/pro", "parent/project2"] {
            check_source(&cwd, &root, path).unwrap();
        }
    }
}
