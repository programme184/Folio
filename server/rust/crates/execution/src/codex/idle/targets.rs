//! Candidate route ownership spans proof, writer release and durable publication.
use super::*;
use agentsdock_providers::codex::credentials::routing::{NativeSnapshot, StartedRoute};
pub(super) struct StagedRoute {
    pub started: StartedRoute,
    _slot: tokio::sync::OwnedSemaphorePermit,
}
impl Idle {
    pub(super) async fn candidate(
        &self,
        parent: &str,
        scope: Binding,
        config: Config,
    ) -> Result<StagedRoute> {
        let slot = self
            .target_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error(409, "native candidate capacity is full"))?;
        let snapshot = NativeSnapshot::capture(config, parent)
            .await
            .map_err(|e| error(e.status, e.message))?;
        let metadata = self
            .runtime
            .read_thread(parent, false)
            .await
            .map_err(|_| error(503, "source native route identity could not be verified"))?;
        if metadata["modelProvider"] != snapshot.provider() {
            return Err(error(
                409,
                "native provider identity changed before handoff",
            ));
        }
        let store = self.store.clone();
        let selected = tokio::task::spawn_blocking(move || store.for_binding(&scope))
            .await
            .map_err(|_| error(503, "native target credential preparation stopped"))?
            .map_err(|e| error(e.status, e.message))?;
        let started = snapshot
            .prepare(&selected)
            .map_err(|e| error(e.status, e.message))?
            .start()
            .await
            .map_err(|e| error(e.status, e.message))?;
        Ok(StagedRoute {
            started,
            _slot: slot,
        })
    }
    pub(super) async fn validate_candidate(
        &self,
        evidence: agentsdock_providers::codex::credentials::routing::RouteEvidence,
    ) -> Result<()> {
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || store.validate_route(&evidence))
            .await
            .map_err(|_| error(503, "native candidate validation worker stopped"))?
            .map_err(|e| error(e.status, e.message))
    }
    /// Transfer a committed candidate to the manager registry. Its native
    /// thread remains unloaded until the host admits a resume under its lease.
    pub fn take_prepared_target(&self, id: &str) -> Option<StartedRoute> {
        self.targets
            .lock()
            .expect("prepared native targets")
            .remove(id)
            .map(|target| target.started)
    }
    pub async fn start_for_thread(
        registry: Registry,
        store: Store,
        thread: &str,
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
                "native existing-thread generation configuration is invalid",
            ));
        }
        let snapshot = NativeSnapshot::capture(config, thread)
            .await
            .map_err(|e| error(e.status, e.message))?;
        let selected_store = store.clone();
        let selected_thread = thread.to_owned();
        let selected =
            tokio::task::spawn_blocking(move || selected_store.for_thread(&selected_thread, true))
                .await
                .map_err(|_| error(503, "native existing-thread credential preparation stopped"))?
                .map_err(|e| error(e.status, e.message))?;
        let started = snapshot
            .prepare(&selected)
            .map_err(|e| error(e.status, e.message))?
            .start()
            .await
            .map_err(|e| error(e.status, e.message))?;
        Self::adopt_target(registry, store, started, default_backend, roots, limit).await
    }
    pub async fn adopt_target(
        registry: Registry,
        store: Store,
        started: StartedRoute,
        default_backend: String,
        roots: RolloutRoots,
        limit: usize,
    ) -> Result<Self> {
        let check_store = store.clone();
        let evidence = started.evidence().clone();
        let checked =
            tokio::task::spawn_blocking(move || check_store.resolve_bound_route(&evidence)).await;
        let selected = match checked {
            Ok(Ok(selected)) => selected,
            other => {
                started.close().await;
                return Err(match other {
                    Ok(Err(e)) => error(e.status, e.message),
                    _ => error(503, "native adopted route validation stopped"),
                });
            }
        };
        let aliases = selected.aliases();
        let persistence_store = store.clone();
        let persistence = match tokio::task::spawn_blocking(move || {
            persistence_store.runtime_persistence(&selected)
        })
        .await
        {
            Ok(Ok(persistence)) => persistence,
            failure => {
                started.close().await;
                return Err(match failure {
                    Ok(Err(e)) => error(e.status, e.message),
                    _ => error(503, "native persistence preparation stopped"),
                });
            }
        };
        let scope = started.evidence().authority().clone();
        let route_identity = started.evidence().route_identity();
        let provider = started.evidence().provider().to_owned();
        let runtime = Runtime::attach(
            started.into_client(),
            Options {
                fork_persistence: Some(persistence),
                preserved_provider_id: Some(provider.clone()),
                protected_environment_keys:
                    agentsdock_providers::codex::credentials::PROTECTED_ENVIRONMENT_KEYS
                        .iter()
                        .map(|key| (*key).to_owned())
                        .collect(),
                ..Options::default()
            },
        )
        .map_err(|_| error(503, "preserved native generation ownership unavailable"))?;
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
                service.provider = Some(provider);
                service.aliases = aliases;
                service.route_identity = Some(route_identity);
                Ok(service)
            }
            Err(e) => {
                runtime.close().await;
                Err(e)
            }
        }
    }
}
