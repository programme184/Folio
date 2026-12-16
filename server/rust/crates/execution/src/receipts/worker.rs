use super::*;
pub(super) async fn execute<F, Fut>(
    shared: Arc<Shared>,
    key: &Key,
    fingerprint: &str,
    action: F,
) -> Result<Value>
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = Result<Acceptance>> + Send + 'static,
{
    {
        let snapshot = shared.registry.snapshot().await?;
        let row = snapshot
            .records
            .get(&key.0)
            .filter(|row| row["id"] == key.0)
            .ok_or_else(|| error(404, "session not found"))?;
        if agentsdock_sessions::scalar::truth(&row["_fork_initializing"]) {
            return Err(error(409, "session initialization is incomplete"));
        }
    }
    let owner = shared.owner.clone();
    let session = key.0.clone();
    let request = key.1.clone();
    let hash = fingerprint.to_owned();
    let (store, prepared) = tokio::task::spawn_blocking(move || {
        let store = Store::open(owner, &session)?;
        let prepared = store.prepare(&request, &hash)?;
        Ok::<_, disk::Error>((store, prepared))
    })
    .await
    .map_err(|_| error(503, "native send preparation worker stopped"))?
    .map_err(failure)?;
    let pending = match prepared {
        Prepared::Accepted(response) => return Ok(response),
        Prepared::Pending(pending) => pending,
    };
    let accepted = action().await?;
    tokio::task::spawn_blocking(move || {
        store.finish_proven(pending, accepted.response, &accepted.proof)
    })
    .await
    .map_err(|_| {
        error(
            503,
            "native send publication worker stopped; retain this request ID",
        )
    })?
    .map_err(failure)
}
