//! Read retained turn comparisons independently of the current working tree.
use super::*;
use agentsdock_storage::private_directory::Directory;
const LIMIT: usize = 8 * 1024 * 1024;
fn missing() -> Failure {
    fail(
        StatusCode::NOT_FOUND,
        "not_found",
        "Code comparison not found",
    )
}
async fn load(
    s: Arc<ServiceState>,
    id: String,
    run: String,
    suffix: &'static str,
) -> Result<Vec<u8>> {
    if run.is_empty()
        || run.len() > 230
        || !run
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return Err(missing());
    }
    if !s
        .sessions
        .snapshot()
        .await
        .map_err(|_| unavailable())?
        .records
        .contains_key(&id)
    {
        return Err(missing());
    }
    let permit = WORKERS.acquire().await.map_err(|_| unavailable())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        s.ownership.validate().map_err(|_| unavailable())?;
        Directory::open(&s.state_directory, true)
            .and_then(|root| root.open_child("code_diffs", true))
            .and_then(|dir| dir.open_child(&id, true))
            .and_then(|dir| dir.read(&format!("{run}.{suffix}"), LIMIT))
            .map_err(|_| missing())?
            .ok_or_else(missing)
    })
    .await
    .map_err(|_| unavailable())?
}
fn unavailable() -> Failure {
    fail(
        StatusCode::SERVICE_UNAVAILABLE,
        "unavailable",
        "Comparison store unavailable",
    )
}
pub(super) async fn patch(
    State(s): State<Arc<ServiceState>>,
    Path((id, run)): Path<(String, String)>,
) -> Result<Response> {
    let data = load(s, id, run.clone(), "patch").await?;
    Ok((
        [
            ("content-type", "text/x-diff; charset=utf-8"),
            (
                "content-disposition",
                &format!("inline; filename=\"{run}.patch\""),
            ),
            ("x-content-type-options", "nosniff"),
            ("cache-control", "no-store"),
        ],
        data,
    )
        .into_response())
}
pub(super) async fn observed(
    State(s): State<Arc<ServiceState>>,
    Path((id, run)): Path<(String, String)>,
    RawQuery(raw): RawQuery,
) -> Result<Json<Value>> {
    let q = query(raw);
    let path = q
        .get("path")
        .ok_or_else(|| fail(StatusCode::UNPROCESSABLE_ENTITY, "missing", "Path required"))?;
    #[cfg(windows)]
    let path = path.replace('\\', "/");
    if path.starts_with('/')
        || path.contains('\0')
        || path.chars().count() > 4096
        || path.as_bytes().get(1) == Some(&b':')
    {
        return Err(invalid_path());
    }
    let key = path
        .split('/')
        .filter(|p| !matches!(*p, "" | "."))
        .collect::<Vec<_>>()
        .join("/");
    if key.is_empty() {
        return Err(invalid_path());
    }
    parts(&key)?;
    let data = load(s, id, run, "observed.json").await?;
    tokio::task::spawn_blocking(move||{
        let map:Value=serde_json::from_slice(&data).map_err(|_|missing())?;
        let v=&map[&key];
        Ok(Json(json!({"before":v["before"].as_str().ok_or_else(missing)?,"after":v["after"].as_str().ok_or_else(missing)?})))
    }).await.map_err(|_|unavailable())?
}
