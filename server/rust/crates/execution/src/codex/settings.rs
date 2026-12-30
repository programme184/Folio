//! Durable global settings coordination. Live SDK release/probe/UI assembly is
//! deliberately outside this key-free session/persistence boundary.
use super::error;
use agentsdock_providers::codex::credentials::{
    self, ChangeState, NewSelection, PendingChange, Store,
};
use agentsdock_sessions::{
    provider_settings::{self, Selection},
    registry::{Command, CommittedStep, CommittedWorkflow, Registry, Result},
};
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub enum SettingsStage {
    Intent,
    Pins,
    Pointer,
    Pending,
    Finished,
}

#[derive(Clone)]
pub struct Settings {
    registry: Registry,
    store: Store,
    default_backend: String,
    #[cfg(feature = "fixture-tools")]
    hook: Option<Arc<dyn Fn(SettingsStage) + Send + Sync>>,
}

fn selection(selected: Option<credentials::Selection>) -> Option<Selection> {
    selected.map(|selected| {
        let public = selected.public();
        Selection {
            credential_id: selected.credential_id().into(),
            binding: selected.fingerprint(),
            base_url: public["base_url"]
                .as_str()
                .expect("validated credential URL")
                .into(),
            model: public["model"].as_str().map(str::to_owned),
        }
    })
}

pub(super) async fn disk<T: Send + 'static>(
    effect: impl FnOnce() -> credentials::Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(effect)
        .await
        .map_err(|_| error(503, "provider settings worker stopped; recovery required"))?
        .map_err(|failure| error(failure.status, failure.message))
}

impl Settings {
    /// Read-only key acceptance is independent from native model/tool proof.
    /// Both proofs are opaque and must match before any mutation begins.
    pub async fn credential_checked_change(
        &self,
        input: NewSelection,
        evidence: &agentsdock_providers::endpoint::CredentialReport,
    ) -> Result<Value> {
        if !evidence.verifies_codex(&input) {
            return Err(error(
                409,
                "The API connection check did not verify these exact provider settings.",
            ));
        }
        self.change(Some(input), true).await
    }
    /// Successful native evidence belongs to the exact endpoint/key/model,
    /// never to a caller-provided `connection_verified` JSON flag.
    pub async fn verified_change(
        &self,
        input: NewSelection,
        evidence: &agentsdock_providers::codex::probe::Report,
    ) -> Result<Value> {
        if !evidence.verifies(&input) {
            return Err(error(
                409,
                "The connection check did not verify these exact provider settings.",
            ));
        }
        self.change(Some(input), true).await
    }
    pub fn new(registry: Registry, store: Store, default_backend: String) -> Result<Self> {
        if registry.state_directory() != Some(store.state_directory())
            || !["claude", "codex", "cursor", "opencode", "gemini"]
                .contains(&default_backend.as_str())
        {
            return Err(error(
                503,
                "provider settings require the same process-owned state",
            ));
        }
        Ok(Self {
            registry,
            store,
            default_backend,
            #[cfg(feature = "fixture-tools")]
            hook: None,
        })
    }
    #[cfg(feature = "fixture-tools")]
    pub fn with_fixture_hook(mut self, hook: Arc<dyn Fn(SettingsStage) + Send + Sync>) -> Self {
        self.hook = Some(hook);
        self
    }
    fn checkpoint(&self, stage: SettingsStage) {
        #[cfg(feature = "fixture-tools")]
        if let Some(hook) = &self.hook {
            hook(stage)
        }
        #[cfg(not(feature = "fixture-tools"))]
        let _ = stage;
    }
    /// Caller disappearance does not cancel the admitted workflow. Running
    /// owners retain their revision; pending selections survive process exit.
    /// `verified` must come from trusted successful native probe evidence.
    pub async fn change(&self, input: Option<NewSelection>, verified: bool) -> Result<Value> {
        self.apply_change(move |store| store.begin_change(input, verified))
            .await
    }
    pub(super) async fn change_model(
        &self,
        expected: String,
        model: Option<String>,
    ) -> Result<Value> {
        self.apply_change(move |store| store.begin_model_change(&expected, model.as_deref()))
            .await
    }
    async fn apply_change(
        &self,
        begin: impl FnOnce(Store) -> credentials::Result<PendingChange> + Send + 'static,
    ) -> Result<Value> {
        let this = self.clone();
        Ok(self
            .registry
            .committed_workflow(Box::new(move |snapshot| {
                Box::pin(async move {
                    agentsdock_sessions::application_events::Store::open(
                        this.store.state_directory(),
                    )?
                    .recover(&snapshot)?;
                    let store = this.store.clone();
                    let change = Arc::new(disk(move || begin(store)).await?);
                    this.checkpoint(SettingsStage::Intent);
                    let previous = selection(
                        change
                            .previous()
                            .map_err(|failure| error(failure.status, failure.message))?,
                    );
                    let threads = snapshot
                        .records
                        .values()
                        .filter_map(|row| {
                            provider_settings::pin(row, previous.as_ref(), &this.default_backend)
                                .and_then(|pin| pin.thread)
                        })
                        .collect::<std::collections::BTreeSet<_>>();
                    let store = this.store.clone();
                    let owned = change.clone();
                    disk(move || {
                        for thread in threads {
                            store.pin_change_thread(&owned, &thread)?;
                        }
                        Ok(())
                    })
                    .await?;
                    let next = this.publish(change);
                    match previous {
                        Some(previous) => Ok(CommittedStep::Commit {
                            command: Command::PinCodexProvider {
                                previous,
                                default_backend: this.default_backend,
                            },
                            next,
                        }),
                        None => next(snapshot).await,
                    }
                })
            }))
            .await?
            .value)
    }
    fn publish(&self, change: Arc<PendingChange>) -> CommittedWorkflow {
        let this = self.clone();
        Box::new(move |snapshot| {
            Box::pin(async move {
                this.checkpoint(SettingsStage::Pins);
                let store = this.store.clone();
                let owned = change.clone();
                disk(move || store.commit_change(&owned)).await?;
                this.checkpoint(SettingsStage::Pointer);
                this.stage(change, snapshot)
            })
        })
    }
    fn stage(
        &self,
        change: Arc<PendingChange>,
        snapshot: agentsdock_sessions::registry::Snapshot,
    ) -> Result<CommittedStep> {
        let previous = selection(
            change
                .previous()
                .map_err(|failure| error(failure.status, failure.message))?,
        );
        let current = selection(
            change
                .current()
                .map_err(|failure| error(failure.status, failure.message))?,
        );
        let changed = snapshot
            .records
            .iter()
            .filter(|(_, row)| {
                provider_settings::stage(row, previous.as_ref(), current.as_ref()).is_some()
            })
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let revision = current
            .as_ref()
            .map(|current| current.credential_id.clone());
        let this = self.clone();
        Ok(CommittedStep::Commit {
            command: Command::StageCodexProvider { previous, current },
            next: Box::new(move |_| {
                Box::pin(async move {
                    this.checkpoint(SettingsStage::Pending);
                    let store = this.store.clone();
                    disk(move || store.finish_change(&change)).await?;
                    this.checkpoint(SettingsStage::Finished);
                    Ok(CommittedStep::Done(
                        json!({"credential_id":revision,"changed":changed}),
                    ))
                })
            }),
        })
    }
    /// Call after private metadata/session recovery and before request admission.
    /// Never guess ownership from a different settings pointer: conflicts keep
    /// the original marker and refuse startup/retry.
    pub async fn recover(&self) -> Result<Value> {
        // Ordinary startup must not republish a clean legacy snapshot merely
        // to discover that there is no application intent to reconcile.
        let store = self.store.clone();
        if disk(move || store.pending_change()).await?.is_none() {
            return Ok(json!({"recovered":false}));
        }
        let this = self.clone();
        Ok(self
            .registry
            .committed_workflow(Box::new(move |snapshot| {
                Box::pin(async move {
                    let store = this.store.clone();
                    let Some(change) = disk(move || store.pending_change()).await? else {
                        return Ok(CommittedStep::Done(json!({"recovered":false})));
                    };
                    let change = Arc::new(change);
                    let store = this.store.clone();
                    let owned = change.clone();
                    match disk(move || store.change_state(&owned)).await? {
                        ChangeState::Prepared => {
                            let store = this.store.clone();
                            disk(move || store.abandon_change(&change)).await?;
                            Ok(CommittedStep::Done(
                                json!({"recovered":true,"committed":false}),
                            ))
                        }
                        ChangeState::Committed => this.stage(change, snapshot),
                    }
                })
            }))
            .await?
            .value)
    }
}
