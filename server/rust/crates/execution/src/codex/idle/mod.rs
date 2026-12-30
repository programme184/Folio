//! One generation's owned idle handoff. The host must use Admission for every
//! turn, callback, side chat, control and goal mutation before exposing routes.
mod admission;
mod ownership;
mod targets;
mod workflow;
use super::{Handoff, WriterContext, Writers, error};
pub use admission::{Admission, BorrowKind, Borrower};
use agentsdock_providers::{
    codex::{
        Client, Config, ErrorKind,
        credentials::Store,
        persistence::Binding,
        runtime::{Options, Runtime},
    },
    operations::{Task, Tracker},
};
use agentsdock_sessions::{
    provider_settings::{Activity, pending_reason},
    registry::{Registry, Result},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
#[derive(Clone)]
pub struct Idle {
    registry: Registry,
    store: Store,
    runtime: Runtime,
    aliases: Vec<Binding>,
    backend: String,
    pub admission: Admission,
    writers: Writers,
    handoff: Handoff,
    tasks: Tracker,
    rollout_root: PathBuf,
    archived_root: PathBuf,
    provider: Option<String>,
    route_identity: Option<agentsdock_providers::codex::credentials::RouteIdentity>,
    targets: Arc<std::sync::Mutex<BTreeMap<String, targets::StagedRoute>>>,
    target_slots: Arc<tokio::sync::Semaphore>,
    #[cfg(feature = "fixture-tools")]
    candidate_hook: Option<CandidateHook>,
}
pub struct IdleOperation {
    task: Task<Result<Value>>,
}
#[derive(Clone)]
pub struct RolloutRoots {
    pub sessions: PathBuf,
    pub archived: PathBuf,
}
fn defer(reason: &str) -> Value {
    json!({"applied":false,"reason":reason})
}
#[cfg(feature = "fixture-tools")]
type CandidateHook =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;
impl Idle {
    pub(crate) fn route_identity(
        &self,
    ) -> Option<&agentsdock_providers::codex::credentials::RouteIdentity> {
        self.route_identity.as_ref()
    }
    pub(crate) async fn retry_stamp(&self, id: &str) -> Result<Value> {
        let snapshot = self.registry.snapshot().await?;
        let ownership = ownership::Ownership::new(&snapshot, &self.backend, &self.runtime);
        let work = self.runtime.client().workload();
        let scopes = |items: Vec<agentsdock_providers::codex::Scope>| {
            items
                .into_iter()
                .filter(|scope| ownership.relevant(scope.thread.as_deref(), id))
                .map(|scope| json!([scope.thread, scope.turn]))
                .collect::<Vec<_>>()
        };
        let local = self.runtime.local_activity();
        Ok(json!([
            self.admission.retry_stamp(id),
            work.closed,
            scopes(work.requests),
            scopes(work.server_requests),
            scopes(work.ambiguous),
            local.active,
            local.active_goals
        ]))
    }
    pub(crate) fn scope_matches(&self, scope: &Binding) -> bool {
        self.aliases.contains(scope)
    }
    pub(crate) fn reserve_rotation(&self, id: &str) -> Result<impl Drop + use<>> {
        self.admission
            .reserve(id, None)
            .map_err(|_| error(409, "Thread is still in use"))
    }
    pub(crate) fn owned_runtime(&self) -> &Runtime {
        &self.runtime
    }
    /// Called only while the host removes this generation from routing. A
    /// failed fence leaves it registered; existing leases are never evicted.
    pub(crate) fn retire_if_unused(&self) -> bool {
        let work = self.runtime.client().workload();
        let local = self.runtime.local_activity();
        if !work.requests.is_empty()
            || !work.server_requests.is_empty()
            || !work.ambiguous.is_empty()
            || !local.loaded.is_empty()
            || !local.active.is_empty()
            || !local.active_goals.is_empty()
            || !self
                .targets
                .lock()
                .expect("prepared native targets")
                .is_empty()
        {
            return false;
        }
        self.admission.close_if_unused()
    }
    #[cfg(feature = "fixture-tools")]
    pub fn with_fixture_candidate_hook(mut self, hook: CandidateHook) -> Self {
        self.candidate_hook = Some(hook);
        self
    }

    /// Resolves and freezes the exact authenticated generation before SDK spawn.
    /// No current-login/provider substitution is performed for archived scopes.
    pub async fn start(
        registry: Registry,
        store: Store,
        scope: Binding,
        config: Config,
        default_backend: String,
        roots: RolloutRoots,
        limit: usize,
    ) -> Result<Self> {
        if registry.state_directory() != Some(store.state_directory())
            || !roots.sessions.is_absolute()
            || !roots.archived.is_absolute()
            || !(1..=1024).contains(&limit)
            || !["codex", "claude", "cursor", "opencode", "gemini"]
                .contains(&default_backend.as_str())
        {
            return Err(error(
                400,
                "native generation requires matching owned state and valid explicit configuration",
            ));
        }
        let selected_store = store.clone();
        let selected = tokio::task::spawn_blocking(move || selected_store.for_binding(&scope))
            .await
            .map_err(|_| error(503, "native generation preparation stopped"))?
            .map_err(|e| error(e.status, e.message))?;
        let scope = selected.authority().clone();
        let route_identity = selected.route_identity();
        let aliases = selected.aliases();
        let persistence_store = store.clone();
        let (selected, persistence) = tokio::task::spawn_blocking(move || {
            persistence_store
                .runtime_persistence(&selected)
                .map(|persistence| (selected, persistence))
        })
        .await
        .map_err(|_| error(503, "native persistence preparation stopped"))?
        .map_err(|e| error(e.status, e.message))?;
        let runtime = Runtime::attach(
            Client::start(selected.configure(config))
                .await
                .map_err(|_| error(503, "native generation did not initialize"))?,
            Options {
                fork_persistence: Some(persistence),
                protected_environment_keys:
                    agentsdock_providers::codex::credentials::PROTECTED_ENVIRONMENT_KEYS
                        .iter()
                        .map(|key| (*key).to_owned())
                        .collect(),
                ..Options::default()
            },
        )
        .map_err(|_| error(503, "native generation ownership unavailable"))?;
        match Self::assemble(
            registry,
            store,
            runtime.clone(),
            scope,
            default_backend,
            roots,
            limit,
        ) {
            Ok(mut service) => {
                service.aliases = aliases;
                service.route_identity = Some(route_identity);
                Ok(service)
            }
            Err(error) => {
                runtime.close().await;
                Err(error)
            }
        }
    }
    fn assemble(
        registry: Registry,
        store: Store,
        runtime: Runtime,
        scope: Binding,
        default_backend: String,
        roots: RolloutRoots,
        limit: usize,
    ) -> Result<Self> {
        if !roots.sessions.is_absolute() || !roots.archived.is_absolute() {
            return Err(error(
                400,
                "native rollout roots must be explicit and absolute",
            ));
        }
        let writers = Writers::new(registry.clone(), default_backend.clone(), limit)?;
        let handoff = Handoff::new(registry.clone(), store.clone(), default_backend.clone())?;
        Ok(Self {
            registry,
            store,
            runtime,
            aliases: vec![scope],
            backend: default_backend,
            admission: Admission::new(limit)?,
            writers,
            handoff,
            tasks: Tracker::new(limit).map_err(|_| error(400, "invalid native handoff limit"))?,
            rollout_root: roots.sessions,
            archived_root: roots.archived,
            provider: None,
            route_identity: None,
            targets: Arc::new(std::sync::Mutex::new(BTreeMap::new())),
            target_slots: Arc::new(tokio::sync::Semaphore::new(limit)),
            #[cfg(feature = "fixture-tools")]
            candidate_hook: None,
        })
    }
    #[cfg(feature = "fixture-tools")]
    pub fn fixture_runtime(&self) -> Runtime {
        self.runtime.clone()
    }
    #[cfg(feature = "fixture-tools")]
    pub fn fixture_attach(
        registry: Registry,
        store: Store,
        runtime: Runtime,
        scope: Binding,
        default_backend: String,
        roots: RolloutRoots,
        limit: usize,
    ) -> Result<Self> {
        Self::assemble(
            registry,
            store,
            runtime,
            scope,
            default_backend,
            roots,
            limit,
        )
    }
    /// This internal runtime port requires a live caller lease. All route/task
    /// adapters must retain that lease through their native ownership lifetime.
    pub fn runtime(&self, caller: &Borrower) -> Result<&Runtime> {
        if !self.admission.authorizes(caller) {
            return Err(error(
                409,
                "native runtime caller lease is foreign or expired",
            ));
        }
        Ok(&self.runtime)
    }
    pub fn start_handoff(
        &self,
        id: &str,
        now: &str,
        caller: Option<&Borrower>,
    ) -> Result<IdleOperation> {
        self.start_handoff_config(id, now, caller, None)
    }
    pub fn preserved_provider(&self) -> Option<&str> {
        self.provider.as_deref()
    }
    pub fn start_reconfigured_handoff(
        &self,
        id: &str,
        now: &str,
        caller: Option<&Borrower>,
        config: Config,
    ) -> Result<IdleOperation> {
        self.start_handoff_config(id, now, caller, Some(config))
    }
    fn start_handoff_config(
        &self,
        id: &str,
        now: &str,
        caller: Option<&Borrower>,
        config: Option<Config>,
    ) -> Result<IdleOperation> {
        if id.is_empty() || id.len() > 512 {
            return Err(error(400, "invalid native handoff session"));
        }
        let reserved = self
            .admission
            .reserve(id, caller)
            .map_err(|reason| error(409, reason))?;
        let this = self.clone();
        let id = id.to_owned();
        let now = now.to_owned();
        let task = self
            .tasks
            .start(move |_cancel| async move {
                let mut candidate = None;
                let result = this.run(&id, &now, config, &mut candidate).await;
                if let Some(candidate) = candidate {
                    if result.as_ref().is_ok_and(|value| value["applied"] == true) {
                        this.targets
                            .lock()
                            .expect("prepared native targets")
                            .insert(id.clone(), candidate);
                    } else {
                        candidate.started.close().await;
                    }
                }
                if result.as_ref().is_ok_and(|value| value["applied"] == true) {
                    reserved.detach();
                }
                Ok(result)
            })
            .map_err(|_| error(409, "native handoff admission is full or closed"))?;
        Ok(IdleOperation { task })
    }
    /// Shutdown only: this closes the entire generation, including other chats.
    pub async fn close(&self) -> Result<()> {
        self.admission.close_admission();
        self.runtime.close().await;
        self.tasks
            .shutdown()
            .await
            .map_err(|_| error(503, "native handoff workers stopped"))?;
        let targets = std::mem::take(&mut *self.targets.lock().expect("prepared native targets"));
        for (_, target) in targets {
            target.started.close().await;
        }
        self.writers.shutdown().await
    }
}
impl IdleOperation {
    pub async fn wait(self) -> Result<Value> {
        self.task
            .wait()
            .await
            .map_err(|_| error(503, "native handoff worker stopped"))?
    }
    pub async fn cancel_and_wait(self) -> Result<Value> {
        self.task
            .cancel_and_wait()
            .await
            .map_err(|_| error(503, "native handoff worker stopped"))?
    }
}
