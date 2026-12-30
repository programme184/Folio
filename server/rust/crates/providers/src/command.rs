//! Bounded one-shot provider utilities with explicit environment and owned
//! process groups. Raw output never enters error/Debug diagnostics.
#[cfg(all(test, unix))]
mod tests;
mod worker;
use crate::codex::{Delivery, Error, ErrorKind};
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, time::Duration};
use tokio::sync::watch;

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
    tasks: crate::owned::Tracker,
}
impl Runner {
    pub fn new(limit: usize) -> Result<Self, Error> {
        Ok(Self {
            tasks: crate::owned::Tracker::new(limit)?,
        })
    }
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
        Ok(Operation {
            task: self.tasks.start(move |cancel| worker::run(spec, cancel))?,
        })
    }
    /// Fence new admission and join cleanup even after a caller disappears.
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.tasks.shutdown().await
    }
}
pub struct Operation {
    task: crate::owned::Task<Output>,
}
impl Operation {
    pub fn completion(&self) -> watch::Receiver<bool> {
        self.task.completion()
    }
    pub async fn wait(self) -> Result<Output, Error> {
        self.task.wait().await
    }
    pub async fn cancel_and_wait(self) -> Result<Output, Error> {
        self.task.cancel_and_wait().await
    }
}
