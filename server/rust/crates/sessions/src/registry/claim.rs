//! The process fences exclude other processes; this claim also excludes two
//! registries sharing one ProcessOwnership inside the same process.
use super::{
    Error, Records, Result,
    disk::{Disk, Sink},
    journal::Outcome,
};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
};
static ACTIVE: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());
pub(super) struct Claim(PathBuf);
impl Claim {
    pub fn acquire(root: &Path) -> Result<Self> {
        let mut active = ACTIVE
            .lock()
            .map_err(|_| Error::storage("registry claim unavailable"))?;
        if active.iter().any(|path| path == root) {
            return Err(Error::ownership(
                "another registry owns this state in the process".into(),
            ));
        }
        active.push(root.into());
        Ok(Self(root.into()))
    }
}
impl Drop for Claim {
    fn drop(&mut self) {
        if let Ok(mut active) = ACTIVE.lock() {
            active.retain(|path| path != &self.0);
        }
    }
}
pub(super) struct ClaimedDisk {
    pub disk: Disk,
    pub _claim: Claim,
}
impl Sink for ClaimedDisk {
    fn reserved(&self) -> std::sync::Arc<std::collections::BTreeSet<String>> {
        self.disk.reserved()
    }
    fn drain_cleanup(&self, records: &Records) -> Result<serde_json::Value> {
        self.disk.drain_cleanup(records)
    }
    fn transact_cleanup(&self, before: &Records, after: &Records, ids: &[String]) -> Outcome {
        self.disk.transact_cleanup(before, after, ids)
    }
    fn validate(&self) -> Result<()> {
        self.disk.validate()
    }
    fn publish(&self, records: &Records, durable: bool) -> Result<()> {
        self.disk.publish(records, durable)
    }
    fn transact(&self, before: &Records, after: &Records) -> Outcome {
        self.disk.transact(before, after)
    }
    fn recover(&self) -> Result<Records> {
        self.disk.recover()
    }
}
