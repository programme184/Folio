//! Shared execution fence used by legacy and split service entry points.
use crate::{LeaseError, StateLease};
#[cfg(unix)]
use std::fs::OpenOptions;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

/// Keep this value alive until all provider tasks and shutdown stragglers exit.
/// Neither fence is unlinked on release. Acquiring both is transactional: a
/// failure of the execution fence releases the legacy process fence.
pub struct ProcessOwnership {
    _legacy: StateLease,
    execution: ExecutionOwnership,
}
impl ProcessOwnership {
    pub fn acquire(state: &Path) -> Result<Self, LeaseError> {
        let legacy = StateLease::acquire(state)?;
        let execution = ExecutionOwnership::acquire(state)?;
        Ok(Self {
            _legacy: legacy,
            execution,
        })
    }
    /// Resolved state root bound to the acquired execution fence. Application
    /// stores must use this path, rather than re-resolving a mutable root alias.
    pub fn state_directory(&self) -> &Path {
        self.execution
            .path
            .parent()
            .expect("lock has admin directory")
            .parent()
            .expect("admin has state root")
    }
    pub fn validate(&self) -> Result<(), LeaseError> {
        self.execution.validate()
    }
}

pub struct ExecutionOwnership {
    file: File,
    path: PathBuf,
    pid: u32,
    identity: (u64, u64),
    #[cfg(windows)]
    _admin: agentsdock_storage::private_directory::Directory,
}
impl ExecutionOwnership {
    #[cfg(windows)]
    pub fn acquire(state: &Path) -> Result<Self, LeaseError> {
        use agentsdock_storage::private_directory::{Directory, identity};
        fs::create_dir_all(state)?;
        let root = Directory::open(state, true)?;
        let admin = root.child("admin", true)?;
        let path = fs::canonicalize(state)?.join("admin");
        let file = crate::windows_lock(&admin, "state-owner.lock", &path)?;
        Ok(Self {
            identity: identity(&file)?,
            file,
            path: path.join("state-owner.lock"),
            pid: std::process::id(),
            _admin: admin,
        })
    }
    #[cfg(windows)]
    pub fn validate(&self) -> Result<(), LeaseError> {
        use agentsdock_storage::private_directory::identity;
        if self.pid != std::process::id()
            || identity(&self.file)? != self.identity
            || identity(&File::open(&self.path)?)? != self.identity
        {
            return Err(LeaseError::UnsafeLock(self.path.clone()));
        }
        Ok(())
    }
    #[cfg(unix)]
    pub fn acquire(state: &Path) -> Result<Self, LeaseError> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(state)?;
        // Match Path.resolve(): a configured root symlink is resolved before
        // checking the root; a symlink at the admin boundary is rejected.
        let root = fs::canonicalize(state)?;
        let admin = root.join("admin");
        owned_directory(&root)?;
        owned_directory(&admin)?;
        let path = admin.join("state-owner.lock");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(&path)?;
        let info = file.metadata()?;
        validate_file(&path, &info)?;
        match file.try_lock() {
            Ok(()) => (),
            Err(fs::TryLockError::WouldBlock) => return Err(LeaseError::Busy(path)),
            Err(fs::TryLockError::Error(error)) => return Err(error.into()),
        }
        let owner = Self {
            file,
            path,
            pid: std::process::id(),
            identity: (info.dev(), info.ino()),
        };
        owner.validate()?;
        Ok(owner)
    }
    #[cfg(unix)]
    pub fn validate(&self) -> Result<(), LeaseError> {
        use std::os::unix::fs::MetadataExt;
        if self.pid != std::process::id() {
            return Err(LeaseError::UnsafeLock(self.path.clone()));
        }
        for info in [self.file.metadata()?, fs::symlink_metadata(&self.path)?] {
            validate_file(&self.path, &info)?;
            if (info.dev(), info.ino()) != self.identity {
                return Err(LeaseError::UnsafeLock(self.path.clone()));
            }
        }
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    pub fn acquire(_state: &Path) -> Result<Self, LeaseError> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Execution ownership requires Unix",
        )
        .into())
    }
    #[cfg(not(any(unix, windows)))]
    pub fn validate(&self) -> Result<(), LeaseError> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "Execution ownership requires Unix",
        )
        .into())
    }
}

#[cfg(unix)]
fn owned_directory(path: &Path) -> Result<(), LeaseError> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};
    fs::DirBuilder::new()
        .mode(0o700)
        .create(path)
        .or_else(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                Ok(())
            } else {
                Err(error)
            }
        })?;
    let info = fs::symlink_metadata(path)?;
    // SAFETY: getuid has no arguments or memory access.
    if !info.is_dir() || info.uid() != unsafe { libc::getuid() } || info.mode() & 0o022 != 0 {
        return Err(LeaseError::UnsafeLock(path.to_owned()));
    }
    Ok(())
}
#[cfg(unix)]
fn validate_file(path: &Path, info: &fs::Metadata) -> Result<(), LeaseError> {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: getuid has no arguments or memory access.
    if !info.is_file()
        || info.uid() != unsafe { libc::getuid() }
        || info.mode() & 0o7777 != 0o600
        || info.nlink() != 1
    {
        return Err(LeaseError::UnsafeLock(path.to_owned()));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Root(PathBuf);
    impl Root {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "agentsdock-execution-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn dual_fences_and_transactional_acquisition() {
        let root = Root::new();
        let execution = ExecutionOwnership::acquire(&root.0).unwrap();
        assert!(matches!(
            ProcessOwnership::acquire(&root.0),
            Err(LeaseError::Busy(_))
        ));
        // A failed second fence must not retain the first lock.
        let legacy = StateLease::acquire(&root.0).unwrap();
        drop(legacy);
        drop(execution);
        let owner = ProcessOwnership::acquire(&root.0).unwrap();
        assert!(StateLease::acquire(&root.0).is_err());
        assert!(ExecutionOwnership::acquire(&root.0).is_err());
        owner.validate().unwrap();
        drop(owner);
        assert!(ProcessOwnership::acquire(&root.0).is_ok());
    }
    #[test]
    fn legacy_directory_permissions_and_replaced_inode() {
        for mode in [0o700, 0o750, 0o755] {
            let root = Root::new();
            fs::set_permissions(&root.0, fs::Permissions::from_mode(mode)).unwrap();
            let owner = ExecutionOwnership::acquire(&root.0).unwrap();
            let path = root.0.join("admin/state-owner.lock");
            fs::rename(&path, root.0.join("original-lock")).unwrap();
            let file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
            drop(file);
            assert!(owner.validate().is_err());
        }
    }
    #[test]
    fn unsafe_directories_and_files_rejected() {
        let root = Root::new();
        fs::set_permissions(&root.0, fs::Permissions::from_mode(0o770)).unwrap();
        assert!(ExecutionOwnership::acquire(&root.0).is_err());
        fs::set_permissions(&root.0, fs::Permissions::from_mode(0o700)).unwrap();
        let target = root.0.join("target");
        fs::create_dir(&target).unwrap();
        symlink(&target, root.0.join("admin")).unwrap();
        assert!(ExecutionOwnership::acquire(&root.0).is_err());
        fs::remove_file(root.0.join("admin")).unwrap();
        let owner = ExecutionOwnership::acquire(&root.0).unwrap();
        drop(owner);
        let path = root.0.join("admin/state-owner.lock");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        assert!(ExecutionOwnership::acquire(&root.0).is_err());
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
        fs::hard_link(&path, root.0.join("alias")).unwrap();
        assert!(ExecutionOwnership::acquire(&root.0).is_err());
    }
}
