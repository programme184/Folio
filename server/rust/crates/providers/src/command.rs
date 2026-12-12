//! Bounded one-shot provider utilities with explicit environment and owned
//! process groups. Raw output never enters error/Debug diagnostics.
#[cfg(test)]
mod tests;
mod worker;
use crate::codex::{Delivery, Error, ErrorKind};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{Semaphore, oneshot, watch};

pub struct Spec {
    pub executable: PathBuf,
    pub arguments: Vec<OsString>,
    pub cwd: PathBuf,
    pub environment: BTreeMap<OsString, OsString>,
    pub input: Vec<u8>,
    pub timeout: Duration,
    pub exit_grace: Duration,
    pub stream_limit: usize,
    /// Probe/catalog utilities can request private generated files without
    /// changing permissions of ordinary native agent tool output.
    pub private_outputs: bool,
}

pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}
impl std::fmt::Debug for Output {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OwnedCommandOutput(<redacted>)")
    }
}

#[derive(Clone)]
pub struct Runner {
    permits: Arc<Semaphore>,
    jobs: Arc<Mutex<Jobs>>,
}
#[derive(Default)]
struct Jobs {
    closed: bool,
    next: u64,
    active: BTreeMap<u64, (watch::Sender<bool>, watch::Receiver<bool>)>,
}
impl Runner {
    pub fn new(limit: usize) -> Result<Self, Error> {
        if limit == 0 || limit > 1024 {
            return Err(Error::local(
                ErrorKind::Capacity,
                "invalid native command admission limit",
            ));
        }
        Ok(Self {
            permits: Arc::new(Semaphore::new(limit)),
            jobs: Arc::new(Mutex::new(Jobs::default())),
        })
    }
    /// Admission is synchronous. Once admitted, an owned worker retains the
    /// permit/process through cleanup even when its caller future disappears.
    pub fn start(&self, spec: Spec) -> Result<Operation, Error> {
        if spec.stream_limit == 0
            || spec.stream_limit > 64 * 1024 * 1024
            || spec.input.len() > spec.stream_limit
            || spec.timeout.is_zero()
            || tokio::time::Instant::now()
                .checked_add(spec.timeout)
                .is_none()
            || spec.exit_grace > Duration::from_secs(60)
        {
            return Err(Error::local(
                ErrorKind::Protocol,
                "invalid native command limits",
            ));
        }
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| {
            Error::local(
                ErrorKind::Closed,
                "native command requires an active Tokio runtime",
            )
        })?;
        let mut jobs = self.jobs.lock().expect("native command jobs");
        if jobs.closed {
            return Err(Error::local(
                ErrorKind::Closed,
                "native command admission is closed",
            ));
        }
        let id = jobs.next.checked_add(1).ok_or_else(|| {
            Error::local(ErrorKind::Capacity, "native command identity exhausted")
        })?;
        let permit =
            self.permits.clone().try_acquire_owned().map_err(|_| {
                Error::local(ErrorKind::Capacity, "native command admission is busy")
            })?;
        let (stop, cancel) = watch::channel(false);
        let (done, completion) = watch::channel(false);
        let (send, result) = oneshot::channel();
        jobs.next = id;
        jobs.active.insert(id, (stop.clone(), completion.clone()));
        let jobs = self.jobs.clone();
        runtime.spawn(async move {
            let output = worker::run(spec, cancel).await;
            drop(permit);
            jobs.lock().expect("native command jobs").active.remove(&id);
            done.send_replace(true);
            let _ = send.send(output);
        });
        Ok(Operation {
            stop,
            completion,
            result,
        })
    }
    /// Fence new admission and join every admitted worker, including jobs
    /// whose original caller disappeared. Call while the Tokio runtime lives.
    pub async fn shutdown(&self) -> Result<(), Error> {
        let jobs = {
            let mut jobs = self.jobs.lock().expect("native command jobs");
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
                "native command cleanup worker stopped",
            ))
        } else {
            Ok(())
        }
    }
}

pub struct Operation {
    stop: watch::Sender<bool>,
    completion: watch::Receiver<bool>,
    result: oneshot::Receiver<Result<Output, Error>>,
}
impl Drop for Operation {
    fn drop(&mut self) {
        self.stop.send_replace(true);
    }
}
impl Operation {
    pub fn completion(&self) -> watch::Receiver<bool> {
        self.completion.clone()
    }
    pub async fn wait(mut self) -> Result<Output, Error> {
        (&mut self.result)
            .await
            .map_err(|_| Error::local(ErrorKind::Disconnected, "native command worker stopped"))?
    }
    pub async fn cancel_and_wait(self) -> Result<Output, Error> {
        self.stop.send_replace(true);
        self.wait().await
    }
}
