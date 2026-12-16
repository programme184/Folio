//! Durable native fork adoption and startup recovery. No credential discovery.
mod adoption;
mod handoff;
pub mod idle;
pub mod manager;
mod writers;
pub use writers::{WriterContext, WriterOperation, WriterStage, Writers};
mod connections;
pub mod output;
mod recovery;
mod resolver;
mod retirement;
pub mod runs;
mod settings;
use agentsdock_providers::codex::persistence::{Binding, ForkLedger};
use agentsdock_sessions::registry::{Error, Registry, Result};
pub use connections::{ConnectionOptions, ConnectionRequest, Connections};
pub use handoff::{Handoff, HandoffStage};
pub use recovery::Outcome;
pub use retirement::{NativeRetirement, Retirement, RetirementFuture};
pub use settings::{Settings, SettingsStage};
use std::{collections::BTreeSet, sync::Arc};
#[derive(Clone)]
pub struct Forks {
    registry: Registry,
    ledger: Arc<ForkLedger>,
    startup: Arc<BTreeSet<String>>,
    default_backend: String,
}
fn error(status: u16, message: &str) -> Error {
    Error {
        status,
        message: message.into(),
    }
}
fn storage(_: std::io::Error) -> Error {
    error(503, "native provider metadata recovery is required")
}
async fn disk<T: Send + 'static>(
    effect: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(effect)
        .await
        .map_err(|_| error(503, "native provider metadata worker stopped"))?
        .map_err(storage)
}
impl Forks {
    /// Capture before accepting new forks. Recovery will never consume a
    /// reference created later by an in-flight request.
    pub fn capture(
        registry: Registry,
        ledger: Arc<ForkLedger>,
        default_backend: String,
    ) -> Result<Self> {
        if registry.state_directory() != Some(ledger.state_directory())
            || !["claude", "codex", "cursor", "opencode", "gemini"]
                .contains(&default_backend.as_str())
            || ledger.is_quarantined()
        {
            return Err(error(
                503,
                "native fork stores require the same recovered process-owned state",
            ));
        }
        let startup = ledger.pending();
        Ok(Self {
            registry,
            ledger,
            startup,
            default_backend,
        })
    }
    pub fn startup_pending(&self) -> Arc<BTreeSet<String>> {
        self.startup.clone()
    }
}
