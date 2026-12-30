//! A pinned append descriptor. Publication failures poison this owner; callers
//! must reopen and explicitly recover instead of replaying an uncertain write.
use super::*;

#[derive(PartialEq, Eq)]
struct Stamp {
    device: u64,
    inode: u64,
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}
impl Stamp {
    #[cfg(windows)]
    fn read(file: &File) -> io::Result<Self> {
        let (device, inode) = identity(file)?;
        let meta = file.metadata()?;
        let time = meta
            .modified()?
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?;
        let modified = (time.as_secs() as i64, time.subsec_nanos() as i64);
        Ok(Self {
            device,
            inode,
            length: meta.len(),
            modified,
            changed: modified,
        })
    }
    #[cfg(unix)]
    fn read(file: &File) -> io::Result<Self> {
        let meta = file.metadata()?;
        check_file(&meta, usize::MAX)?;
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            length: meta.len(),
            modified: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        })
    }
}
pub struct Append {
    directory: Directory,
    component: String,
    file: File,
    stamp: Stamp,
    poisoned: bool,
}
impl Append {
    /// Cached checkpoint of the last validated publication. This is read-only
    /// evidence; it neither validates a new effect nor grants write authority.
    pub fn checkpoint(&self) -> (u64, u64, u64, i128) {
        (
            self.stamp.device,
            self.stamp.inode,
            self.stamp.length,
            self.stamp.modified.0 as i128 * 1_000_000_000 + self.stamp.modified.1 as i128,
        )
    }
    /// Caller owns the process fence and serializes all writers for this leaf.
    pub fn open(directory: Directory, component: &str) -> io::Result<Self> {
        directory.validate()?;
        #[cfg(unix)]
        let leaf = name(component)?;
        #[cfg(unix)]
        let file = owned_file(unsafe {
            libc::openat(
                directory.file.as_raw_fd(),
                leaf.as_ptr(),
                libc::O_RDWR
                    | libc::O_APPEND
                    | libc::O_CREAT
                    | libc::O_NOFOLLOW
                    | libc::O_NONBLOCK
                    | libc::O_NOCTTY
                    | libc::O_CLOEXEC,
                0o600,
            )
        })?;
        #[cfg(unix)]
        file.try_lock()
            .map_err(|_| io::Error::other("append journal already has an owner"))?;
        // A Windows byte-range lock would also block independent journal readers.
        #[cfg(windows)]
        let file = options()
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(FILE_SHARE_READ)
            .open(directory.path.join(checked(component)?))?;
        let stamp = Stamp::read(&file)?;
        directory.sync()?;
        let value = Self {
            directory,
            component: component.into(),
            file,
            stamp,
            poisoned: false,
        };
        value.validate()?;
        Ok(value)
    }
    fn validate(&self) -> io::Result<()> {
        if self.poisoned {
            return Err(io::Error::other("append owner requires recovery"));
        }
        self.directory.validate()?;
        if Stamp::read(&self.file)? != self.stamp
            || Stamp::read(&self.directory.open_read(&self.component)?)? != self.stamp
        {
            return Err(io::Error::other("append journal changed outside its owner"));
        }
        Ok(())
    }
    /// One explicit recovery/inspection pass over the pinned descriptor. The
    /// caller's parser decides whether a crash tail may be repaired. Failure
    /// retains the bytes and fences subsequent appends on this owner.
    pub fn recover<T>(&mut self, effect: impl FnOnce(&mut File) -> io::Result<T>) -> io::Result<T> {
        let result = (|| {
            self.validate()?;
            let result = effect(&mut self.file)?;
            self.file.sync_all()?;
            self.stamp = Stamp::read(&self.file)?;
            self.validate()?;
            Ok(result)
        })();
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
    /// A receipt means the full batch reached fsync. An error may have written
    /// a prefix; no further append is permitted until a new recovered owner.
    pub fn append(&mut self, bytes: &[u8]) -> io::Result<()> {
        let result = (|| {
            self.validate()?;
            #[cfg(windows)]
            std::io::Seek::seek(&mut self.file, std::io::SeekFrom::End(0))?;
            self.file.write_all(bytes)?;
            self.file.sync_all()?;
            let next = Stamp::read(&self.file)?;
            if next.length
                != self
                    .stamp
                    .length
                    .checked_add(bytes.len() as u64)
                    .ok_or_else(|| io::Error::other("append journal size overflow"))?
            {
                return Err(io::Error::other(
                    "append journal size changed outside its owner",
                ));
            }
            self.stamp = next;
            self.validate()
        })();
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }
}
