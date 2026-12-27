//! Existing sessions.json snapshot format; never substitute empty state after
//! a read/parse error. Unknown fields and arbitrary integer tokens are retained.
use super::{
    Error, Records, Result,
    journal::{self, Io, Outcome},
};
use crate::deletion::outbox::{Queue, Ticket};
use agentsdock_lifecycle::ProcessOwnership;
use std::{
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) trait Sink: Send + Sync {
    fn reserved(&self) -> Arc<std::collections::BTreeSet<String>> {
        Default::default()
    }
    fn drain_cleanup(&self, _records: &Records) -> Result<serde_json::Value> {
        Ok(serde_json::json!({"attempted":0,"completed":0,"remaining":0,"failed":0}))
    }
    fn transact_cleanup(&self, before: &Records, after: &Records, retired: &[String]) -> Outcome {
        if retired.is_empty() {
            self.transact(before, after)
        } else {
            Outcome::Aborted {
                error: Error::storage("cleanup outbox unavailable"),
                recovery_required: false,
            }
        }
    }
    fn validate(&self) -> Result<()>;
    fn publish(&self, records: &Records, durable: bool) -> Result<()>;
    fn transact(&self, before: &Records, after: &Records) -> Outcome;
    fn recover(&self) -> Result<Records>;
}
pub(super) struct Disk {
    pub path: PathBuf,
    pub ownership: Arc<ProcessOwnership>,
    outbox: Queue,
}
impl Sink for Disk {
    fn reserved(&self) -> Arc<std::collections::BTreeSet<String>> {
        self.outbox.reserved()
    }
    fn drain_cleanup(&self, records: &Records) -> Result<serde_json::Value> {
        self.validate()?;
        let report = self
            .outbox
            .drain(records.keys())
            .map_err(|e| Error::storage(e.to_string()))?;
        self.validate()?;
        serde_json::to_value(report).map_err(|e| Error::storage(e.to_string()))
    }
    fn transact_cleanup(&self, before: &Records, after: &Records, retired: &[String]) -> Outcome {
        journal::transact_cleanup(self, before, after, retired)
    }
    fn validate(&self) -> Result<()> {
        self.ownership
            .validate()
            .map_err(|e| Error::ownership(e.to_string()))
    }
    fn publish(&self, records: &Records, durable: bool) -> Result<()> {
        self.validate()?;
        if self.intent()?.is_some() {
            return Err(Error::ownership(
                "native transaction recovery required".into(),
            ));
        }
        let bytes = serde_json::to_vec(records).map_err(|e| Error::storage(e.to_string()))?;
        agentsdock_storage::atomic_snapshot_guarded(&self.path, &bytes, durable, || {
            self.ownership
                .validate()
                .map_err(|e| io::Error::other(e.to_string()))
        })
        .map_err(|e| Error::storage(e.to_string()))
    }
    fn transact(&self, before: &Records, after: &Records) -> Outcome {
        journal::transact(self, before, after)
    }
    fn recover(&self) -> Result<Records> {
        self.validate()?;
        journal::recover(self)?;
        let records = load(&self.path)?;
        self.outbox
            .reload()
            .map_err(|e| Error::storage(e.to_string()))?;
        self.outbox
            .validate_records(records.keys())
            .map_err(|e| Error::storage(e.to_string()))?;
        Ok(records)
    }
}
impl Disk {
    pub fn new(path: PathBuf, ownership: Arc<ProcessOwnership>) -> Self {
        let outbox = Queue::new(ownership.clone());
        Self {
            path,
            ownership,
            outbox,
        }
    }
    fn intent_path(&self) -> PathBuf {
        self.ownership
            .state_directory()
            .join("admin")
            .join(journal::NAME)
    }
    fn atomic(&self, path: &Path, bytes: &[u8]) -> Result<()> {
        self.validate()?;
        agentsdock_storage::atomic_snapshot_guarded(path, bytes, true, || {
            self.ownership
                .validate()
                .map_err(|e| io::Error::other(e.to_string()))
        })
        .map_err(|e| Error::storage(e.to_string()))
    }
    fn remove_and_sync(&self, path: &Path) -> Result<()> {
        self.validate()?;
        match fs::remove_file(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(Error::storage(e.to_string())),
        }
        #[cfg(unix)]
        fs::File::open(path.parent().expect("store file has parent"))
            .and_then(|file| file.sync_all())
            .map_err(|e| Error::storage(e.to_string()))?;
        Ok(())
    }
}
impl Io for Disk {
    fn enqueue_cleanup(&self, effects: &[Ticket]) -> Result<()> {
        self.validate()?;
        self.outbox
            .enqueue(effects)
            .map_err(|e| Error::storage(e.to_string()))
    }
    fn snapshot(&self) -> Result<Option<Vec<u8>>> {
        self.validate()?;
        read_optional(&self.path)
    }
    fn intent(&self) -> Result<Option<Vec<u8>>> {
        self.validate()?;
        let path = self.intent_path();
        let info = match fs::symlink_metadata(&path) {
            Ok(info) => info,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(Error::storage(e.to_string())),
        };
        if !info.is_file() {
            return Err(Error::storage("unsafe session recovery record"));
        }
        #[cfg(unix)]
        {
            use std::io::Read;
            use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
            let root = fs::metadata(self.ownership.state_directory())
                .map_err(|e| Error::storage(e.to_string()))?;
            if info.uid() != root.uid() || info.mode() & 0o7777 != 0o600 || info.nlink() != 1 {
                return Err(Error::storage("unsafe session recovery record"));
            }
            // O_NONBLOCK also prevents a raced special file from blocking the actor.
            let mut file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
                .open(&path)
                .map_err(|e| Error::storage(e.to_string()))?;
            let opened = file.metadata().map_err(|e| Error::storage(e.to_string()))?;
            if (info.dev(), info.ino()) != (opened.dev(), opened.ino()) {
                return Err(Error::storage("session recovery record changed"));
            }
            let mut bytes = vec![];
            file.read_to_end(&mut bytes)
                .map_err(|e| Error::storage(e.to_string()))?;
            Ok(Some(bytes))
        }
        #[cfg(not(unix))]
        {
            read_optional(&path)
        }
    }
    fn write_intent(&self, bytes: &[u8]) -> Result<()> {
        self.validate()?;
        // A prepared undo record must never outlive its pre-transaction file.
        // This also stabilizes a preceding non-fsync coalesced publication.
        // FlushFileBuffers requires a writable handle on Windows.
        match fs::OpenOptions::new()
            .read(true)
            .write(cfg!(windows))
            .open(&self.path)
        {
            Ok(file) => file.sync_all().map_err(|e| Error::storage(e.to_string()))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(Error::storage(e.to_string())),
        }
        #[cfg(unix)]
        fs::File::open(self.path.parent().expect("snapshot parent"))
            .and_then(|file| file.sync_all())
            .map_err(|e| Error::storage(e.to_string()))?;
        self.atomic(&self.intent_path(), bytes)
    }
    fn write_snapshot(&self, bytes: &[u8]) -> Result<()> {
        self.atomic(&self.path, bytes)
    }
    fn remove_snapshot(&self) -> Result<()> {
        self.remove_and_sync(&self.path)
    }
    fn clear_intent(&self) -> Result<()> {
        self.remove_and_sync(&self.intent_path())
    }
}
fn read_optional(path: &Path) -> Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && matches!(fs::symlink_metadata(path),Err(ref missing) if missing.kind()==io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(Error::storage(error.to_string())),
    };
    if !file
        .metadata()
        .map_err(|error| Error::storage(error.to_string()))?
        .is_file()
    {
        return Err(Error::storage("session snapshot must be a regular file"));
    }
    let mut bytes = vec![];
    file.read_to_end(&mut bytes)
        .map_err(|error| Error::storage(error.to_string()))?;
    Ok(Some(bytes))
}
pub(super) fn load(path: &Path) -> Result<Records> {
    let Some(bytes) = read_optional(path).map_err(|error| {
        Error::storage(format!("refusing unreadable sessions registry: {error}"))
    })?
    else {
        return Ok(Records::new());
    };
    let text = std::str::from_utf8(&bytes).map_err(|error| {
        Error::storage(format!("refusing unreadable sessions registry: {error}"))
    })?;
    decode(text)
}
pub(super) fn decode(text: &str) -> Result<Records> {
    let entries = agentsdock_contracts::json::parse_object_entries(text)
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
