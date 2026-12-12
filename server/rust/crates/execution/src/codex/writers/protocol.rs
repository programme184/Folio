use super::*;
pub(super) async fn restore(
    context: &WriterContext,
    parent: Option<&str>,
    thread: &str,
) -> Result<()> {
    match context.runtime.unarchive_thread(thread).await {
        Ok(()) => return Ok(()),
        Err(failure) if failure.kind == ErrorKind::Rejected => {}
        Err(failure) => return Err(native(failure)),
    }
    if parent != Some(thread) {
        let parent =
            parent.ok_or_else(|| error(503, "native descendant restoration has no parent"))?;
        let descendants = context
            .runtime
            .list_descendant_threads(parent, 100)
            .await
            .map_err(native)?;
        if !descendants.iter().any(|child| child["id"] == thread) {
            return Err(error(
                503,
                "native descendant restoration relationship is unverified",
            ));
        }
    }
    let metadata = context
        .runtime
        .read_thread(thread, false)
        .await
        .map_err(native)?;
    let turns = context
        .runtime
        .list_turns(thread, 1, "summary", "desc")
        .await
        .map_err(native)?;
    if metadata["id"] != thread
        || !turns.first().is_some_and(|turn| {
            ["completed", "interrupted", "failed"]
                .iter()
                .any(|status| turn["status"] == *status)
        })
    {
        return Err(error(
            503,
            "native restoration terminal state is unverified",
        ));
    }
    let path = metadata["path"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| error(503, "native restoration rollout is unverified"))?;
    let root = context.rollout_root.clone();
    let exists = tokio::task::spawn_blocking(move || {
        path.is_absolute()
            && !path
                .components()
                .any(|component| component.as_os_str() == "archived_sessions")
            && path
                .canonicalize()
                .ok()
                .zip(root.canonicalize().ok())
                .is_some_and(|(path, root)| path.starts_with(root) && path.is_file())
    })
    .await
    .map_err(|_| error(503, "native restoration file worker stopped"))?;
    if !exists {
        return Err(error(503, "native restoration rollout is unverified"));
    }
    Ok(())
}
/// Idempotent negative selection after recursive unarchive. Only an explicit
/// native rejection permits metadata/file fallback; transport errors keep intent.
pub(super) async fn rearchive(context: &WriterContext, thread: &str) -> Result<()> {
    match context.runtime.archive_thread(thread).await {
        Ok(()) => return Ok(()),
        Err(failure) if failure.kind == ErrorKind::Rejected => {}
        Err(failure) => return Err(native(failure)),
    }
    let metadata = context
        .runtime
        .read_thread(thread, false)
        .await
        .map_err(native)?;
    if metadata["id"] != thread
        || context
            .runtime
            .list_loaded_threads()
            .await
            .map_err(native)?
            .iter()
            .any(|id| id == thread)
    {
        return Err(error(503, "native archived writer state is unverified"));
    }
    let path = metadata["path"]
        .as_str()
        .map(PathBuf::from)
        .ok_or_else(|| error(503, "native archived rollout is unverified"))?;
    let root = context.archived_rollout_root.clone();
    let exists = tokio::task::spawn_blocking(move || {
        path.is_absolute()
            && path
                .canonicalize()
                .ok()
                .zip(root.canonicalize().ok())
                .is_some_and(|(path, root)| path.starts_with(root) && path.is_file())
    })
    .await
    .map_err(|_| error(503, "native archive file worker stopped"))?;
    if !exists {
        return Err(error(503, "native archived rollout is unverified"));
    }
    Ok(())
}
