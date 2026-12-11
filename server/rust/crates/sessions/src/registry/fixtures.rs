//! Test tooling only; omitted from normal server/extension builds. Produces an
//! actual prepared journal/candidate pair using production persistence code.
use super::{
    Error, Records, Result,
    disk::{Disk, Sink},
    journal::{self, Io, Outcome},
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
struct DecisionFailure<'a> {
    disk: &'a Disk,
    writes: AtomicUsize,
}
impl Io for DecisionFailure<'_> {
    fn snapshot(&self) -> Result<Option<Vec<u8>>> {
        self.disk.snapshot()
    }
    fn intent(&self) -> Result<Option<Vec<u8>>> {
        self.disk.intent()
    }
    fn write_intent(&self, bytes: &[u8]) -> Result<()> {
        if self.writes.fetch_add(1, Ordering::SeqCst) == 1 {
            return Err(Error::storage("fixture commit decision failure"));
        }
        self.disk.write_intent(bytes)
    }
    fn write_snapshot(&self, bytes: &[u8]) -> Result<()> {
        self.disk.write_snapshot(bytes)
    }
    fn remove_snapshot(&self) -> Result<()> {
        self.disk.remove_snapshot()
    }
    fn clear_intent(&self) -> Result<()> {
        self.disk.clear_intent()
    }
}
pub fn leave_prepared_permission_fixture(state: &Path, id: &str) -> Result<()> {
    let marker = std::fs::symlink_metadata(state.join(".native-registry-fixture"))
        .map_err(|_| Error::storage("refusing unmarked fixture state"))?;
    if !marker.is_file() {
        return Err(Error::storage("refusing unmarked fixture state"));
    }
    let owner = Arc::new(
        agentsdock_lifecycle::ProcessOwnership::acquire(state)
            .map_err(|e| Error::storage(e.to_string()))?,
    );
    let disk = Disk::new(owner.state_directory().join("sessions.json"), owner);
    let mut before = disk.recover()?;
    let row = before
        .get_mut(id)
        .ok_or_else(|| Error::storage("fixture session missing"))?;
    Arc::make_mut(row)["provider_jobs_access"] = serde_json::json!("blocked");
    disk.publish(&before, true)?;
    let mut after: Records = before.clone();
    Arc::make_mut(after.get_mut(id).expect("validated fixture session"))["provider_jobs_access"] =
        serde_json::json!("full");
    match journal::transact(
        &DecisionFailure {
            disk: &disk,
            writes: AtomicUsize::new(0),
        },
        &before,
        &after,
    ) {
        Outcome::Uncertain(_) => Ok(()),
        Outcome::Aborted { error, .. } => Err(error),
        Outcome::Committed { .. } => Err(Error::storage("fixture unexpectedly committed")),
    }
}
pub async fn leave_committed_cleanup_fixture(state: &Path, id: &str) -> Result<()> {
    let marker = std::fs::symlink_metadata(state.join(".native-registry-fixture"))
        .map_err(|_| Error::storage("refusing unmarked fixture state"))?;
    if !marker.is_file() {
        return Err(Error::storage("refusing unmarked fixture state"));
    }
    let owner = Arc::new(
        agentsdock_lifecycle::ProcessOwnership::acquire(state)
            .map_err(|e| Error::storage(e.to_string()))?,
    );
    let registry = super::Registry::open(owner, super::Config::default()).await?;
    let snapshot = registry.snapshot().await?;
    let request = crate::deletion::pairs::Request {
        audits: Default::default(),
        audit_ids: vec![],
        now: "2026-12-12T00:00:00Z".into(),
        audit_limit: 64,
    };
    let receipt = registry
        .transact(
            super::Command::Delete {
                id: id.into(),
                input: Box::new(request),
            },
            Some(snapshot.revision),
        )
        .await?;
    if receipt.value["deleted"] != true || registry.snapshot().await?.pending_cleanup == 0 {
        return Err(Error::storage("fixture did not retire its session"));
    }
    registry.shutdown().await
}
