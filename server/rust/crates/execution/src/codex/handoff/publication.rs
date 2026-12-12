use super::*;
impl Handoff {
    pub(super) async fn publish(
        &self,
        intent: Arc<PendingHandoff>,
        snapshot: agentsdock_sessions::registry::Snapshot,
    ) -> Result<CommittedStep> {
        let plan = HandoffPlan::decode(intent.checkpoint())?;
        if plan.thread() != intent.thread() || *plan.to() != intent.authority().record() {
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
        if !intent.committed() && state != HandoffState::Before {
            return Err(error(
                409,
                "uncommitted handoff has a foreign session image",
            ));
        }
        let store = self.store.clone();
        let owned = intent.clone();
        #[cfg(feature = "fixture-tools")]
        let this = self.clone();
        let committed = Arc::new(
            settings::disk(move || {
                #[cfg(feature = "fixture-tools")]
                {
                    store
                        .fixture_commit_handoff(&owned, &|| this.checkpoint(HandoffStage::Decision))
                }
                #[cfg(not(feature = "fixture-tools"))]
                {
                    store.commit_handoff(&owned)
                }
            })
            .await?,
        );
        self.checkpoint(HandoffStage::Binding);
        let finish = self.finish(committed);
        if state == HandoffState::After {
            return finish(snapshot).await;
        }
        Ok(CommittedStep::Commit {
            command: Command::FinishCodexHandoff {
                id: plan.id().into(),
                checkpoint: plan.checkpoint().clone(),
            },
            next: finish,
        })
    }
    fn finish(&self, intent: Arc<PendingHandoff>) -> CommittedWorkflow {
        let this = self.clone();
        Box::new(move |snapshot| {
            Box::pin(async move {
                this.checkpoint(HandoffStage::Session);
                let plan = HandoffPlan::decode(intent.checkpoint())?;
                let row = snapshot
                    .records
                    .get(plan.id())
                    .ok_or_else(|| error(409, "handoff session disappeared"))?;
                if plan.state(row)? != HandoffState::After {
                    return Err(error(409, "handoff session publication is not durable"));
                }
                let id = plan.id().to_owned();
                let store = this.store.clone();
                settings::disk(move || store.finish_handoff(&intent)).await?;
                this.checkpoint(HandoffStage::Finished);
                Ok(CommittedStep::Done(json!({"applied":true,"id":id})))
            })
        })
    }
}
