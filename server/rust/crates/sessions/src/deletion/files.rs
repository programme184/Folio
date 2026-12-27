//! Session-owned trees only. The Unix implementation walks directory
//! descriptors below explicit application-owned roots, without following child
//! symlinks, including during concurrent renames.
//! The caller retains application/process admission and commits retirement first.
use serde::Serialize;
use std::{io, path::Path};

#[derive(Default, Serialize)]
pub struct Report {
    pub removed: usize,
    pub failures: Vec<(String, String)>,
}
fn valid_id(value: &str) -> io::Result<()> {
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid session cleanup identity",
        ));
    }
    Ok(())
}
pub fn validate_identity(value: &str) -> io::Result<()> {
    valid_id(value)
}
pub fn owned_files(root: &Path, id: &str) -> io::Result<Report> {
    valid_id(id)?;
    platform::owned_files(root, id)
}
pub fn local_roots(state: &Path, id: &str) -> io::Result<Report> {
    valid_id(id)?;
    platform::local_roots(state, id)
}
pub fn local_tree(parent: &Path, id: &str) -> io::Result<Report> {
    valid_id(id)?;
    platform::local_tree(parent, id)
}

#[cfg(unix)]
mod platform {
    use super::*;
    use std::{
        ffi::{CStr, CString, OsString},
        fs::File,
        io::Read,
        os::{
            fd::{AsRawFd, FromRawFd, OwnedFd},
            unix::ffi::{OsStrExt, OsStringExt},
        },
    };
    struct Dir(OwnedFd);
    fn name(bytes: &[u8]) -> io::Result<CString> {
        CString::new(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid cleanup path"))
    }
    fn fd(raw: i32) -> io::Result<OwnedFd> {
        if raw < 0 {
            Err(io::Error::last_os_error())
        } else {
            // SAFETY: successful open/dup returns a newly owned descriptor.
            Ok(unsafe { OwnedFd::from_raw_fd(raw) })
        }
    }
    fn absent<T>(result: io::Result<T>) -> io::Result<Option<T>> {
        match result {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    impl Dir {
        fn sync(&self) -> io::Result<()> {
            // SAFETY: self owns a live directory descriptor.
            if unsafe { libc::fsync(self.0.as_raw_fd()) } < 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
        fn root(path: &Path) -> io::Result<Option<Self>> {
            let path = name(path.as_os_str().as_bytes())?;
            // SAFETY: path is a valid terminated string; no descriptor escapes.
            let opened = absent(fd(unsafe {
                libc::open(
                    path.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            }))?;
            opened
                .map(|opened| {
                    let info = stat(opened.as_raw_fd())?;
                    // SAFETY: getuid has no arguments or memory effects.
                    if info.st_uid != unsafe { libc::getuid() } || info.st_mode & 0o022 != 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "unsafe cleanup root",
                        ));
                    }
                    Ok(Self(opened))
                })
                .transpose()
        }
        fn child(&self, path: &CStr) -> io::Result<Self> {
            // SAFETY: self keeps the parent descriptor alive, path is terminated.
            fd(unsafe {
                libc::openat(
                    self.0.as_raw_fd(),
                    path.as_ptr(),
                    libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                )
            })
            .map(Self)
        }
        fn entries(&self) -> io::Result<Vec<OsString>> {
            // SAFETY: duplication owns a separate descriptor for fdopendir.
            let duplicate =
                fd(unsafe { libc::fcntl(self.0.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) })?;
            use std::os::fd::IntoRawFd;
            let raw = duplicate.into_raw_fd();
            // SAFETY: fdopendir consumes raw on success; failure is closed below.
            let pointer = unsafe { libc::fdopendir(raw) };
            if pointer.is_null() {
                let error = io::Error::last_os_error();
                // SAFETY: fdopendir did not consume the descriptor on failure.
                unsafe { libc::close(raw) };
                return Err(error);
            }
            struct Stream(*mut libc::DIR);
            impl Drop for Stream {
                fn drop(&mut self) {
                    // SAFETY: stream owns exactly one successful fdopendir handle.
                    unsafe { libc::closedir(self.0) };
                }
            }
            let stream = Stream(pointer);
            let mut entries = vec![];
            loop {
                set_errno(0);
                // SAFETY: stream remains alive, returned name is copied before readdir.
                let entry = unsafe { libc::readdir(stream.0) };
                if entry.is_null() {
                    return if errno() == 0 {
                        Ok(entries)
                    } else {
                        Err(io::Error::last_os_error())
                    };
                }
                // SAFETY: dirent d_name is terminated and valid until the next call.
                let bytes = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
                if bytes != b"." && bytes != b".." {
                    entries.push(OsString::from_vec(bytes.to_vec()));
                }
            }
        }
        fn remove(&self, entry: &CStr, depth: usize) -> io::Result<()> {
            self.remove_checked(entry, depth, None)
        }
        fn remove_checked(
            &self,
            entry: &CStr,
            depth: usize,
            expected: Option<(libc::dev_t, libc::ino_t)>,
        ) -> io::Result<()> {
            if depth > 256 {
                return Err(io::Error::other("cleanup tree exceeds safe depth"));
            }
            let Some(before) = absent(at_stat(self, entry))? else {
                return Ok(());
            };
            if expected.is_some_and(|expected| expected != (before.st_dev, before.st_ino)) {
                return Err(io::Error::other("cleanup entry changed"));
            }
            let directory = before.st_mode & libc::S_IFMT == libc::S_IFDIR;
            if directory {
                let child = self.child(entry)?;
                let opened = stat(child.0.as_raw_fd())?;
                if (opened.st_dev, opened.st_ino) != (before.st_dev, before.st_ino) {
                    return Err(io::Error::other("cleanup entry changed"));
                }
                for item in child.entries()? {
                    child.remove(&name(item.as_bytes())?, depth + 1)?;
                }
            }
            let Some(after) = absent(at_stat(self, entry))? else {
                return Ok(());
            };
            if (after.st_dev, after.st_ino) != (before.st_dev, before.st_ino) {
                return Err(io::Error::other("cleanup entry changed"));
            }
            // SAFETY: unlinkat never follows the entry itself. Every ancestor is
            // an owned directory descriptor, rather than a re-resolved path.
            if unsafe {
                libc::unlinkat(
                    self.0.as_raw_fd(),
                    entry.as_ptr(),
                    if directory { libc::AT_REMOVEDIR } else { 0 },
                )
            } < 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
    fn stat(descriptor: i32) -> io::Result<libc::stat> {
        let mut info = std::mem::MaybeUninit::uninit();
        // SAFETY: fstat initializes info on success.
        if unsafe { libc::fstat(descriptor, info.as_mut_ptr()) } < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { info.assume_init() })
        }
    }
    fn at_stat(parent: &Dir, path: &CStr) -> io::Result<libc::stat> {
        let mut info = std::mem::MaybeUninit::uninit();
        // SAFETY: parent remains open and fstatat initializes info on success.
        if unsafe {
            libc::fstatat(
                parent.0.as_raw_fd(),
                path.as_ptr(),
                info.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } < 0
        {
            Err(io::Error::last_os_error())
        } else {
            Ok(unsafe { info.assume_init() })
        }
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn errno_ptr() -> *mut libc::c_int {
        // SAFETY: libc returns this thread's errno slot.
        unsafe { libc::__errno_location() }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn errno_ptr() -> *mut libc::c_int {
        // SAFETY: supported BSD/macOS libc returns this thread's errno slot.
        unsafe { libc::__error() }
    }
    fn set_errno(value: i32) {
        // SAFETY: this thread owns its errno slot.
        unsafe {
            *errno_ptr() = value;
        }
    }
    fn errno() -> i32 {
        // SAFETY: this thread owns its errno slot.
        unsafe { *errno_ptr() }
    }
    pub(super) fn owned_files(root: &Path, id: &str) -> io::Result<Report> {
        let Some(root) = Dir::root(root)? else {
            return Ok(Report::default());
        };
        let mut report = Report::default();
        for entry in root.entries()? {
            let entry_name = name(entry.as_bytes())?;
            let Some(info) = absent(at_stat(&root, &entry_name))? else {
                continue;
            };
            if info.st_mode & libc::S_IFMT != libc::S_IFDIR {
                continue;
            }
            let owned = (|| -> io::Result<bool> {
                let child = root.child(&entry_name)?;
                let path = name(b"meta.json")?;
                let opened = stat(child.0.as_raw_fd())?;
                if (opened.st_dev, opened.st_ino) != (info.st_dev, info.st_ino) {
                    return Ok(false);
                }
                // SAFETY: no symlink/special file may provide deletion authority.
                let descriptor = fd(unsafe {
                    libc::openat(
                        child.0.as_raw_fd(),
                        path.as_ptr(),
                        libc::O_RDONLY
                            | libc::O_NOFOLLOW
                            | libc::O_NONBLOCK
                            | libc::O_NOCTTY
                            | libc::O_CLOEXEC,
                    )
                })?;
                if stat(descriptor.as_raw_fd())?.st_mode & libc::S_IFMT != libc::S_IFREG {
                    return Ok(false);
                }
                let mut text = String::new();
                File::from(descriptor).read_to_string(&mut text)?;
                let value = agentsdock_contracts::json::parse(&text).map_err(io::Error::other)?;
                Ok(crate::scalar::trim(&crate::scalar::or_string(&value["session_id"], "")) == id)
            })();
            if !matches!(owned, Ok(true)) {
                continue;
            }
            match root.remove_checked(&entry_name, 0, Some((info.st_dev, info.st_ino))) {
                Ok(()) => report.removed += 1,
                Err(e) => report
                    .failures
                    .push((entry.to_string_lossy().into_owned(), e.to_string())),
            }
        }
        root.sync()?;
        Ok(report)
    }
    pub(super) fn local_roots(state: &Path, id: &str) -> io::Result<Report> {
        let Some(root) = Dir::root(state)? else {
            return Ok(Report::default());
        };
        let mut report = Report::default();
        for category in [b"sessions".as_slice(), b"code_diffs".as_slice()] {
            let category_name = name(category)?;
            let parent = match absent(root.child(&category_name)) {
                Ok(Some(parent)) => parent,
                Ok(None) => continue,
                Err(e) => {
                    report.failures.push((
                        String::from_utf8_lossy(category).into_owned(),
                        e.to_string(),
                    ));
                    continue;
                }
            };
            let entry = name(id.as_bytes())?;
            if absent(at_stat(&parent, &entry))?.is_none() {
                parent.sync()?;
                continue;
            }
            match parent.remove(&entry, 0).and_then(|()| parent.sync()) {
                Ok(()) => report.removed += 1,
                Err(e) => report.failures.push((
                    String::from_utf8_lossy(category).into_owned(),
                    e.to_string(),
                )),
            }
        }
        root.sync()?;
        Ok(report)
    }
    pub(super) fn local_tree(path: &Path, id: &str) -> io::Result<Report> {
        let Some(parent) = Dir::root(path)? else {
            return Ok(Report::default());
        };
        let entry = name(id.as_bytes())?;
        if absent(at_stat(&parent, &entry))?.is_none() {
            parent.sync()?;
            return Ok(Report::default());
        }
        let mut report = Report::default();
        match parent.remove(&entry, 0).and_then(|()| parent.sync()) {
            Ok(()) => report.removed = 1,
            Err(e) => report.failures.push((id.into(), e.to_string())),
        }
        Ok(report)
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            fs,
            os::unix::fs::{PermissionsExt, symlink},
        };
        #[test]
        fn opened_root_cannot_be_redirected_by_renaming_its_path() {
            let fixture = crate::deletion::tests::Root::new();
            let declared = fixture.0.join("declared");
            let moved = fixture.0.join("moved");
            let outside = fixture.0.join("outside");
            for path in [&declared, &outside] {
                fs::create_dir(path).unwrap();
                fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
                fs::create_dir(path.join("entry")).unwrap();
                fs::write(path.join("entry/keep"), "data").unwrap();
            }
            let directory = Dir::root(&declared).unwrap().unwrap();
            fs::rename(&declared, &moved).unwrap();
            symlink(&outside, &declared).unwrap();
            directory.remove(&name(b"entry").unwrap(), 0).unwrap();
            assert!(!moved.join("entry").exists());
            assert!(outside.join("entry/keep").exists());
        }
        #[test]
        fn owner_checked_entry_cannot_be_replaced_with_another_chat() {
            let fixture = crate::deletion::tests::Root::new();
            let root = Dir::root(&fixture.0).unwrap().unwrap();
            fs::create_dir(fixture.0.join("entry")).unwrap();
            let entry = name(b"entry").unwrap();
            let before = at_stat(&root, &entry).unwrap();
            fs::rename(fixture.0.join("entry"), fixture.0.join("retained")).unwrap();
            fs::create_dir(fixture.0.join("entry")).unwrap();
            fs::write(fixture.0.join("entry/keep"), "other chat").unwrap();
            assert!(
                root.remove_checked(&entry, 0, Some((before.st_dev, before.st_ino)))
                    .is_err()
            );
            assert_eq!(
                fs::read_to_string(fixture.0.join("entry/keep")).unwrap(),
                "other chat"
            );
        }
    }
}
#[cfg(windows)]
mod platform {
    use super::*;
    use agentsdock_storage::private_directory::Directory;
    fn optional(result: io::Result<Directory>) -> io::Result<Option<Directory>> {
        match result {
            Ok(dir) => Ok(Some(dir)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }
    pub(super) fn owned_files(root: &Path, id: &str) -> io::Result<Report> {
        let mut report = Report::default();
        let Some(root) = optional(Directory::open(root, true))? else {
            return Ok(report);
        };
        for entry in root.entries()? {
            let owned = |dir: &Directory| {
                let Some(data) = dir.read("meta.json", 1024 * 1024)? else {
                    return Ok(false);
                };
                let Ok(text) = std::str::from_utf8(&data) else {
                    return Ok(false);
                };
                let Ok(value) = agentsdock_contracts::json::parse(text) else {
                    return Ok(false);
                };
                Ok(crate::scalar::trim(&crate::scalar::or_string(&value["session_id"], "")) == id)
            };
            record(&mut report, &entry, root.retire_tree(&entry, owned));
        }
        Ok(report)
    }
    fn record(report: &mut Report, category: &str, result: io::Result<bool>) {
        match result {
            Ok(true) => report.removed += 1,
            Ok(false) => (),
            Err(error) => report
                .failures
                .push((category.to_owned(), error.to_string())),
        }
    }
    fn retire(parent: &Directory, id: &str) -> io::Result<bool> {
        // Windows path lookup is case-insensitive but session IDs are not.
        if !parent.entries()?.iter().any(|entry| entry == id) {
            return Ok(false);
        }
        parent.retire_tree(id, |_| Ok(true))
    }
    pub(super) fn local_roots(state: &Path, id: &str) -> io::Result<Report> {
        let mut report = Report::default();
        let Some(root) = optional(Directory::open(state, true))? else {
            return Ok(report);
        };
        for category in ["sessions", "code_diffs"] {
            if let Some(parent) = optional(root.open_child(category, true))? {
                record(&mut report, category, retire(&parent, id));
            }
        }
        Ok(report)
    }
    pub(super) fn local_tree(path: &Path, id: &str) -> io::Result<Report> {
        let mut report = Report::default();
        if let Some(parent) = optional(Directory::open(path, true))? {
            record(&mut report, id, retire(&parent, id));
        }
        Ok(report)
    }
}
