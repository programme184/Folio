//! Descriptor-rooted private metadata. Writers require an external process
//! fence and serialization; expected bytes detect conflicting publications.
mod append;
pub use append::Append;
use std::{
    ffi::CString,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
pub struct Directory {
    file: File,
    path: PathBuf,
    private: bool,
}
fn name(value: &str) -> io::Result<CString> {
    if value.is_empty() || value == "." || value == ".." || value.contains('/') {
        return Err(io::Error::other("invalid private metadata name"));
    }
    CString::new(value).map_err(io::Error::other)
}
fn check_dir(info: &fs::Metadata, private: bool) -> io::Result<()> {
    // SAFETY: getuid has no arguments or memory effects.
    if !info.is_dir()
        || info.uid() != unsafe { libc::getuid() }
        || info.mode() & if private { 0o077 } else { 0o022 } != 0
    {
        return Err(io::Error::other("unsafe private metadata directory"));
    }
    Ok(())
}
fn check_file(info: &fs::Metadata, limit: usize) -> io::Result<()> {
    // SAFETY: getuid has no arguments or memory effects.
    if !info.is_file()
        || info.uid() != unsafe { libc::getuid() }
        || info.nlink() != 1
        || info.mode() & 0o7077 != 0
        || info.len() > limit as u64
    {
        return Err(io::Error::other(
            "unsafe or oversized private metadata file",
        ));
    }
    Ok(())
}
fn owned_file(fd: i32) -> io::Result<File> {
    if fd < 0 {
        Err(io::Error::last_os_error())
    } else {
        // SAFETY: a successful open/openat transferred one fresh owned descriptor.
        Ok(unsafe { File::from_raw_fd(fd) })
    }
}
fn directory_errno() -> io::Result<*mut libc::c_int> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    return Ok(unsafe { libc::__errno_location() });
    #[cfg(target_os = "macos")]
    return Ok(unsafe { libc::__error() });
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
    Err(io::Error::other(
        "private directory enumeration unsupported on this platform",
    ))
}
impl Directory {
    pub fn open(path: &Path, private: bool) -> io::Result<Self> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let directory = Self {
            file,
            path: path.into(),
            private,
        };
        directory.validate()?;
        Ok(directory)
    }
    pub fn child(&self, component: &str, private: bool) -> io::Result<Self> {
        self.validate()?;
        let name = name(component)?;
        // SAFETY: valid directory descriptor and NUL-terminated single component.
        if unsafe { libc::mkdirat(self.file.as_raw_fd(), name.as_ptr(), 0o700) } < 0
            && io::Error::last_os_error().kind() != io::ErrorKind::AlreadyExists
        {
            return Err(io::Error::last_os_error());
        }
        let file = owned_file(unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        })?;
        let directory = Self {
            file,
            path: self.path.join(component),
            private,
        };
        directory.validate()?;
        self.sync()?;
        Ok(directory)
    }
    /// Open an existing child without creating it, for read-only evidence.
    pub fn open_child(&self, component: &str, private: bool) -> io::Result<Self> {
        self.validate()?;
        let name = name(component)?;
        // SAFETY: the retained directory descriptor and validated single
        // component bind this open beneath the owned parent.
        let file = owned_file(unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        })?;
        let directory = Self {
            file,
            path: self.path.join(component),
            private,
        };
        directory.validate()?;
        Ok(directory)
    }
    pub fn validate(&self) -> io::Result<()> {
        let opened = self.file.metadata()?;
        let current = fs::symlink_metadata(&self.path)?;
        check_dir(&opened, self.private)?;
        check_dir(&current, self.private)?;
        if (opened.dev(), opened.ino()) != (current.dev(), current.ino()) {
            return Err(io::Error::other("private metadata directory changed"));
        }
        Ok(())
    }
    pub fn sync(&self) -> io::Result<()> {
        self.validate()?;
        self.file.sync_all()?;
        self.validate()
    }
    fn open_leaf(&self, component: &str) -> io::Result<File> {
        let name = name(component)?;
        owned_file(unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY
                    | libc::O_NOFOLLOW
                    | libc::O_NONBLOCK
                    | libc::O_NOCTTY
                    | libc::O_CLOEXEC,
            )
        })
    }
    /// Pinned read-only leaf for bounded streaming adapters. The caller checks
    /// its expected identity/boundary and revalidates the directory after I/O.
    pub fn open_read(&self, component: &str) -> io::Result<File> {
        self.validate()?;
        let file = self.open_leaf(component)?;
        check_file(&file.metadata()?, usize::MAX)?;
        self.validate()?;
        Ok(file)
    }

    /// Independently opened directory stream, rooted at the pinned descriptor.
    /// Never follows a replaced path and never shares a consumed seek offset.
    pub fn names(&self, limit: usize) -> io::Result<Vec<std::ffi::OsString>> {
        use std::os::unix::ffi::OsStringExt;
        self.validate()?;
        let fd = unsafe {
            libc::openat(
                self.file.as_raw_fd(),
                c".".as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let pointer = unsafe { libc::fdopendir(fd) };
        if pointer.is_null() {
            let error = io::Error::last_os_error();
            unsafe { libc::close(fd) };
            return Err(error);
        }
        struct Stream(*mut libc::DIR);
        impl Drop for Stream {
            fn drop(&mut self) {
                unsafe { libc::closedir(self.0) };
            }
        }
        let stream = Stream(pointer);
        let mut names = Vec::new();
        loop {
            let errno = directory_errno()?;
            unsafe {
                *errno = 0;
            }
            let entry = unsafe { libc::readdir(stream.0) };
            if entry.is_null() {
                if unsafe { *errno } != 0 {
                    return Err(io::Error::last_os_error());
                }
                break;
            }
            let value = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) }.to_bytes();
            if value == b"." || value == b".." {
                continue;
            }
            if names.len() >= limit {
                return Err(io::Error::other("private metadata entry budget exceeded"));
            }
            names.push(std::ffi::OsString::from_vec(value.to_vec()));
        }
        self.validate()?;
        names.sort();
        Ok(names)
    }
    pub fn read(&self, component: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
        self.validate()?;
        let mut file = match self.open_leaf(component) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        let opened = file.metadata()?;
        check_file(&opened, limit)?;
        let mut bytes = Vec::new();
        (&mut file).take(limit as u64 + 1).read_to_end(&mut bytes)?;
        let latest = self.open_leaf(component)?.metadata()?;
        check_file(&latest, limit)?;
        if bytes.len() > limit
            || (
                opened.dev(),
                opened.ino(),
                opened.len(),
                opened.mtime(),
                opened.mtime_nsec(),
            ) != (
                latest.dev(),
                latest.ino(),
                latest.len(),
                latest.mtime(),
                latest.mtime_nsec(),
            )
        {
            return Err(io::Error::other("private metadata changed during read"));
        }
        self.validate()?;
        Ok(Some(bytes))
    }
    pub fn write(
        &self,
        component: &str,
        bytes: &[u8],
        expected: Option<&[u8]>,
        limit: usize,
    ) -> io::Result<()> {
        self.validate()?;
        let target = name(component)?;
        if bytes.len() > limit || self.read(component, limit)?.as_deref() != expected {
            return Err(io::Error::other("private metadata publication conflict"));
        }
        let (temporary, mut output) = loop {
            let leaf = name(&format!(
                ".agentsdock-private-{}-{}.tmp",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ))?;
            let fd = unsafe {
                libc::openat(
                    self.file.as_raw_fd(),
                    leaf.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            match owned_file(fd) {
                Ok(file) => break (leaf, file),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        };
        let result = (|| {
            output.write_all(bytes)?;
            output.sync_all()?;
            drop(output);
            self.validate()?;
            if self.read(component, limit)?.as_deref() != expected {
                return Err(io::Error::other("private metadata publication conflict"));
            }
            if unsafe {
                libc::renameat(
                    self.file.as_raw_fd(),
                    temporary.as_ptr(),
                    self.file.as_raw_fd(),
                    target.as_ptr(),
                )
            } < 0
            {
                return Err(io::Error::last_os_error());
            }
            self.sync()
        })();
        if result.is_err() {
            unsafe { libc::unlinkat(self.file.as_raw_fd(), temporary.as_ptr(), 0) };
        }
        result
    }
    pub fn remove(&self, component: &str, expected: Option<&[u8]>, limit: usize) -> io::Result<()> {
        let actual = self.read(component, limit)?;
        if actual.as_deref() != expected {
            return Err(io::Error::other("private metadata retirement conflict"));
        }
        if actual.is_some() {
            let component = name(component)?;
            if unsafe { libc::unlinkat(self.file.as_raw_fd(), component.as_ptr(), 0) } < 0 {
                return Err(io::Error::last_os_error());
            }
        }
        self.sync()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};
    struct Root(PathBuf);
    impl Root {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "native-private-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
            Self(path)
        }
        fn directory(&self) -> Directory {
            Directory::open(&self.0, true).unwrap()
        }
    }
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn publications_are_bounded_private_and_compare_expected_bytes() {
        let root = Root::new();
        let dir = root.directory();
        dir.write("entry", b"one", None, 4).unwrap();
        assert_eq!(
            fs::metadata(root.0.join("entry")).unwrap().mode() & 0o777,
            0o600
        );
        assert!(dir.read("entry", 2).is_err());
        assert!(dir.write("entry", b"two", None, 4).is_err());
        assert!(dir.write("entry", b"large", Some(b"one"), 4).is_err());
        assert_eq!(dir.read("entry", 4).unwrap().as_deref(), Some(&b"one"[..]));
        dir.write("entry", b"two", Some(b"one"), 4).unwrap();
        assert!(dir.remove("entry", Some(b"one"), 4).is_err());
        dir.remove("entry", Some(b"two"), 4).unwrap();
        dir.remove("entry", None, 4).unwrap();
    }
    #[test]
    fn unsafe_leaf_types_and_permissions_are_rejected_without_following() {
        let root = Root::new();
        let dir = root.directory();
        let other = Root::new();
        fs::write(other.0.join("target"), b"foreign").unwrap();
        symlink(other.0.join("target"), root.0.join("link")).unwrap();
        assert!(dir.write("link", b"bad", None, 20).is_err());
        assert!(dir.read("link", 20).is_err());
        assert_eq!(fs::read(other.0.join("target")).unwrap(), b"foreign");
        dir.write("hard", b"one", None, 4).unwrap();
        fs::hard_link(root.0.join("hard"), root.0.join("alias")).unwrap();
        assert!(dir.read("hard", 4).is_err());
        let fifo = CString::new(root.0.join("fifo").as_os_str().as_encoded_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(dir.read("fifo", 4).is_err());
        fs::write(root.0.join("public"), b"one").unwrap();
        fs::set_permissions(root.0.join("public"), fs::Permissions::from_mode(0o644)).unwrap();
        assert!(dir.read("public", 4).is_err());
        for name in ["", ".", "..", "../target", "a/b", "nul\0"] {
            assert!(dir.read(name, 4).is_err());
        }
    }
    #[test]
    fn exchanged_directory_cannot_redirect_a_writer() {
        let root = Root::new();
        let dir = root.directory();
        let child = dir.child("child", true).unwrap();
        fs::rename(root.0.join("child"), root.0.join("retired")).unwrap();
        fs::create_dir(root.0.join("child")).unwrap();
        fs::set_permissions(root.0.join("child"), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(child.write("entry", b"wrong", None, 8).is_err());
        assert!(!root.0.join("child/entry").exists());
        assert!(!root.0.join("retired/entry").exists());
        assert!(dir.child("../escape", true).is_err());
    }
}

#[cfg(test)]
mod enumeration_tests {
    use super::*;
    #[test]
    fn fresh_streams_are_repeatable_bounded_and_never_follow_a_replaced_path() {
        use std::os::unix::fs::PermissionsExt;
        let path = std::env::temp_dir().join(format!(
            "native-private-enumeration-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        let root = Directory::open(&path, true).unwrap();
        root.write("one", b"1", None, 4).unwrap();
        root.write("two", b"2", None, 4).unwrap();
        assert_eq!(root.names(2).unwrap(), root.names(2).unwrap());
        assert!(root.names(1).is_err());
        assert_eq!(root.names(2).unwrap().len(), 2);
        let moved = path.with_extension("retired");
        fs::rename(&path, &moved).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(root.names(10).is_err());
        fs::remove_dir_all(&path).unwrap();
        fs::remove_dir_all(&moved).unwrap();
    }
}
