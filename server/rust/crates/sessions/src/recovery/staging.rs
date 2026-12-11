//! Durable-reference barrier for abandoned local history imports/provider forks.
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Deserialize)]
pub struct Record {
    pub key: String,
    pub import_initializing: bool,
    pub fork_initializing: bool,
    pub backend: String,
    pub provider_id: String,
}
#[derive(Serialize)]
pub struct Plan {
    pub imports: Vec<String>,
    pub forks: Vec<String>,
    pub proposed_cleanup: BTreeSet<String>,
    pub persist_cleanup: bool,
    pub removable_forks: Vec<String>,
}
pub fn plan(records: &[Record], pending: &BTreeSet<String>, durable: &BTreeSet<String>) -> Plan {
    let imports = records
        .iter()
        .filter(|r| r.import_initializing)
        .map(|r| r.key.clone())
        .collect();
    let forks: Vec<_> = records
        .iter()
        .filter(|r| r.fork_initializing && !r.import_initializing)
        .collect();
    let mut proposed_cleanup = pending.clone();
    for record in &forks {
        if record.backend == "codex" && !record.provider_id.is_empty() {
            proposed_cleanup.insert(record.provider_id.clone());
        }
    }
    Plan {
        imports,
        persist_cleanup: proposed_cleanup != *pending,
        proposed_cleanup,
        forks: forks.iter().map(|r| r.key.clone()).collect(),
        // Preserve the legacy barrier for every staged fork, including parked
        // identities. Do not infer durability from a proposed ledger write.
        removable_forks: forks
            .iter()
            .filter(|r| r.provider_id.is_empty() || durable.contains(&r.provider_id))
            .map(|r| r.key.clone())
            .collect(),
    }
}
