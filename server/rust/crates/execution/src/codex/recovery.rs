use super::resolver::{Prepare, Prepared};
use super::*;
use agentsdock_sessions::{references, scalar};
use serde_json::json;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Resolved,
    Preserved,
    AlreadyResolved,
}
impl Forks {
    /// Startup ownership reconciliation shares one durable registry baseline
    /// and scans current rows once. Each ledger acknowledgement retains its
    /// own recoverable transaction; no SDK is involved in this pass.
    pub async fn preserve_startup_owned(&self) -> Result<usize> {
        if self.startup.is_empty() {
            return Ok(0);
        }
        let startup = self.startup.clone();
        let ledger = self.ledger.clone();
        let default = self.default_backend.clone();
        let receipt = self
            .registry
            .committed_effect(Box::new(move |snapshot| {
                Box::pin(async move {
                    let owned = snapshot
                        .records
                        .values()
                        .filter(|row| !scalar::truth(&row["_fork_initializing"]))
                        .flat_map(|row| references::codex_ids(row, &default))
                        .filter(|id| startup.contains(id))
                        .collect::<BTreeSet<_>>();
                    let count = disk(move || {
                        ledger.recover()?;
                        let mut count = 0;
                        for thread in owned {
                            if ledger.preserve_owned(&thread)? {
                                count += 1;
                            }
                        }
                        Ok(count)
                    })
                    .await?;
                    Ok(json!(count))
                })
            }))
            .await?;
        Ok(receipt.value.as_u64().unwrap_or(0) as usize)
    }
    pub async fn preserve_owned(&self, thread: &str) -> Result<bool> {
        if !self.startup.contains(thread) {
            return Err(error(409, "fork reference was not captured at startup"));
        }
        let thread = thread.to_owned();
        let ledger = self.ledger.clone();
        let default = self.default_backend.clone();
        let receipt = self
            .registry
            .committed_effect(Box::new(move |snapshot| {
                Box::pin(async move {
                    if !snapshot
                        .records
                        .values()
                        .any(|row| references::committed_codex(row, &thread, &default))
                    {
                        return Ok(json!(false));
                    }
                    let preserved = disk(move || {
                        ledger.recover()?;
                        ledger.preserve_owned(&thread)
                    })
                    .await?;
                    Ok(json!(preserved))
                })
            }))
            .await?;
        Ok(receipt.value == true)
    }
    pub async fn recover(&self, thread: &str, retirement: Arc<dyn Retirement>) -> Result<Outcome> {
        self.recover_prepared(
            thread,
            Box::new(move |_| Box::pin(async move { Ok(Prepared::borrowed(retirement)) })),
        )
        .await
    }
    pub(super) async fn recover_prepared(&self, thread: &str, prepare: Prepare) -> Result<Outcome> {
        if !self.startup.contains(thread) {
            return Err(error(409, "fork reference was not captured at startup"));
        }
        let thread = thread.to_owned();
        let ledger = self.ledger.clone();
        let default = self.default_backend.clone();
        let receipt = self
            .registry
            .committed_effect(Box::new(move |snapshot| {
                Box::pin(async move {
                    let recover = ledger.clone();
                    disk(move || recover.recover()).await?;
                    if !ledger.is_pending(&thread) {
                        return Ok(json!("resolved"));
                    }
                    if snapshot
                        .records
                        .values()
                        .any(|row| references::committed_codex(row, &thread, &default))
                    {
                        disk(move || ledger.preserve_owned(&thread)).await?;
                        return Ok(json!("preserved"));
                    }
                    let store = ledger.clone();
                    let id = thread.clone();
                    let scope =
                        disk(move || store.binding(&id)?.as_ref().map(Binding::parse).transpose())
                            .await?
                            .ok_or_else(|| {
                                error(
                                    409,
                                    "pending fork has no explicit original provider binding",
                                )
                            })?;
                    let prepared = prepare(scope.clone()).await?;
                    let result = async {
                        if prepared.peer.binding() != scope {
                            return Err(error(
                                409,
                                "fork cleanup requires its original provider scope",
                            ));
                        }
                        prepared.peer.retire(&thread).await?;
                        disk(move || ledger.resolve(&thread, &scope)).await?;
                        Ok(json!("retired"))
                    }
                    .await;
                    prepared.close().await;
                    result
                })
            }))
            .await?;
        Ok(match receipt.value.as_str() {
            Some("preserved") => Outcome::Preserved,
            Some("retired") => Outcome::Resolved,
            _ => Outcome::AlreadyResolved,
        })
    }
}
