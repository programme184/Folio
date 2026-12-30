//! Windows state files. Keep directory handles open without delete sharing so
//! an ancestor cannot be renamed while a child operation is in progress.
#[path = "private_directory/append.rs"]
mod append;
pub use append::Append;
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE,
    GetFileInformationByHandle,
};

pub fn identity(file: &File) -> io::Result<(u64, u64)> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the borrowed file owns the handle and info is writable for the call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 && info.nNumberOfLinks != 1)
    {
        return Err(io::Error::other("unsafe metadata link"));
    }
    Ok((
        info.dwVolumeSerialNumber as u64,
        ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64,
    ))
}

fn checked(name: &str) -> io::Result<&str> {
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    if name.is_empty()
        || name.contains(['/', '\\', ':', '\0'])
        || name.ends_with([' ', '.'])
        || matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        )
        || (stem.starts_with("COM") || stem.starts_with("LPT")) && stem[3..].chars().count() == 1
    {
        return Err(io::Error::other("invalid private metadata name"));
    }
    Ok(name)
}

fn options() -> OpenOptions {
    let mut opts = OpenOptions::new();
    opts.read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
    opts
}

pub struct Directory {
    path: PathBuf,
    _pins: Arc<(File, Option<Directory>)>,
}

impl Directory {
    pub fn validate(&self) -> io::Result<()> {
        let current = Self::open(&self.path, true)?;
        if current.file_identity()? != self.file_identity()? {
            return Err(io::Error::other("private metadata directory changed"));
        }
        Ok(())
    }
    pub fn names(&self, limit: usize) -> io::Result<Vec<std::ffi::OsString>> {
        self.validate()?;
        let mut names = Vec::new();
        for entry in self.read_entries()? {
            if names.len() >= limit {
                return Err(io::Error::other("too many directory entries"));
            }
            names.push(entry?.file_name());
        }
        self.validate()?;
        Ok(names)
    }
    pub fn open(path: &Path, _private: bool) -> io::Result<Self> {
        Self::pin(path.to_owned(), None)
    }
    fn pin(path: PathBuf, parent: Option<Self>) -> io::Result<Self> {
        let file = options()
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)?;
        identity(&file)?;
        if !file.metadata()?.is_dir() {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Self {
            path,
            _pins: Arc::new((file, parent)),
        })
    }
    pub fn open_child(&self, component: &str, _private: bool) -> io::Result<Self> {
        let parent = Self {
            path: self.path.clone(),
            _pins: self._pins.clone(),
        };
        Self::pin(self.path.join(checked(component)?), Some(parent))
    }
    pub fn child(&self, component: &str, private: bool) -> io::Result<Self> {
        match fs::create_dir(self.path.join(checked(component)?)) {
            Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
            _ => {}
        }
        self.open_child(component, private)
    }
    pub fn create_entry(&self, name: &str, directory: bool) -> io::Result<File> {
        let path = self.path.join(checked(name)?);
        if directory {
            fs::create_dir(&path)?;
            let child = self.open_child(name, false)?;
            return child._pins.0.try_clone();
        }
        let f = options().write(true).create_new(true).open(path)?;
        identity(&f)?;
        f.sync_all()?;
        Ok(f)
    }
    pub fn read_entries(&self) -> io::Result<fs::ReadDir> {
        fs::read_dir(&self.path)
    }
    pub fn file_identity(&self) -> io::Result<(u64, u64)> {
        identity(&self._pins.0)
    }
    pub fn open_regular(&self, name: &str) -> io::Result<File> {
        let f = options().open(self.path.join(checked(name)?))?;
        identity(&f)?;
        if !f.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        Ok(f)
    }
    pub fn open_read(&self, name: &str) -> io::Result<File> {
        self.validate()?;
        let file = self.open_regular(name)?;
        self.validate()?;
        Ok(file)
    }
    pub fn replace_text(
        &self,
        name: &str,
        bytes: &[u8],
        unchanged: impl FnOnce() -> bool,
    ) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::ReplaceFileW;
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let target = self.path.join(checked(name)?);
        let tmp = self.path.join(format!(
            ".folio-edit-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut f = options().write(true).create_new(true).open(&tmp)?;
        let result = (|| {
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            if !unchanged() {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            let wide = |p: &Path| {
                p.as_os_str()
                    .encode_wide()
                    .chain(Some(0))
                    .collect::<Vec<_>>()
            };
            let dest = wide(&target);
            let src = wide(&tmp);
            // SAFETY: both paths are live NUL-terminated UTF-16. Preserve the destination ACL.
            if unsafe {
                ReplaceFileW(
                    dest.as_ptr(),
                    src.as_ptr(),
                    std::ptr::null(),
                    0,
                    std::ptr::null(),
                    std::ptr::null(),
                )
            } == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }

    pub fn lock_file(&self, component: &str) -> io::Result<File> {
        let file = options()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.path.join(checked(component)?))?;
        identity(&file)?;
        Ok(file)
    }
    // Windows flushes file contents before publication. Directory handles
    // cannot be flushed like Unix directory descriptors; use write-through
    // renames for publication and recheck the held directory here.
    pub fn sync(&self) -> io::Result<()> {
        identity(&self._pins.0).map(|_| ())
    }
    pub fn read(&self, component: &str, limit: usize) -> io::Result<Option<Vec<u8>>> {
        let file = match options().open(self.path.join(checked(component)?)) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        identity(&file)?;
        let mut data = Vec::new();
        file.take((limit as u64).saturating_add(1))
            .read_to_end(&mut data)?;
        if data.len() > limit {
            return Err(io::Error::other("oversized private metadata file"));
        }
        Ok(Some(data))
    }
    pub fn write(
        &self,
        component: &str,
        bytes: &[u8],
        expected: Option<&[u8]>,
        limit: usize,
    ) -> io::Result<()> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dest = self.path.join(checked(component)?);
        if bytes.len() > limit || self.read(component, limit)?.as_deref() != expected {
            return Err(io::Error::other("private metadata publication conflict"));
        }
        let tmp = self.path.join(format!(
            ".folio-{}-{}.tmp",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let mut f = options().write(true).create_new(true).open(&tmp)?;
        let result = (|| {
            f.write_all(bytes)?;
            f.sync_all()?;
            drop(f);
            if self.read(component, limit)?.as_deref() != expected {
                return Err(io::Error::other("private metadata changed"));
            }
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Storage::FileSystem::{
                MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
            };
            let wide = |path: &Path| {
                path.as_os_str()
                    .encode_wide()
                    .chain([0])
                    .collect::<Vec<_>>()
            };
            let (src, dst) = (wide(&tmp), wide(&dest));
            let flags = MOVEFILE_WRITE_THROUGH
                | if expected.is_some() {
                    MOVEFILE_REPLACE_EXISTING
                } else {
                    0
                };
            // SAFETY: both paths are NUL-terminated and live until the call returns.
            if unsafe { MoveFileExW(src.as_ptr(), dst.as_ptr(), flags) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result
    }
    pub fn remove(&self, component: &str, expected: Option<&[u8]>, limit: usize) -> io::Result<()> {
        if self.read(component, limit)?.as_deref() != expected {
            return Err(io::Error::other("private metadata removal conflict"));
        }
        if expected.is_some() {
            fs::remove_file(self.path.join(checked(component)?))?
        }
        Ok(())
    }
}

// Only callers holding the process lease may retire a session. Pin each entry
// without delete sharing and request deletion on the verified handle itself.
impl Directory {
    pub fn entries(&self) -> io::Result<Vec<String>> {
        fs::read_dir(&self.path)?
            .map(|entry| {
                entry?
                    .file_name()
                    .into_string()
                    .map_err(|_| io::Error::other("invalid entry name"))
            })
            .collect()
    }
    pub fn retire_tree(
        &self,
        name: &str,
        owns: impl Fn(&Self) -> io::Result<bool>,
    ) -> io::Result<bool> {
        self.retire(name, 0, Some(&owns))
    }
    /// Pin the entry itself for an operation that must not follow a link or
    /// act on a replacement after checking the revision.
    pub fn mutation_handle(&self, name: &str) -> io::Result<File> {
        let file = options()
            .access_mode(0x80010000) // GENERIC_READ | DELETE
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(checked(name)?))?;
        identity(&file)?;
        Ok(file)
    }
    pub fn rename_handle(&self, file: &File, name: &str) -> io::Result<()> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_RENAME_INFO, FileRenameInfo, SetFileInformationByHandle,
        };
        let dest = self.path.join(checked(name)?);
        let wide: Vec<u16> = dest.as_os_str().encode_wide().collect();
        if wide.len() > 32767 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Allocate aligned space for the variable-length filename. All flags
        // stay zero, including ReplaceIfExists.
        let bytes = std::mem::size_of::<FILE_RENAME_INFO>() + wide.len() * 2;
        let mut data = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
        let info = data.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        // SAFETY: info is aligned and its allocation includes the full UTF-16
        // tail. Both the allocation and the borrowed handle outlive the call.
        let ok = unsafe {
            (*info).FileNameLength = (wide.len() * 2) as u32;
            std::ptr::copy_nonoverlapping(
                wide.as_ptr(),
                std::ptr::addr_of_mut!((*info).FileName).cast(),
                wide.len(),
            );
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileRenameInfo,
                info.cast(),
                bytes as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
    fn retire(
        &self,
        name: &str,
        depth: usize,
        owns: Option<&dyn Fn(&Self) -> io::Result<bool>>,
    ) -> io::Result<bool> {
        if depth > 128 {
            return Err(io::Error::other("excessive nesting"));
        }
        let path = self.path.join(checked(name)?);
        let file = match self.mutation_handle(name) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let directory = file.metadata()?.is_dir();
        if !directory && owns.is_some() {
            return Ok(false);
        }
        let entry = Self {
            path,
            _pins: Arc::new((file, None)),
        };
        if directory {
            if let Some(check) = owns {
                if !check(&entry)? {
                    return Ok(false);
                }
            }
            for child in entry.entries()? {
                entry.retire(&child, depth + 1, None)?;
            }
        }
        Self::delete_handle(&entry._pins.0)?;
        Ok(true)
    }
    pub fn delete_handle(file: &File) -> io::Result<()> {
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_DISPOSITION_INFO, FileDispositionInfo, SetFileInformationByHandle,
        };
        let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
        // SAFETY: the handle and structure live through this synchronous call.
        if unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle(),
                FileDispositionInfo,
                (&disposition as *const FILE_DISPOSITION_INFO).cast(),
                std::mem::size_of_val(&disposition) as u32,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn append_allows_readers_and_excludes_other_writers() -> io::Result<()> {
        let temp = std::env::temp_dir().join(format!("folio-append-{}", std::process::id()));
        fs::create_dir(&temp)?;
        let open = || Directory::open(&temp, true);
        let mut writer = Append::open(open()?, "journal")?;
        writer.append(b"one\n")?;
        assert!(Append::open(open()?, "journal").is_err());
        assert_eq!(open()?.read("journal", 20)?.unwrap(), b"one\n");
        let id = writer.checkpoint();
        drop(writer);
        let mut writer = Append::open(open()?, "journal")?;
        assert_eq!(writer.checkpoint(), id);
        writer.recover(|file| {
            use std::io::Seek;
            file.rewind()
        })?;
        writer.append(b"two\n")?;
        assert_eq!(open()?.read("journal", 20)?.unwrap(), b"one\ntwo\n");
        drop(writer);
        fs::remove_file(temp.join("journal"))?;
        fs::remove_dir(temp)
    }

    #[test]
    fn metadata_checks_and_replacement() -> io::Result<()> {
        let temp = std::env::temp_dir().join(format!(
            "folio-storage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&temp)?;
        let root = Directory::open(&temp, true)?;
        let dir = root.child("records", true)?;
        for bad in [
            "..",
            "C:",
            "a\\b",
            "a/b",
            "name:stream",
            "CON",
            "aux.txt",
            "trailing.",
        ] {
            assert!(dir.read(bad, 100).is_err());
        }
        dir.write("first", b"before", None, 10)?;
        assert!(
            dir.write("first", b"unexpected", Some(b"stale"), 10)
                .is_err()
        );
        assert!(dir.read("first", 3).is_err());
        dir.write("first", b"after", Some(b"before"), 10)?;
        assert_eq!(dir.read("first", 10)?.unwrap(), b"after");
        let alias = temp.join("alias");
        fs::hard_link(temp.join("records/first"), &alias)?;
        assert!(dir.read("first", 10).is_err());
        fs::remove_file(&alias)?;
        drop(dir);
        assert!(!root.retire_tree("records", |_| Ok(false))?);
        assert!(root.retire_tree("records", |_| Ok(true))?);
        drop(root);
        fs::remove_dir(temp)
    }
}
