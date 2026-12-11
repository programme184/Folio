//! Source-serialized native fork effects and cancellation-resistant cleanup.
//! Retained failures are generation-local handoff evidence, not a durable
//! provider-binding ledger. The application must persist them before cutover.
mod observation;
mod operation;
mod worker;
use super::{Runtime, protocol};
use crate::codex::{Error, ErrorKind};
pub(super) use observation::Observation;
pub use operation::ForkOperation;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicU8, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Semaphore, oneshot, watch};
#[derive(Clone, Debug)]
pub struct ForkFailure {
    pub cause: Error,
    pub unretired_thread_ids: Vec<String>,
}
impl std::fmt::Display for ForkFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.cause.fmt(f)
    }
}
impl std::error::Error for ForkFailure {}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkCleanupRef {
    pub thread_id: String,
    pub source_thread_id: String,
}
pub(super) struct Shared {
    slots: Arc<Semaphore>,
    locks: Mutex<BTreeMap<String, Weak<tokio::sync::Mutex<()>>>>,
    pub active: AtomicUsize,
    pub changed: tokio::sync::Notify,
    pub stopping: watch::Sender<bool>,
    pub(super) retirements: Mutex<BTreeMap<String, ForkCleanupRef>>,
}
impl Shared {
    pub fn new(limit: usize) -> Self {
        let (stopping, _) = watch::channel(false);
        Self {
            slots: Arc::new(Semaphore::new(limit)),
            locks: Mutex::new(BTreeMap::new()),
            active: AtomicUsize::new(0),
            changed: tokio::sync::Notify::new(),
            stopping,
            retirements: Mutex::new(BTreeMap::new()),
        }
    }
    fn source_lock(&self, source: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.locks.lock().expect("native fork locks");
        locks.retain(|_, lock| lock.strong_count() > 0);
        if let Some(lock) = locks.get(source).and_then(Weak::upgrade) {
            return lock;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        locks.insert(source.into(), Arc::downgrade(&lock));
        lock
    }
}
impl Runtime {
    pub fn begin_fork(
        &self,
        source: &str,
        mut params: Value,
        last_turn: Option<&str>,
    ) -> Result<ForkOperation, Error> {
        let executor = tokio::runtime::Handle::try_current().map_err(|_| {
            Error::local(ErrorKind::Protocol, "native fork requires a Tokio runtime")
        })?;
        protocol::nonempty(source)?;
        if !params.is_object() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "native fork parameters must be an object",
            ));
        }
        if *self.inner.forks.stopping.borrow() || !self.client().ready() {
            return Err(Error::local(
                ErrorKind::Disconnected,
                "native fork generation is closing",
            ));
        }
        self.claim_thread(source)?;
        let permit = self
            .inner
            .forks
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::local(ErrorKind::Capacity, "native fork admission is full"))?;
        params["threadId"] = json!(source);
        params
            .as_object_mut()
            .expect("checked params")
            .entry("excludeTurns")
            .or_insert(json!(true));
        if let Some(turn) = last_turn {
            params["lastTurnId"] = json!(turn);
        }
        let (offer, receipt) = oneshot::channel();
        let (done, completion) = oneshot::channel();
        let (signal, wake) = watch::channel(false);
        let disposition = Arc::new(AtomicU8::new(operation::PENDING));
        self.inner.forks.active.fetch_add(1, Ordering::AcqRel);
        let guard = operation::WorkGuard {
            shared: self.inner.forks.clone(),
            _permit: permit,
        };
        executor.spawn(worker::run(worker::Job {
            runtime: self.clone(),
            source: source.into(),
            params,
            offer,
            done,
            disposition: disposition.clone(),
            wake,
            guard,
        }));
        Ok(ForkOperation {
            offer: receipt,
            done: completion,
            disposition,
            signal,
        })
    }
    pub async fn fork_thread(
        &self,
        source: &str,
        params: Value,
        last_turn: Option<&str>,
    ) -> Result<String, ForkFailure> {
        self.begin_fork(source, params, last_turn)
            .map_err(|cause| ForkFailure {
                cause,
                unretired_thread_ids: vec![],
            })?
            .wait()
            .await
    }
    pub async fn drain_forks(&self) {
        loop {
            let changed = self.inner.forks.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.inner.forks.active.load(Ordering::Acquire) == 0 {
                return;
            }
            changed.await;
        }
    }
    pub fn pending_fork_cleanup(&self) -> Vec<ForkCleanupRef> {
        self.inner
            .forks
            .retirements
            .lock()
            .expect("native fork retirement")
            .values()
            .cloned()
            .collect()
    }
    pub async fn retry_fork_cleanup(&self, id: &str) -> Result<bool, Error> {
        let reference = self
            .inner
            .forks
            .retirements
            .lock()
            .expect("native fork retirement")
            .get(id)
            .cloned();
        let Some(reference) = reference else {
            return Ok(false);
        };
        self.retire_fork_child(&reference.thread_id, &reference.source_thread_id)
            .await?;
        let mut refs = self
            .inner
            .forks
            .retirements
            .lock()
            .expect("native fork retirement");
        if refs.get(id) == Some(&reference) {
            refs.remove(id);
        }
        Ok(true)
    }
    pub(super) fn claim_thread(&self, id: &str) -> Result<(), Error> {
        let refs = self
            .inner
            .forks
            .retirements
            .lock()
            .expect("native fork retirement");
        if refs.contains_key(id) {
            return Err(Error::local(
                ErrorKind::Ownership,
                "native fork retirement owns this thread",
            ));
        }
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        if state.closed {
            return Err(Error::local(
                ErrorKind::Disconnected,
                "native generation closed",
            ));
        }
        state.known.insert(id.into());
        state.claims.insert(id.into());
        Ok(())
    }
    fn retain_fork_child(&self, id: &str, source: &str) -> bool {
        let mut refs = self
            .inner
            .forks
            .retirements
            .lock()
            .expect("native fork retirement");
        let state = self.inner.owned.state.lock().expect("native ownership");
        if state.claims.contains(id) || state.active.contains_key(id) {
            return false;
        }
        refs.entry(id.into()).or_insert_with(|| ForkCleanupRef {
            thread_id: id.into(),
            source_thread_id: source.into(),
        });
        true
    }
    async fn retire_fork_child(&self, id: &str, source: &str) -> Result<(), Error> {
        if id == source {
            return Err(Error::local(
                ErrorKind::Ownership,
                "native fork cleanup cannot retire its source",
            ));
        }
        let owned = Arc::downgrade(&self.inner.owned);
        let candidate = id.to_owned();
        let guard = Arc::new(move || {
            owned.upgrade().is_some_and(|owned| {
                let state = owned.state.lock().expect("native ownership");
                !state.claims.contains(&candidate) && !state.active.contains_key(&candidate)
            })
        });
        protocol::acknowledgement(
            self.request(
                "thread/delete",
                json!({"threadId":id}),
                Some(self.inner.options.lifecycle_timeout),
                None,
                Some(guard),
            )
            .await?
            .value,
        )?;
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        state.loaded.remove(id);
        // Preserve identity evidence while any fork worker can still refer to it.
        Ok(())
    }
}
