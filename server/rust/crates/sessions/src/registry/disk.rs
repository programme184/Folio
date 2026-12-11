//! Existing sessions.json snapshot format; never substitute empty state after
//! a read/parse error. Unknown fields and arbitrary integer tokens are retained.
use super::{Error, Records, Result};
use agentsdock_lifecycle::ProcessOwnership;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) trait Sink: Send + Sync {
    fn validate(&self) -> Result<()>;
    fn publish(&self, records: &Records, durable: bool) -> Result<()>;
}
pub(super) struct Disk {
    pub path: PathBuf,
    pub ownership: Arc<ProcessOwnership>,
}
impl Sink for Disk {
    fn validate(&self) -> Result<()> {
        self.ownership
            .validate()
            .map_err(|e| Error::ownership(e.to_string()))
    }
    fn publish(&self, records: &Records, durable: bool) -> Result<()> {
        self.validate()?;
        let bytes = serde_json::to_vec(records).map_err(|e| Error::storage(e.to_string()))?;
        agentsdock_storage::atomic_snapshot_guarded(&self.path, &bytes, durable, || {
            self.ownership
                .validate()
                .map_err(|e| io::Error::other(e.to_string()))
        })
        .map_err(|e| Error::storage(e.to_string()))
    }
}
pub(super) fn load(path: &Path) -> Result<Records> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // A dangling link is unreadable state, not a fresh installation.
            match fs::symlink_metadata(path) {
                Err(missing) if missing.kind() == io::ErrorKind::NotFound => {
                    return Ok(Records::new());
                }
                _ => return Err(Error::storage("refusing unreadable session registry")),
            }
        }
        Err(e) => {
            return Err(Error::storage(format!(
                "refusing unreadable session registry: {e}"
            )));
        }
    };
    let entries = agentsdock_contracts::json::parse_object_entries(&text)
        .map_err(|e| Error::storage(format!("refusing unreadable session registry: {e}")))?;
    if entries.iter().any(|(_, row)| !row.is_object()) {
        return Err(Error::storage(
            "sessions registry records must be JSON objects",
        ));
    }
    Ok(entries
        .into_iter()
        .map(|(id, row)| (id, Arc::new(row)))
        .collect())
}
