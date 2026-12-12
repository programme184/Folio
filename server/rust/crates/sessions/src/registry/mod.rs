//! Native session registry and bounded asynchronous persistence owner.
//!
//! Once a message enters the actor, dropping its caller does not cancel its
//! filesystem write. Immutable snapshots remain readable during publication;
//! the single writer prevents an older snapshot landing after a newer one.
mod claim;
mod effect;
pub use effect::{
    CommittedEffect, CommittedStep, CommittedWorkflow, EffectFuture, WorkflowCheck, WorkflowFuture,
};
mod command;
mod disk;
#[cfg(feature = "fixture-tools")]
pub mod fixtures;
mod journal;
mod worker;
use agentsdock_lifecycle::ProcessOwnership;
pub use command::Command;
use indexmap::IndexMap;
use serde_json::Value;
use std::{sync::Arc, time::Duration};
use tokio::sync::{mpsc, oneshot};

#[derive(Clone, Debug)]
pub struct Error {
    pub status: u16,
    pub message: String,
}
impl Error {
    fn storage(message: impl Into<String>) -> Self {
        Self {
            status: 500,
            message: message.into(),
        }
    }
    fn ownership(message: String) -> Self {
        Self {
            status: 503,
            message,
        }
    }
    fn closed() -> Self {
        Self {
            status: 503,
            message: "session registry is closed".into(),
        }
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for Error {}
impl From<crate::Error> for Error {
    fn from(error: crate::Error) -> Self {
        Self {
            status: match &error {
                crate::Error::Rule(code, _) | crate::Error::Message(code, _) => *code,
                _ => 400,
            },
            message: error.to_string(),
        }
    }
}
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Copy, Default)]
pub enum SaveMode {
    /// Acknowledges memory admission; use flush/shutdown to observe persistence.
    Deferred,
    #[default]
    Flush,
    Durable,
}
#[derive(Clone, Copy)]
pub struct Config {
    pub debounce: Duration,
    pub max_latency: Duration,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(250),
            max_latency: Duration::from_secs(2),
        }
    }
}
impl Config {
    /// Current names take precedence even when present but malformed, matching
    /// legacy setting lookup. Fail invalid native timer configuration closed.
    pub fn from_settings(get: impl Fn(&str) -> Option<String>) -> Result<Self> {
        fn seconds(
            get: &impl Fn(&str) -> Option<String>,
            suffix: &str,
            default: f64,
        ) -> Result<Duration> {
            let value = get(&format!("AGENTSDOCK_{suffix}"))
                .or_else(|| get(&format!("ZENITHBOT_{suffix}")));
            let seconds = match value {
                Some(value) => value
                    .trim()
                    .parse::<f64>()
                    .map_err(|_| Error::storage("invalid session save timer"))?,
                None => default,
            };
            if !seconds.is_finite() {
                return Err(Error::storage("invalid session save timer"));
            }
            Duration::try_from_secs_f64(seconds.max(0.0))
                .map_err(|_| Error::storage("invalid session save timer"))
        }
        let debounce = seconds(&get, "SESSIONS_SAVE_DEBOUNCE_SECONDS", 0.25)?;
        let max_latency = seconds(&get, "SESSIONS_SAVE_MAX_LATENCY_SECONDS", 2.0)?.max(debounce);
        // Instant arithmetic must never panic in the worker on bad settings.
        if tokio::time::Instant::now()
            .checked_add(max_latency)
            .is_none()
        {
            return Err(Error::storage("session save timer exceeds clock range"));
        }
        Ok(Self {
            debounce,
            max_latency,
        })
    }
}
pub type Records = IndexMap<String, Arc<Value>>;
#[derive(Clone, Debug)]
pub struct Snapshot {
    pub records: Arc<Records>,
    pub revision: u64,
    pub persisted_revision: u64,
    pub durable_revision: u64,
    pub writes: u64,
    pub last_write_failed: bool,
    pub recovery_required: bool,
    pub pending_cleanup: usize,
}
#[derive(Clone, Debug)]
pub struct Receipt {
    pub revision: u64,
    pub value: Value,
}
type Reply = oneshot::Sender<Result<Receipt>>;
enum Message {
    Effect {
        effect: CommittedWorkflow,
        check: Option<WorkflowCheck>,
        baseline_attempted: bool,
        reply: Reply,
    },
    Cleanup(Reply),
    Snapshot(oneshot::Sender<Result<Snapshot>>),
    Transaction {
        command: Command,
        expected: Option<u64>,
        baseline_attempted: bool,
        reply: Reply,
    },
    Recover(Reply),
    Apply {
        command: Command,
        expected: Option<u64>,
        mode: SaveMode,
        reply: Reply,
    },
    Flush {
        durable: bool,
        reply: Reply,
    },
    Shutdown(Reply),
}
#[derive(Clone)]
pub struct Registry {
    sender: mpsc::Sender<Message>,
    state: Option<Arc<std::path::PathBuf>>,
}
impl Registry {
    /// The caller must retain both process fences before opening application
    /// state. A corrupt source is preserved and startup fails closed.
    pub async fn open(ownership: Arc<ProcessOwnership>, config: Config) -> Result<Self> {
        let now = tokio::time::Instant::now();
        if now.checked_add(config.debounce).is_none()
            || now.checked_add(config.max_latency).is_none()
        {
            return Err(Error::storage("session save timer exceeds clock range"));
        }
        ownership
            .validate()
            .map_err(|e| Error::ownership(e.to_string()))?;
        let state = Arc::new(ownership.state_directory().to_owned());
        let path = state.join("sessions.json");
        let claim = claim::Claim::acquire(ownership.state_directory())?;
        let (disk, records) = tokio::task::spawn_blocking(move || {
            let disk = claim::ClaimedDisk {
                disk: disk::Disk::new(path, ownership),
                _claim: claim,
            };
            let records = disk::Sink::recover(&disk)?;
            Ok::<_, Error>((disk, records))
        })
        .await
        .map_err(|e| Error::storage(e.to_string()))??;
        let mut registry = Self::start(records, Arc::new(disk), config);
        registry.state = Some(state);
        Ok(registry)
    }
    fn start(records: Records, sink: Arc<dyn disk::Sink>, config: Config) -> Self {
        let (sender, receiver) = mpsc::channel(256);
        tokio::spawn(worker::run(records, sink, config, receiver));
        Self {
            sender,
            state: None,
        }
    }
    /// A real owned store's resolved root; fixture sinks have no filesystem
    /// identity and cannot authorize application effects across stores.
    pub fn state_directory(&self) -> Option<&std::path::Path> {
        self.state.as_deref().map(|path| path.as_path())
    }
    pub async fn snapshot(&self) -> Result<Snapshot> {
        let (send, receive) = oneshot::channel();
        self.sender
            .send(Message::Snapshot(send))
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    /// `expected` is a registry revision CAS, never a provider identity. Domain
    /// errors discard the candidate map atomically. Persistence errors retain
    /// admitted state for explicit retry, as legacy nontransactional saves do.
    pub async fn apply(
        &self,
        command: Command,
        expected: Option<u64>,
        mode: SaveMode,
    ) -> Result<Receipt> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Apply {
                command,
                expected,
                mode,
                reply,
            })
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    /// Durable, staged registry transaction. Reads see the previous committed
    /// map until the recovery journal records a commit decision. Cancellation
    /// after admission never cancels commit/rollback ownership.
    pub async fn transact(&self, command: Command, expected: Option<u64>) -> Result<Receipt> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Transaction {
                command,
                expected,
                baseline_attempted: false,
                reply,
            })
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    /// Application effects run against an fsynced snapshot while mutations
    /// queue behind the effect. Reads remain available. After admission, caller
    /// cancellation does not cancel the effect. The callback must not await a
    /// mutation/flush/shutdown on this same registry (that would deadlock).
    pub async fn committed_effect(&self, effect: CommittedEffect) -> Result<Receipt> {
        self.committed_workflow(Box::new(move |snapshot| {
            Box::pin(async move { effect(snapshot).await.map(CommittedStep::Done) })
        }))
        .await
    }
    /// Commits returned commands before invoking their continuation. The whole
    /// admitted chain owns the exclusive mutation barrier, including after its
    /// caller disappears. External effects need their own durable recovery
    /// evidence: this is not a distributed rollback transaction. Callbacks must
    /// not await writes, shutdown or another workflow on this registry.
    pub async fn committed_workflow(&self, effect: CommittedWorkflow) -> Result<Receipt> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Effect {
                effect,
                check: None,
                baseline_attempted: false,
                reply,
            })
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    /// Preflight is synchronous and cannot mutate, await this registry or call
    /// SDKs. The admitted effect still retains its normal durable baseline and
    /// cancellation-owned mutation barrier after the check succeeds.
    pub async fn checked_workflow(
        &self,
        check: WorkflowCheck,
        effect: CommittedWorkflow,
    ) -> Result<Receipt> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Effect {
                effect,
                check: Some(check),
                baseline_attempted: false,
                reply,
            })
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    /// Resolve a quarantined/cleanup-pending transaction under the same fences.
    /// This never discards dirty nontransactional changes to reload a file.
    pub async fn recover(&self) -> Result<Receipt> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Recover(reply))
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    /// Event-driven, exclusive cleanup barrier. Admitted work outlives a
    /// cancelled caller; failures retain durable tickets for explicit retry.
    pub async fn drain_cleanup(&self) -> Result<Receipt> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Cleanup(reply))
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    pub async fn flush(&self, durable: bool) -> Result<Receipt> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Flush { durable, reply })
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())?
    }
    /// Stops admission, joins in-flight writes and flushes deferred changes.
    /// An error is returned when the final covering snapshot could not commit.
    pub async fn shutdown(&self) -> Result<()> {
        let (reply, receive) = oneshot::channel();
        self.sender
            .send(Message::Shutdown(reply))
            .await
            .map_err(|_| Error::closed())?;
        receive.await.map_err(|_| Error::closed())??;
        Ok(())
    }
}
#[cfg(test)]
mod outbox_tests;
#[cfg(test)]
mod tests;

#[cfg(test)]
mod effect_tests;
