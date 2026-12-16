//! Durable native roots indexed once per registry revision, off the runtime.
use super::*;
use std::collections::BTreeSet;
pub(super) struct Index {
    revision: u64,
    owners: BTreeMap<String, BTreeSet<String>>,
}
impl Manager {
    pub(super) async fn check_references(
        &self,
        snapshot: &agentsdock_sessions::registry::Snapshot,
        id: &str,
        row: &serde_json::Value,
    ) -> Result<()> {
        let Some(parent) = routing::thread(row, &self.shared.options.default_backend) else {
            return Ok(());
        };
        let mut index = self.shared.references.lock().await;
        if index
            .as_ref()
            .is_none_or(|index| index.revision != snapshot.revision)
        {
            let records = snapshot.records.clone();
            let revision = snapshot.revision;
            let backend = self.shared.options.default_backend.clone();
            *index = Some(
                tokio::task::spawn_blocking(move || {
                    let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
                    for (id, row) in records.iter() {
                        for thread in agentsdock_sessions::references::codex_ids(row, &backend) {
                            if agentsdock_sessions::references::committed_codex(
                                row, &thread, &backend,
                            ) {
                                owners.entry(thread).or_default().insert(id.clone());
                            }
                        }
                    }
                    Index { revision, owners }
                })
                .await
                .map_err(|_| error(503, "native reference index preparation stopped"))?,
            );
        }
        if index
            .as_ref()
            .and_then(|index| index.owners.get(&parent))
            .is_some_and(|owners| owners.iter().any(|owner| owner != id))
        {
            return Err(error(
                409,
                "native thread is referenced by another committed chat",
            ));
        }
        Ok(())
    }
}
