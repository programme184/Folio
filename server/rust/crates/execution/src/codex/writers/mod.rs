//! Owned native writer release/restoration, after caller-verified idle admission.
mod protocol;
mod state;
mod tree;
mod workflow;
use super::error;
use agentsdock_providers::{
    codex::{Error as NativeError, ErrorKind, runtime::Runtime},
    operations::{Task, Tracker},
};
use agentsdock_sessions::{
    provider_settings as domain,
    registry::{Command, CommittedStep, Registry, Result},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};
pub struct WriterContext {
    pub runtime: Runtime,
    /// Configured unarchived native rollout directory, never an inferred HOME.
    pub rollout_root: PathBuf,
    pub archived_rollout_root: PathBuf,
    /// Caller-verified native ownership of this chat, before unsubscribe.
    pub owned_threads: BTreeSet<String>,
}
#[derive(Clone, Copy, Debug)]
pub enum WriterStage {
    Prepared,
    Archived,
    Restored,
}
#[cfg(feature = "fixture-tools")]
type FixtureHook = Arc<dyn Fn(WriterStage, &str) + Send + Sync>;
#[derive(Clone)]
pub struct Writers {
    registry: Registry,
    default_backend: String,
    tasks: Tracker,
    inflight: Arc<Mutex<BTreeSet<String>>>,
    #[cfg(feature = "fixture-tools")]
    hook: Option<FixtureHook>,
}
pub struct WriterOperation {
    task: Task<Result<Value>>,
}
fn native(error: NativeError) -> agentsdock_sessions::registry::Error {
    super::error(
        if error.kind == ErrorKind::Capacity {
            409
        } else {
            503
        },
        "Native writer release/restoration did not complete; retry with its original owner.",
    )
}
struct Lease {
    inflight: Arc<Mutex<BTreeSet<String>>>,
    id: String,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.inflight
            .lock()
            .expect("native writer operations")
            .remove(&self.id);
    }
}
impl Writers {
    pub fn new(registry: Registry, default_backend: String, limit: usize) -> Result<Self> {
        if registry.state_directory().is_none()
            || !["codex", "claude", "cursor", "opencode", "gemini"]
                .contains(&default_backend.as_str())
        {
            return Err(error(
                503,
                "native writer operations require process-owned state",
            ));
        }
        Ok(Self {
            registry,
            default_backend,
            tasks: Tracker::new(limit).map_err(native)?,
            inflight: Arc::new(Mutex::new(BTreeSet::new())),
            #[cfg(feature = "fixture-tools")]
            hook: None,
        })
    }
    #[cfg(feature = "fixture-tools")]
    pub fn with_fixture_hook(mut self, hook: FixtureHook) -> Self {
        self.hook = Some(hook);
        self
    }
    fn checkpoint(&self, stage: WriterStage, thread: &str) {
        #[cfg(feature = "fixture-tools")]
        if let Some(hook) = &self.hook {
            hook(stage, thread);
        }
        #[cfg(not(feature = "fixture-tools"))]
        let _ = (stage, thread);
    }
    /// Caller holds the chat lifecycle boundary and verifies SDK scope/idleness.
    /// A replacement runtime additionally requires the old generation retired.
    /// Once admitted, caller loss/cancel does not abandon required restoration.
    pub fn start(&self, id: &str, context: WriterContext) -> Result<WriterOperation> {
        if !context.rollout_root.is_absolute() || !context.archived_rollout_root.is_absolute() {
            return Err(error(
                400,
                "native rollout root must be explicit and absolute",
            ));
        }
        if !self
            .inflight
            .lock()
            .expect("native writer operations")
            .insert(id.to_owned())
        {
            return Err(error(409, "native writer operation already owns this chat"));
        }
        let lease = Lease {
            inflight: self.inflight.clone(),
            id: id.to_owned(),
        };
        let this = self.clone();
        let id = id.to_owned();
        let task = self
            .tasks
            .start(move |_cancel| async move {
                let _lease = lease;
                Ok(this.run(id, context).await)
            })
            .map_err(native)?;
        Ok(WriterOperation { task })
    }
    /// Close SDK generations first if transport shutdown must interrupt stalled
    /// RPCs; durable markers survive. Join this pool before stopping the registry.
    pub async fn shutdown(&self) -> Result<()> {
        self.tasks.shutdown().await.map_err(native)
    }
}
impl WriterOperation {
    pub async fn wait(self) -> Result<Value> {
        self.task.wait().await.map_err(native)?
    }
    pub async fn cancel_and_wait(self) -> Result<Value> {
        self.task.cancel_and_wait().await.map_err(native)?
    }
}
