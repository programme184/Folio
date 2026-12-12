use super::*;
impl Handoff {
    /// Startup recovery runs before settings/forks or any client admission.
    /// Prepared intents can only be abandoned against the exact original row;
    /// committed intents finish publication and keep conflicting state intact.
    pub async fn recover(&self) -> Result<Value> {
        let store = self.store.clone();
        let Some(pending) = settings::disk(move || store.pending_handoff()).await? else {
            return Ok(json!({"recovered":false}));
        };
        let pending = Arc::new(pending);
        let store = self.store.clone();
        let verify = pending.clone();
        settings::disk(move || store.validate_handoff(&verify)).await?;
        let check = Box::new(move |snapshot: &agentsdock_sessions::registry::Snapshot| {
            let plan = HandoffPlan::decode(pending.checkpoint())?;
            if plan.thread() != pending.thread() || *plan.to() != pending.authority().record() {
                return Err(error(
                    503,
                    "provider handoff checkpoint conflicts with its binding",
                ));
            }
            let row = snapshot
                .records
                .get(plan.id())
                .ok_or_else(|| error(409, "handoff session disappeared"))?;
            let state = plan.state(row)?;
            if !pending.committed() && state != HandoffState::Before {
                return Err(error(
                    409,
                    "uncommitted handoff has a foreign session image",
                ));
            }
            Ok(None)
        });
        let this = self.clone();
        Ok(self
            .registry
            .checked_workflow(
                check,
                Box::new(move |snapshot| {
                    Box::pin(async move {
                        let store = this.store.clone();
                        let Some(intent) = settings::disk(move || store.pending_handoff()).await?
                        else {
                            return Ok(CommittedStep::Done(json!({"recovered":false})));
                        };
                        let intent = Arc::new(intent);
                        let plan = HandoffPlan::decode(intent.checkpoint())?;
                        if plan.thread() != intent.thread()
                            || *plan.to() != intent.authority().record()
                        {
                            return Err(error(
                                503,
                                "provider handoff checkpoint conflicts with its binding",
                            ));
                        }
                        let row = snapshot
                            .records
                            .get(plan.id())
                            .ok_or_else(|| error(409, "handoff session disappeared"))?;
                        if !intent.committed() {
                            if plan.state(row)? != HandoffState::Before {
                                return Err(error(
                                    409,
                                    "uncommitted handoff has a foreign session image",
                                ));
                            }
                            let store = this.store.clone();
                            settings::disk(move || store.abandon_handoff(&intent)).await?;
                            return Ok(CommittedStep::Done(
                                json!({"recovered":true,"committed":false}),
                            ));
                        }
                        this.publish(intent, snapshot).await
                    })
                }),
            )
            .await?
            .value)
    }
}
