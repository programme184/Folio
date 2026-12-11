//! Durable, replayable owned-file cleanup after registry retirement. Ticket
//! publication is a committed transaction-journal effect, never a deletion
//! precondition guessed from the absence of a session row.
use agentsdock_lifecycle::ProcessOwnership;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::PathBuf,
    sync::{Arc, Mutex},
};
pub const NAME: &str = "session-cleanups.json";
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    pub id: String,
    pub generation: String,
}
impl Ticket {
    pub fn new(id: String, row: &Value) -> io::Result<Self> {
        super::files::validate_identity(&id)?;
        let bytes = serde_json::to_vec(row).map_err(io::Error::other)?;
        Ok(Self {
            id,
            generation: format!("{:x}", Sha256::digest(bytes)),
        })
    }
    pub(crate) fn parse(value: &Value) -> io::Result<Self> {
        let bad = || io::Error::other("invalid session cleanup ticket");
        let map = value.as_object().filter(|m| m.len() == 2).ok_or_else(bad)?;
        let id = map
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(bad)?
            .to_owned();
        let generation = map
            .get("generation")
            .and_then(Value::as_str)
            .filter(|s| {
                s.len() == 64
                    && s.bytes()
                        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            })
            .ok_or_else(bad)?
            .to_owned();
        super::files::validate_identity(&id)?;
        Ok(Self { id, generation })
    }
}
type Tickets = BTreeMap<String, Ticket>;
#[derive(Default, Serialize)]
pub struct Report {
    pub attempted: usize,
    pub completed: usize,
    pub remaining: usize,
    pub failed: usize,
}
pub struct Queue {
    owner: Arc<ProcessOwnership>,
    path: PathBuf,
    cached: Mutex<(Arc<Tickets>, Arc<BTreeSet<String>>)>,
    #[cfg(test)]
    fail_unlink_sync: std::sync::atomic::AtomicBool,
}
impl Queue {
    pub fn new(owner: Arc<ProcessOwnership>) -> Self {
        let path = owner.state_directory().join("admin").join(NAME);
        Self {
            owner,
            path,
            cached: Mutex::new((Arc::new(Tickets::new()), Arc::new(BTreeSet::new()))),
            #[cfg(test)]
            fail_unlink_sync: std::sync::atomic::AtomicBool::new(false),
        }
    }
    fn guard(&self) -> io::Result<()> {
        self.owner.validate().map_err(io::Error::other)
    }
    fn current(&self) -> Arc<Tickets> {
        self.cached.lock().expect("cleanup cache lock").0.clone()
    }
    fn publish_cache(&self, tickets: Tickets) {
        let reserved = Arc::new(tickets.keys().cloned().collect());
        *self.cached.lock().expect("cleanup cache lock") = (Arc::new(tickets), reserved);
    }
    pub fn reserved(&self) -> Arc<BTreeSet<String>> {
        self.cached.lock().expect("cleanup cache lock").1.clone()
    }
    fn sync_parent(&self) -> io::Result<()> {
        self.guard()?;
        #[cfg(unix)]
        fs::File::open(self.path.parent().expect("cleanup parent"))?.sync_all()?;
        Ok(())
    }
    fn read(&self) -> io::Result<Option<Vec<u8>>> {
        self.guard()?;
        let info = match fs::symlink_metadata(&self.path) {
            Ok(info) => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !info.is_file() {
            return Err(io::Error::other("unsafe cleanup queue file"));
        }
        #[cfg(unix)]
        {
            use std::{
                io::Read,
                os::unix::fs::{MetadataExt, OpenOptionsExt},
            };
            // SAFETY: getuid has no arguments or memory effects.
            if info.uid() != unsafe { libc::getuid() }
                || info.mode() & 0o7777 != 0o600
                || info.nlink() != 1
            {
                return Err(io::Error::other("unsafe cleanup queue ownership"));
            }
            let mut file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(
                    libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_NOCTTY | libc::O_CLOEXEC,
                )
                .open(&self.path)?;
            let opened = file.metadata()?;
            if (opened.dev(), opened.ino()) != (info.dev(), info.ino()) {
                return Err(io::Error::other("cleanup queue changed"));
            }
            let mut bytes = vec![];
            file.read_to_end(&mut bytes)?;
            Ok(Some(bytes))
        }
        #[cfg(not(unix))]
        {
            fs::read(&self.path).map(Some)
        }
    }
    fn persist(&self, tickets: &Tickets) -> io::Result<()> {
        self.guard()?;
        if tickets.is_empty() {
            match fs::remove_file(&self.path) {
                Ok(()) => {
                    #[cfg(test)]
                    if self
                        .fail_unlink_sync
                        .swap(false, std::sync::atomic::Ordering::SeqCst)
                    {
                        return Err(io::Error::other(
                            "injected cleanup acknowledgement fsync failure",
                        ));
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
            }
            self.sync_parent()
        } else {
            let bytes = serde_json::to_vec(
                &json!({"version":1,"tickets":tickets.values().collect::<Vec<_>>()}),
            )
            .map_err(io::Error::other)?;
            agentsdock_storage::atomic_snapshot_guarded(&self.path, &bytes, true, || self.guard())
        }
    }
    /// Reload and synchronize ambiguous earlier acknowledgements before any
    /// reserved identity is released. No filesystem I/O holds the read cache lock.
    pub fn reload(&self) -> io::Result<()> {
        let mut tickets = Tickets::new();
        if let Some(bytes) = self.read()? {
            let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
            let value = agentsdock_contracts::json::parse(text).map_err(io::Error::other)?;
            if value.as_object().is_none_or(|m| m.len() != 2) || value["version"] != 1 {
                return Err(io::Error::other("invalid session cleanup queue"));
            }
            let rows = value["tickets"]
                .as_array()
                .ok_or_else(|| io::Error::other("invalid session cleanup queue"))?;
            for row in rows {
                let ticket = Ticket::parse(row)?;
                if tickets.insert(ticket.id.clone(), ticket).is_some() {
                    return Err(io::Error::other("duplicate session cleanup ticket"));
                }
            }
        }
        if tickets.is_empty() {
            self.persist(&tickets)?;
        } else {
            self.sync_parent()?;
        }
        self.publish_cache(tickets);
        Ok(())
    }
    pub fn validate_records<'a>(
        &self,
        ids: impl IntoIterator<Item = &'a String>,
    ) -> io::Result<()> {
        let tickets = self.current();
        if ids.into_iter().any(|id| tickets.contains_key(id)) {
            return Err(io::Error::other(
                "retired session identity reappeared before cleanup",
            ));
        }
        Ok(())
    }
    pub fn enqueue(&self, effects: &[Ticket]) -> io::Result<()> {
        if effects.is_empty() {
            return Ok(());
        }
        self.reload()?;
        let mut tickets = (*self.current()).clone();
        for ticket in effects {
            if tickets
                .get(&ticket.id)
                .is_some_and(|old| old.generation != ticket.generation)
            {
                return Err(io::Error::other("conflicting cleanup generation"));
            }
            tickets.insert(ticket.id.clone(), ticket.clone());
        }
        self.persist(&tickets)?;
        self.publish_cache(tickets);
        Ok(())
    }
    pub fn drain<'a>(&self, records: impl IntoIterator<Item = &'a String>) -> io::Result<Report> {
        self.reload()?;
        self.validate_records(records)?;
        let pending = self.current();
        let mut remaining = (*pending).clone();
        let mut report = Report::default();
        for ticket in pending.values() {
            self.guard()?;
            report.attempted += 1;
            let result = (|| {
                let files = super::files::owned_files(
                    &self.owner.state_directory().join("files"),
                    &ticket.id,
                )?;
                self.guard()?;
                let roots = super::files::local_roots(self.owner.state_directory(), &ticket.id)?;
                if !files.failures.is_empty() || !roots.failures.is_empty() {
                    return Err(io::Error::other("session owned cleanup incomplete"));
                }
                self.guard()?;
                Ok(())
            })();
            if result.is_ok() {
                remaining.remove(&ticket.id);
                report.completed += 1;
            } else {
                report.failed += 1;
            }
        }
        // One acknowledgement publication per drained batch, rather than
        // rewriting an ever-smaller queue once for every retired session.
        if report.completed > 0 {
            if self.persist(&remaining).is_ok() {
                self.publish_cache(remaining);
            } else {
                report.failed += report.completed;
                report.completed = 0;
            }
        }
        report.remaining = self.current().len();
        Ok(report)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn an_ambiguous_unlink_keeps_the_identity_reserved_until_absence_is_synchronized() {
        let root = crate::deletion::tests::Root::new();
        let owner = Arc::new(ProcessOwnership::acquire(&root.0).unwrap());
        let queue = Queue::new(owner);
        queue
            .enqueue(&[Ticket::new("retired".into(), &json!({"id":"retired"})).unwrap()])
            .unwrap();
        queue
            .fail_unlink_sync
            .store(true, std::sync::atomic::Ordering::SeqCst);
        let report = queue.drain(std::iter::empty::<&String>()).unwrap();
        assert_eq!(report.failed, 1);
        assert_eq!(report.remaining, 1);
        assert!(!queue.path.exists());
        assert!(queue.reserved().contains("retired"));
        let report = queue.drain(std::iter::empty::<&String>()).unwrap();
        assert_eq!(report.remaining, 0);
        assert!(!queue.reserved().contains("retired"));
    }
}
