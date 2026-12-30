//! Process-lifetime state leases interoperable with legacy flock owners.
mod ownership;
pub use ownership::{ExecutionOwnership, ProcessOwnership};

#[cfg(unix)]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum LeaseError {
    Io(io::Error),
    UnsafeLock(PathBuf),
    Busy(PathBuf),
}
impl From<io::Error> for LeaseError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
impl std::fmt::Display for LeaseError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(error) => error.fmt(formatter),
            Self::UnsafeLock(path) => write!(formatter, "Unsafe lock file: {}", path.display()),
            Self::Busy(path) => write!(
                formatter,
                "Another process owns {}; no changes made.",
                path.display()
            ),
        }
    }
}
impl std::error::Error for LeaseError {}

/// Dropping the lease closes its descriptor. Never unlink a lock file: a
/// replacement inode could let another process bypass a live owner's flock.
pub struct StateLease {
    _file: File,
    #[cfg(windows)]
    _directory: agentsdock_storage::private_directory::Directory,
}

impl StateLease {
    #[cfg(unix)]
    pub fn acquire(state: &Path) -> Result<Self, LeaseError> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state)?;
        let path = state.join(".server-process.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let metadata = file.metadata()?;
        // SAFETY: getuid has no arguments and cannot invalidate Rust memory.
        let uid = unsafe { libc::getuid() };
        if !metadata.is_file()
            || metadata.uid() != uid
            || metadata.nlink() != 1
            || metadata.mode() & 0o077 != 0
        {
            return Err(LeaseError::UnsafeLock(path));
        }
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(fs::TryLockError::WouldBlock) => Err(LeaseError::Busy(path)),
            Err(fs::TryLockError::Error(error)) => Err(LeaseError::Io(error)),
        }
    }

    #[cfg(windows)]
    pub fn acquire(state: &Path) -> Result<Self, LeaseError> {
        fs::create_dir_all(state)?;
        let directory = agentsdock_storage::private_directory::Directory::open(state, true)?;
        let file = windows_lock(&directory, ".server-process.lock", state)?;
        Ok(Self {
            _file: file,
            _directory: directory,
        })
    }
    #[cfg(not(any(unix, windows)))]
    pub fn acquire(_state: &Path) -> Result<Self, LeaseError> {
        Err(LeaseError::Io(io::Error::new(
            io::ErrorKind::Unsupported,
            "AgentsServer state leases require a supported Unix host",
        )))
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Directory(PathBuf);
    impl Directory {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "agentsdock-lease-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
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
    fn ownership_is_exclusive_and_released_on_drop() {
        let root = Directory::new();
        let lease = StateLease::acquire(&root.0).unwrap();
        assert!(matches!(
            StateLease::acquire(&root.0),
            Err(LeaseError::Busy(_))
        ));
        let other = Directory::new();
        let _independent = StateLease::acquire(&other.0).unwrap();
        drop(lease);
        assert!(StateLease::acquire(&root.0).is_ok());
        assert!(root.0.join(".server-process.lock").is_file());
    }
    #[test]
    fn reject_symlinks_hardlinks_and_open_permissions() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = Directory::new();
        let target = root.0.join("target");
        File::create(&target).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        let lock = root.0.join(".server-process.lock");
        symlink(&target, &lock).unwrap();
        assert!(StateLease::acquire(&root.0).is_err());
        fs::remove_file(&lock).unwrap();
        fs::hard_link(&target, &lock).unwrap();
        assert!(matches!(
            StateLease::acquire(&root.0),
            Err(LeaseError::UnsafeLock(_))
        ));
        fs::remove_file(&lock).unwrap();
        fs::rename(target, &lock).unwrap();
        fs::set_permissions(&lock, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(matches!(
            StateLease::acquire(&root.0),
            Err(LeaseError::UnsafeLock(_))
        ));
    }
}

#[cfg(windows)]
fn windows_lock(
    directory: &agentsdock_storage::private_directory::Directory,
    name: &str,
    root: &Path,
) -> Result<File, LeaseError> {
    let file = directory.lock_file(name)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(LeaseError::Busy(root.join(name))),
        Err(std::fs::TryLockError::Error(err)) => Err(err.into()),
    }
}
