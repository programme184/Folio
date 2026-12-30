//! Explicit endpoint I/O, separate from native SDK compatibility and settings.
mod capability;
mod credentials;
mod decode;
mod discovery;
mod probe;
pub use probe::Gemini;
mod target;
#[cfg(test)]
mod tests;
mod transport;
use crate::{
    codex::Error,
    owned::{Task, Tracker},
};
pub use capability::discovered_capability;
use serde_json::Value;
pub use target::{Authentication, Protocol, Target};
use tokio::sync::watch;

#[derive(Clone)]
pub struct Service {
    tasks: Tracker,
    client: reqwest::Client,
    discovery: reqwest::Client,
}
pub struct Operation<T> {
    task: Task<T>,
}
impl Service {
    pub fn new(limit: usize) -> Result<Self, Error> {
        Ok(Self {
            tasks: Tracker::new(limit)?,
            client: transport::client(10)?,
            discovery: transport::client(3)?,
        })
    }
    /// Inventory reads never establish model or credential compatibility.
    pub fn discover(&self, target: Target) -> Result<Operation<Value>, Error> {
        let client = self.discovery.clone();
        Ok(Operation {
            task: self.tasks.start(move |cancel| async move {
                transport::owned(cancel, discovery::run(&client, &target)).await
            })?,
        })
    }
    /// A public inventory cannot prove key acceptance: non-router endpoints
    /// must reject the unauthenticated control request as well.
    pub fn check_credentials(
        &self,
        target: Target,
    ) -> Result<Operation<credentials::Report>, Error> {
        let client = self.client.clone();
        Ok(Operation {
            task: self.tasks.start(move |cancel| async move {
                transport::owned(cancel, credentials::run(&client, &target)).await
            })?,
        })
    }
    pub async fn shutdown(&self) -> Result<(), Error> {
        self.tasks.shutdown().await
    }
}
pub use credentials::Report as CredentialReport;
pub use credentials::Status as CredentialStatus;
impl<T> Operation<T> {
    pub fn completion(&self) -> watch::Receiver<bool> {
        self.task.completion()
    }
    pub async fn wait(self) -> Result<T, Error> {
        self.task.wait().await
    }
    pub async fn cancel_and_wait(self) -> Result<T, Error> {
        self.task.cancel_and_wait().await
    }
}
