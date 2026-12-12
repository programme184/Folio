//! Durable binding/session publication after the native writer was released.
//! This transaction does not infer SDK idleness or restore native descendants.
mod publication;
mod recovery;
use super::{error, settings};
use agentsdock_providers::codex::{
    credentials::{PendingHandoff, Store},
    persistence::Binding,
};
use agentsdock_sessions::{
    provider_settings::{Activity, HandoffPlan, HandoffState, pending_reason},
    registry::{Command, CommittedStep, CommittedWorkflow, Registry, Result},
};
use serde_json::{Value, json};
use std::sync::Arc;
#[derive(Clone, Copy, Debug)]
pub enum HandoffStage {
    Intent,
    Decision,
    Binding,
    Session,
    Finished,
}
#[derive(Clone)]
pub struct Handoff {
    registry: Registry,
    store: Store,
    default_backend: String,
    #[cfg(feature = "fixture-tools")]
    hook: Option<Arc<dyn Fn(HandoffStage) + Send + Sync>>,
}
impl Handoff {
    pub fn new(registry: Registry, store: Store, default_backend: String) -> Result<Self> {
        if registry.state_directory() != Some(store.state_directory())
            || !["codex", "claude", "cursor", "opencode", "gemini"]
                .contains(&default_backend.as_str())
        {
            return Err(error(503, "handoff requires the same process-owned state"));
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
    pub fn with_fixture_hook(mut self, hook: Arc<dyn Fn(HandoffStage) + Send + Sync>) -> Self {
        self.hook = Some(hook);
        self
    }
    fn checkpoint(&self, stage: HandoffStage) {
        #[cfg(feature = "fixture-tools")]
        if let Some(hook) = &self.hook {
            hook(stage);
        }
        #[cfg(not(feature = "fixture-tools"))]
        let _ = stage;
    }
    /// Caller owns the lifecycle lease and verified native writer release.
    /// This admitted workflow outlives its caller; no SDK/network work belongs
    /// inside a private-directory lock or a session-store command.
    pub async fn commit_released(&self, id: &str, now: &str, activity: Activity) -> Result<Value> {
        self.commit_route(id, now, activity, None).await
    }
    pub(super) async fn commit_released_route(
        &self,
        id: &str,
        now: &str,
        activity: Activity,
        evidence: agentsdock_providers::codex::credentials::routing::RouteEvidence,
    ) -> Result<Value> {
        self.commit_route(id, now, activity, Some(evidence)).await
    }
    async fn commit_route(
        &self,
        id: &str,
        now: &str,
        activity: Activity,
        evidence: Option<agentsdock_providers::codex::credentials::routing::RouteEvidence>,
    ) -> Result<Value> {
        let this = self.clone();
        let id = id.to_owned();
        let now = now.to_owned();
        let check_id = id.clone();
        let check_now = now.clone();
        let backend = self.default_backend.clone();
        let observed = activity.clone();
        let observed_route = evidence.clone();
        let check = Box::new(move |snapshot: &agentsdock_sessions::registry::Snapshot| {
            let Some(row) = snapshot.records.get(&check_id) else {
                return Ok(Some(json!({"applied":false})));
            };
            if let Some(reason) = pending_reason(row, &observed) {
                return Ok(Some(json!({"applied":false,"reason":reason})));
            }
            let Some(plan) = HandoffPlan::prepare(row, &backend, &check_now)? else {
                return Ok(Some(json!({"applied":false})));
            };
            if observed_route.as_ref().is_some_and(|route| {
                plan.thread() != route.thread() || plan.to() != &route.authority().record()
            }) {
                return Err(error(
                    409,
                    "native prepared target or session identity changed",
                ));
            }
            if plan.id() != check_id {
                return Err(error(409, "handoff session identity changed"));
            }
            Ok(None)
        });
        Ok(self
            .registry
            .checked_workflow(
                check,
                Box::new(move |snapshot| {
                    Box::pin(async move {
                        let Some(row) = snapshot.records.get(&id) else {
                            return Ok(CommittedStep::Done(json!({"applied":false})));
                        };
                        if let Some(reason) = pending_reason(row, &activity) {
                            return Ok(CommittedStep::Done(
                                json!({"applied":false,"reason":reason}),
                            ));
                        }
                        let Some(plan) = HandoffPlan::prepare(row, &this.default_backend, &now)?
                        else {
                            return Ok(CommittedStep::Done(json!({"applied":false})));
                        };
                        if plan.id() != id {
                            return Err(error(409, "handoff session identity changed"));
                        }
                        if evidence.as_ref().is_some_and(|route| {
                            plan.thread() != route.thread()
                                || plan.to() != &route.authority().record()
                        }) {
                            return Err(error(
                                409,
                                "native prepared target or session identity changed",
                            ));
                        }
                        let old = Binding::parse(plan.from()).map_err(super::storage)?;
                        let target = Binding::parse(plan.to()).map_err(super::storage)?;
                        let store = this.store.clone();
                        let checkpoint = plan.checkpoint().clone();
                        let thread = plan.thread().map(str::to_owned);
                        let intent = Arc::new(
                            settings::disk(move || {
                                if let Some(evidence) = evidence {
                                    store.begin_handoff_for_route(
                                        thread.as_deref(),
                                        &old,
                                        &target,
                                        checkpoint,
                                        &evidence,
                                    )
                                } else {
                                    store.begin_handoff(
                                        thread.as_deref(),
                                        &old,
                                        &target,
                                        checkpoint,
                                    )
                                }
                            })
                            .await?,
                        );
                        this.checkpoint(HandoffStage::Intent);
                        this.publish(intent, snapshot).await
                    })
                }),
            )
            .await?
            .value)
    }
}
