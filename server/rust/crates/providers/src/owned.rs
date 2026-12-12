//! Shared bounded admission and cancellation-owned completion for provider jobs.
use crate::codex::{Error, ErrorKind};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};
use tokio::sync::{Semaphore, oneshot, watch};
#[derive(Clone)]
pub(crate) struct Tracker {
    permits: Arc<Semaphore>,
    jobs: Arc<Mutex<Jobs>>,
}
#[derive(Default)]
struct Jobs {
    closed: bool,
    next: u64,
    active: BTreeMap<u64, (watch::Sender<bool>, watch::Receiver<bool>)>,
}
impl Tracker {
    pub fn new(limit: usize) -> Result<Self, Error> {
        if limit == 0 || limit > 1024 {
            return Err(Error::local(
                ErrorKind::Capacity,
                "invalid native operation admission limit",
            ));
        }
        Ok(Self {
            permits: Arc::new(Semaphore::new(limit)),
            jobs: Arc::new(Mutex::new(Jobs::default())),
        })
    }
    pub(crate) fn start<T, F, Fut>(&self, work: F) -> Result<Task<T>, Error>
    where
        T: Send + 'static,
        F: FnOnce(watch::Receiver<bool>) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T, Error>> + Send + 'static,
    {
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
            Error::local(
                ErrorKind::Closed,
                "native operation requires an active Tokio runtime",
            )
        })?;
        let mut jobs = self.jobs.lock().expect("native operation jobs");
        if jobs.closed {
            return Err(Error::local(
                ErrorKind::Closed,
                "native operation admission is closed",
            ));
        }
        let id = jobs.next.checked_add(1).ok_or_else(|| {
            Error::local(ErrorKind::Capacity, "native operation identity exhausted")
        })?;
        let permit =
            self.permits.clone().try_acquire_owned().map_err(|_| {
                Error::local(ErrorKind::Capacity, "native operation admission is busy")
            })?;
        let (stop, cancel) = watch::channel(false);
        let (done, completion) = watch::channel(false);
        let (send, result) = oneshot::channel();
        jobs.next = id;
        jobs.active.insert(id, (stop.clone(), completion.clone()));
        let jobs = self.jobs.clone();
        runtime.spawn(async move {
            let output = work(cancel).await;
            drop(permit);
            jobs.lock()
                .expect("native operation jobs")
                .active
                .remove(&id);
            done.send_replace(true);
            let _ = send.send(output);
        });
        Ok(Task {
            stop,
            completion,
            result,
        })
    }
    /// Fence new admission and join every admitted worker, including jobs
    /// whose original caller disappeared. Call while the Tokio runtime lives.
    pub async fn shutdown(&self) -> Result<(), Error> {
        let jobs = {
            let mut jobs = self.jobs.lock().expect("native operation jobs");
            jobs.closed = true;
            self.permits.close();
            jobs.active.values().cloned().collect::<Vec<_>>()
        };
        for (stop, _) in &jobs {
            stop.send_replace(true);
        }
        let mut failed = false;
        for (_, mut completion) in jobs {
            if completion.wait_for(|done| *done).await.is_err() {
                failed = true;
            }
        }
        if failed {
            Err(Error::local(
                ErrorKind::Disconnected,
                "native operation cleanup worker stopped",
            ))
        } else {
            Ok(())
        }
    }
}

pub(crate) struct Task<T> {
    stop: watch::Sender<bool>,
    completion: watch::Receiver<bool>,
    result: oneshot::Receiver<Result<T, Error>>,
}
impl<T> Drop for Task<T> {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}
impl<T> Task<T> {
    pub fn completion(&self) -> watch::Receiver<bool> {
        self.completion.clone()
    }
    pub async fn wait(mut self) -> Result<T, Error> {
        (&mut self.result)
            .await
            .map_err(|_| Error::local(ErrorKind::Disconnected, "native operation worker stopped"))?
    }
    pub async fn cancel_and_wait(self) -> Result<T, Error> {
        self.stop.send_replace(true);
        self.wait().await
    }
}
