//! Filesystem ownership for compatibility snapshots and append-only journals.
//! Callers serialize writers and allocate event sequence numbers.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
#[cfg(windows)]
#[path = "windows_private.rs"]
pub mod private_directory;
#[cfg(unix)]
pub mod private_directory;

static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

fn private_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

/// Atomic publication; a failure before rename leaves the prior snapshot intact.
/// A directory-sync failure after rename is reported as a durability failure.
pub fn atomic_snapshot(path: &Path, bytes: &[u8], durable: bool) -> io::Result<()> {
    atomic_snapshot_guarded(path, bytes, durable, || Ok(()))
}

/// Check the caller's process identity immediately before publication. A failed
/// fence removes staging bytes without replacing the last committed snapshot.
pub fn atomic_snapshot_guarded(
    path: &Path,
    bytes: &[u8],
    durable: bool,
    guard: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let (temporary, mut output) = loop {
        let name = format!(
            ".agentsdock-snapshot-{}-{}.tmp",
            std::process::id(),
            NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
        );
        let candidate = parent.join(name);
        match private_new(&candidate) {
            Ok(file) => break (candidate, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };
    let result = (|| {
        output.write_all(bytes)?;
        if durable {
            output.sync_all()?;
        }
        drop(output);
        guard()?;
        fs::rename(&temporary, path)?;
        #[cfg(unix)]
        if durable {
            File::open(parent)?.sync_all()?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    result
}

pub fn append_record(path: &Path, record: &[u8]) -> io::Result<u64> {
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    let offset = file.seek(std::io::SeekFrom::End(0))?;
    file.write_all(record)?;
    Ok(offset)
}

/// One rollback-capable append under the caller's per-journal write lock.
/// Dropping an uncommitted batch restores the original length and syncs it.
pub struct JournalBatch {
    file: File,
    original_size: u64,
    committed: bool,
}

impl JournalBatch {
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .append(!cfg!(windows))
            .create(true)
            .open(path)?;
        // Windows append-only handles cannot truncate on rollback.
        #[cfg(windows)]
        std::io::Seek::seek(&mut &file, std::io::SeekFrom::End(0))?;
        let original_size = file.metadata()?.len();
        Ok(Self {
            file,
            original_size,
            committed: false,
        })
    }

    pub fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.file.write_all(bytes)
    }

    pub fn commit(mut self) -> io::Result<()> {
        self.file.sync_all()?;
        self.committed = true;
        Ok(())
    }
}

impl Drop for JournalBatch {
    fn drop(&mut self) {
        if !self.committed {
            // Keep the original write/generator error as the reported failure.
            let _ = self
                .file
                .set_len(self.original_size)
                .and_then(|()| self.file.sync_all());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "agentsdock-storage-test-{}-{}",
                std::process::id(),
                NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Directory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn atomic_replace_and_append_offsets() {
        let directory = Directory::new();
        let path = directory.0.join("sessions.json");
        atomic_snapshot(&path, b"old", true).unwrap();
        atomic_snapshot(&path, b"new", true).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new");
        assert_eq!(append_record(&path, b"\n").unwrap(), 3);
        assert_eq!(fs::read(&path).unwrap(), b"new\n");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }
    #[test]
    fn revoked_publication_fence_preserves_previous_snapshot() {
        let directory = Directory::new();
        let path = directory.0.join("sessions.json");
        atomic_snapshot(&path, b"previous", true).unwrap();
        let error = atomic_snapshot_guarded(&path, b"candidate", true, || {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "ownership revoked",
            ))
        })
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(fs::read(&path).unwrap(), b"previous");
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }
    #[test]
    fn failed_publish_cleans_staging_file() {
        let directory = Directory::new();
        let path = directory.0.join("existing-directory");
        fs::create_dir(&path).unwrap();
        assert!(atomic_snapshot(&path, b"data", true).is_err());
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(&directory.0).unwrap().count(), 1);
    }

    #[test]
    fn dropping_uncommitted_batch_restores_source() {
        let directory = Directory::new();
        let path = directory.0.join("events.jsonl");
        append_record(&path, b"old\n").unwrap();
        {
            let mut batch = JournalBatch::open(&path).unwrap();
            batch.append(b"discard\n").unwrap();
        }
        assert_eq!(fs::read(&path).unwrap(), b"old\n");
        let mut batch = JournalBatch::open(&path).unwrap();
        batch.append(b"kept\n").unwrap();
        batch.commit().unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"old\nkept\n");
    }
}
