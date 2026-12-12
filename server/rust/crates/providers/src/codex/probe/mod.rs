//! Single-attempt isolated native connection checks, never automatic retries.
mod context;
mod handler;
mod instructions;
mod policy;
mod report;
mod turns;
use super::{Error, ErrorKind, credentials::NewSelection};
use crate::owned::{Task, Tracker};
pub use policy::{Status, classify_failure, turn_overrides};
pub use report::Report;
use std::{collections::BTreeMap, ffi::OsString, path::PathBuf, time::Duration};
use tokio::sync::watch;

pub struct Spec {
    pub executable: PathBuf,
    /// Explicit empty private directory, retained until operation completion.
    pub workspace: PathBuf,
    pub environment: BTreeMap<OsString, OsString>,
}
#[derive(Clone)]
pub struct Service {
    tasks: Tracker,
    total: Duration,
    summary: Duration,
}
pub struct Operation {
    task: Task<Report>,
}
#[cfg(feature = "fixture-tools")]
pub fn fixture_contract() -> serde_json::Value {
    serde_json::json!({"tool":instructions::TOOL,"instructions":instructions::INSTRUCTIONS,"prompt":instructions::PROMPT,"summary_prompt":instructions::SUMMARY_PROMPT})
}
impl Service {
    pub fn new(limit: usize) -> Result<Self, Error> {
        if limit > 16 {
            return Err(Error::local(
                ErrorKind::Capacity,
                "connection check admission limit is too large",
            ));
        }
        Ok(Self {
            tasks: Tracker::new(limit)?,
            total: Duration::from_secs(45),
            summary: Duration::from_secs(10),
        })
    }
    #[cfg(feature = "fixture-tools")]
    pub fn with_fixture_timeouts(mut self, total: Duration, summary: Duration) -> Self {
        self.total = total;
        self.summary = summary;
        self
    }
    pub fn start(&self, spec: Spec, selected: NewSelection) -> Result<Operation, Error> {
        if spec.workspace.to_str().is_none() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "connection check workspace must have a Unicode path",
            ));
        }
        if selected.model().is_none() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "select a model before checking compatibility",
            ));
        }
        let total = self.total;
        let summary = self.summary;
        Ok(Operation {
            task: self
                .tasks
                .start(move |cancel| context::execute(spec, selected, cancel, total, summary))?,
        })
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.tasks.shutdown().await
    }
}
impl Operation {
    pub fn completion(&self) -> watch::Receiver<bool> {
        self.task.completion()
    }
    pub async fn wait(self) -> Result<Report, Error> {
        self.task.wait().await
    }
    pub async fn cancel_and_wait(self) -> Result<Report, Error> {
        self.task.cancel_and_wait().await
    }
}
