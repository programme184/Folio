use super::*;
use agentsdock_sessions::{references, scalar};
use serde_json::json;
impl Forks {
    /// Call after the application's session transaction has committed policy,
    /// inherited-goal reconciliation and final (non-staged) native ownership.
    /// This verifies the durable handoff; it does not infer those other gates.
    pub async fn adopt(&self, session: &str, thread: &str, scope: Binding) -> Result<bool> {
        let session = session.to_owned();
        let thread = thread.to_owned();
        let ledger = self.ledger.clone();
        let default = self.default_backend.clone();
        let receipt = self
            .registry
            .committed_effect(Box::new(move |snapshot| {
                Box::pin(async move {
                    let row = snapshot
                        .records
                        .get(&session)
                        .ok_or_else(|| error(404, "fork session does not exist"))?;
                    if !references::committed_codex(row, &thread, &default) {
                        return Err(error(409, "fork has no committed non-staged session owner"));
                    }
                    let custom = scope.record()["binding"].is_string();
                    let choice = if row["codex_provider"].is_null() {
                        "default"
                    } else {
                        row["codex_provider"].as_str().unwrap_or("")
                    };
                    if custom
                        && (choice != "custom"
                            || scalar::truth(&row["_codex_provider_removed"])
                            || row["codex_provider_binding"] != scope.record()["binding"]
                            || row["codex_provider_revision"] != scope.record()["credential_id"])
                        || !custom && choice != "default"
                    {
                        return Err(error(
                            409,
                            "fork session does not match its original provider scope",
                        ));
                    }
                    let resolved = disk(move || {
                        ledger.recover()?;
                        ledger.resolve(&thread, &scope)
                    })
                    .await?;
                    Ok(json!(resolved))
                })
            }))
            .await?;
        Ok(receipt.value == true)
    }
}
