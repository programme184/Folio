//! Shared admission follows the event allocation through queue, disk, receipt
//! and broadcast clones. This bounds serialized event credits, not all host RAM.
use super::*;
use std::{ops::Deref, sync::OnceLock};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[derive(Clone)]
pub struct Budget {
    pub(super) bytes: Arc<Semaphore>,
    pub(super) writers: Arc<Semaphore>,
    pub(super) capacity: usize,
}
impl Budget {
    pub fn new(bytes: usize, writers: usize) -> Result<Self> {
        if !(1024..=1024 * 1024 * 1024).contains(&bytes)
            || bytes > Semaphore::MAX_PERMITS
            || !(1..=1024).contains(&writers)
        {
            return Err(Error::InvalidBatch);
        }
        Ok(Self {
            bytes: Arc::new(Semaphore::new(bytes)),
            writers: Arc::new(Semaphore::new(writers)),
            capacity: bytes,
        })
    }
    pub(super) fn process() -> Self {
        static DEFAULT: OnceLock<Budget> = OnceLock::new();
        DEFAULT
            .get_or_init(|| Self::new(64 * 1024 * 1024, 64).expect("native journal process budget"))
            .clone()
    }
    pub fn available_bytes(&self) -> usize {
        self.bytes.available_permits()
    }
    pub fn available_writers(&self) -> usize {
        self.writers.available_permits()
    }
}
pub struct Publication {
    records: Vec<Value>,
    _credit: OwnedSemaphorePermit,
    pub(crate) origin: crate::writer::Origin,
    pub(crate) start: u64,
}
impl Publication {
    pub(super) fn new(
        records: Vec<Value>,
        credit: OwnedSemaphorePermit,
        origin: crate::writer::Origin,
        start: u64,
    ) -> Self {
        Self {
            records,
            _credit: credit,
            origin,
            start,
        }
    }
}
impl Deref for Publication {
    type Target = Vec<Value>;
    fn deref(&self) -> &Self::Target {
        &self.records
    }
}
impl serde::Serialize for Publication {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.records.serialize(serializer)
    }
}
