//! Process-owned SDK registry above immutable native generations. Public HTTP
//! authorization/event projection belong to the host, never this registry.
mod drain;
mod factory;
mod handoff;
mod identity;
mod lease;
mod references;
mod routing;
mod shutdown;
mod threads;
mod work;
use super::{
    error,
    idle::{BorrowKind, Idle, RolloutRoots},
};
use agentsdock_providers::{
    codex::{Config, credentials::Store},
    operations::Tracker,
};
use agentsdock_sessions::registry::{Registry, Result};
pub use drain::{Pending, PendingUpdate};
pub use lease::Lease;
pub use shutdown::{Retirement, Shutdown};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedSemaphorePermit, Semaphore, watch};
pub use work::OwnedWork;

pub struct Options {
    pub config: Config,
    pub default_backend: String,
    pub roots: RolloutRoots,
    pub generation_limit: usize,
    pub operation_limit: usize,
    pub session_limit: usize,
}
struct Generation {
    id: u64,
    key: routing::Key,
    idle: Idle,
    _slot: OwnedSemaphorePermit,
    watcher: Mutex<Option<agentsdock_providers::operations::Task<()>>>,
}
struct Owner {
    generation: u64,
    anchor: serde_json::Value,
    parent: Option<String>,
}
impl Owner {
    fn new(generation: u64, row: &serde_json::Value, backend: &str) -> Self {
        Self {
            generation,
            anchor: routing::anchor(row),
            parent: routing::thread(row, backend),
        }
    }
}
type Opening = watch::Receiver<Option<Result<Arc<Generation>>>>;
#[derive(Default)]
struct State {
    closed: bool,
    closing: Option<watch::Receiver<Option<Result<()>>>>,
    next: u64,
    generations: BTreeMap<u64, Arc<Generation>>,
    cache: BTreeMap<routing::Key, u64>,
    owners: BTreeMap<String, Owner>,
    pending_sequence: u64,
    opening: BTreeMap<routing::Key, Opening>,
    gates: BTreeMap<String, Weak<AsyncMutex<()>>>,
    pending: BTreeMap<String, drain::Entry>,
}
struct Shared {
    registry: Registry,
    store: Store,
    forks: super::Forks,
    options: Options,
    state: Mutex<State>,
    slots: Arc<Semaphore>,
    operations: Tracker,
    tasks: Tracker,
    starts: Tracker,
    watchers: Tracker,
    drainer: Tracker,
    drain_task: Mutex<Option<agentsdock_providers::operations::Task<()>>>,
    wake: tokio::sync::mpsc::Sender<()>,
    stopping: watch::Sender<bool>,
    references: AsyncMutex<Option<references::Index>>,
}
#[derive(Clone)]
pub struct Manager {
    shared: Arc<Shared>,
}
impl Manager {
    pub fn stopping(&self) -> watch::Receiver<bool> {
        self.shared.stopping.subscribe()
    }
    pub(crate) fn run_context(&self) -> (std::path::PathBuf, watch::Receiver<bool>) {
        (
            self.shared.store.state_directory().to_owned(),
            self.shared.stopping.subscribe(),
        )
    }
    /// Construct after durable startup recovery, before admitting app requests.
    /// Configuration is immutable for this host; authentication/binary reload
    /// requires an explicit new host generation rather than hidden RPC replay.
    pub fn new(registry: Registry, store: Store, options: Options) -> Result<Self> {
        if registry.state_directory() != Some(store.state_directory())
            || !options.roots.sessions.is_absolute()
            || !options.roots.archived.is_absolute()
            || !(1..=1024).contains(&options.generation_limit)
            || !(1..=1024).contains(&options.operation_limit)
            || !(1..=1_000_000).contains(&options.session_limit)
            || !["codex", "claude", "cursor", "opencode", "gemini"]
                .contains(&options.default_backend.as_str())
        {
            return Err(error(400, "invalid owned native manager configuration"));
        }
        let slots = Arc::new(Semaphore::new(options.generation_limit));
        let forks = super::Forks::capture(
            registry.clone(),
            store.persistence_ledger(),
            options.default_backend.clone(),
        )?;
        let operations = Tracker::new(options.operation_limit)
            .map_err(|_| error(400, "invalid native manager operation limit"))?;
        let tasks = Tracker::new(options.operation_limit)
            .map_err(|_| error(400, "invalid native manager task limit"))?;
        let starts = Tracker::new(options.generation_limit)
            .map_err(|_| error(400, "invalid native manager generation limit"))?;
        let watchers = Tracker::new(options.generation_limit)
            .map_err(|_| error(400, "invalid native watcher limit"))?;
        let drainer = Tracker::new(1).map_err(|_| error(400, "invalid native drain limit"))?;
        let (wake, input) = tokio::sync::mpsc::channel(1);
        let stopping = watch::channel(false).0;
        let manager = Self {
            shared: Arc::new(Shared {
                registry,
                store,
                forks,
                options,
                state: Mutex::new(State::default()),
                slots,
                operations,
                tasks,
                starts,
                watchers,
                drainer,
                drain_task: Mutex::new(None),
                wake,
                stopping,
                references: AsyncMutex::new(None),
            }),
        };
        manager.start_drain(input)?;
        Ok(manager)
    }
    fn gate(&self, id: &str) -> Result<Arc<AsyncMutex<()>>> {
        if id.is_empty() || id.len() > 512 {
            return Err(error(400, "invalid native manager session"));
        }
        let mut state = self.shared.state.lock().expect("native manager");
        if state.closed {
            return Err(error(503, "native manager is closed"));
        }
        if let Some(gate) = state.gates.get(id).and_then(Weak::upgrade) {
            return Ok(gate);
        }
        state.gates.retain(|_, gate| gate.strong_count() > 0);
        if state.gates.len() >= self.shared.options.operation_limit {
            return Err(error(409, "native manager session admission is full"));
        }
        let gate = Arc::new(AsyncMutex::new(()));
        state.gates.insert(id.into(), Arc::downgrade(&gate));
        Ok(gate)
    }
    /// The retained lease covers manager selection before the first SDK RPC.
    /// Dropping an awaiting caller cannot orphan an admitted process startup.
    pub async fn acquire(&self, id: &str, kind: BorrowKind) -> Result<Lease> {
        let gate = self.gate(id)?;
        let this = self.clone();
        let id = id.to_owned();
        self.shared
            .operations
            .start(move |_| async move {
                let _gate = gate.lock().await;
                Ok(this.acquire_owned(&id, kind).await)
            })
            .map_err(|_| error(409, "native manager request admission is full or closed"))?
            .wait()
            .await
            .map_err(|_| error(503, "native manager request worker stopped"))?
    }
    async fn acquire_owned(&self, id: &str, kind: BorrowKind) -> Result<Lease> {
        let before = self.row(id).await?;
        let scope = routing::scope(&before)?;
        let owner = self.owner(id, &before)?;
        let retained = owner.is_some();
        let generation = if let Some(owner) = owner {
            if !owner.idle.scope_matches(&scope) {
                return Err(error(
                    409,
                    "native session scope changed without owned handoff",
                ));
            }
            owner
        } else {
            self.open(&before).await?
        };
        if !generation.idle.scope_matches(&scope) {
            return Err(error(
                409,
                "native persisted scope differs from the selected generation",
            ));
        }
        let latest = self.row(id).await?;
        if routing::anchor(&before) != routing::anchor(&latest) {
            return Err(error(
                409,
                "native session changed during manager selection",
            ));
        }
        let this = self.clone();
        let id = id.to_owned();
        let store = self.shared.store.clone();
        let identity = if retained {
            None
        } else {
            Some(generation.key.identity.clone())
        };
        tokio::task::spawn_blocking(move || {
            store.admit_generation(&scope, identity.as_ref(), || {
                this.retain(&id, generation, kind, &latest)
            })
        })
        .await
        .map_err(|_| error(503, "native manager admission validation stopped"))?
        .map_err(|failure| error(failure.status, failure.message))?
    }
    fn retain(
        &self,
        id: &str,
        generation: Arc<Generation>,
        kind: BorrowKind,
        latest: &serde_json::Value,
    ) -> Result<Lease> {
        let borrower = generation.idle.admission.borrow(Some(id), kind)?;
        {
            let mut state = self.shared.state.lock().expect("native manager");
            if state.closed {
                return Err(error(503, "native manager is closed"));
            }
            if !state.owners.contains_key(id)
                && state.owners.len() >= self.shared.options.session_limit
            {
                return Err(error(409, "native manager session capacity is full"));
            }
            state.owners.insert(
                id.into(),
                Owner::new(generation.id, latest, &self.shared.options.default_backend),
            );
        }
        self.wake();
        Ok(Lease::new(id.to_owned(), generation, borrower))
    }
    /// Only the current generation's live turn may invoke a provider tool.
    pub fn matches_turn(
        &self,
        id: &str,
        row: &serde_json::Value,
        thread: &str,
        turn: &str,
    ) -> bool {
        self.owner(id, row)
            .ok()
            .flatten()
            .and_then(|g| g.idle.owned_runtime().active_turn(thread))
            .and_then(|t| t.snapshot().ok())
            .is_some_and(|t| {
                !t.closed && !t.completed && t.turn_id == turn && t.thread_id == thread
            })
    }
    /// Passive desktop inspection must never start a provider or load a thread.
    pub fn observed_thread(
        &self,
        id: &str,
        row: &serde_json::Value,
    ) -> Result<Option<(u64, bool)>> {
        let Some(generation) = self.owner(id, row)? else {
            return Ok(None);
        };
        let loaded = routing::thread(row, &self.shared.options.default_backend)
            .is_some_and(|t| generation.idle.owned_runtime().is_thread_loaded(&t));
        Ok(Some((generation.id, loaded)))
    }

    fn owner(&self, id: &str, row: &serde_json::Value) -> Result<Option<Arc<Generation>>> {
        let state = self.shared.state.lock().expect("native manager");
        if state.closed {
            return Err(error(503, "native manager is closed"));
        }
        let Some(owner) = state.owners.get(id) else {
            return Ok(None);
        };
        if owner.anchor != routing::anchor(row) {
            return Err(error(
                409,
                "native identity changed without owned manager acknowledgement",
            ));
        }
        Ok(state.generations.get(&owner.generation).cloned())
    }
    pub(in crate::codex) async fn row(&self, id: &str) -> Result<Arc<serde_json::Value>> {
        let snapshot = self.shared.registry.snapshot().await?;
        let row = snapshot
            .records
            .get(id)
            .ok_or_else(|| error(404, "native manager session does not exist"))?
            .clone();
        routing::check(&row, &self.shared.options.default_backend)?;
        if row["id"] != id {
            return Err(error(
                409,
                "native session registry identity differs from its key",
            ));
        }
        self.check_references(&snapshot, id, &row).await?;
        Ok(row)
    }
}
