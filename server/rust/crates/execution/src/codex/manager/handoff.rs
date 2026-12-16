use super::*;
use serde_json::{Value, json};
impl Manager {
    pub async fn apply_pending(&self, id: &str, now: &str) -> Result<Value> {
        let gate = self.gate(id)?;
        let this = self.clone();
        let id = id.to_owned();
        let now = now.to_owned();
        self.shared
            .operations
            .start(move |_| async move {
                let _gate = gate.lock().await;
                Ok(this.handoff_owned(&id, &now).await)
            })
            .map_err(|_| error(409, "native manager handoff admission is full or closed"))?
            .wait()
            .await
            .map_err(|_| error(503, "native manager handoff worker stopped"))?
    }
    async fn handoff_owned(&self, id: &str, now: &str) -> Result<Value> {
        let row = self.row(id).await?;
        if !row["_codex_provider_pending"].is_object() {
            return Ok(json!({"applied":false}));
        }
        let source = self
            .owner(id, &row)?
            .ok_or_else(|| error(409, "native handoff has no retained source generation"))?;
        let slot = self
            .shared
            .slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| error(409, "native handoff generation capacity is full"))?;
        let result = source
            .idle
            .start_reconfigured_handoff(id, now, None, self.shared.options.config.clone())?
            .wait()
            .await?;
        if result["applied"] != true {
            return Ok(result);
        }
        {
            let mut state = self.shared.state.lock().expect("native manager");
            state.owners.remove(id);
        }
        let options = &self.shared.options;
        let row = self.row(id).await?;
        let expected_scope = routing::scope(&row)?;
        let parent = routing::thread(&row, &options.default_backend);
        if let Some(target) = source.idle.take_prepared_target(id) {
            if target.evidence().authority() != &expected_scope
                || target.evidence().thread() != parent.as_deref()
            {
                target.close().await;
                return Err(error(
                    409,
                    "committed native session changed before manager adoption",
                ));
            }
            let key = routing::key(target.evidence().route_identity(), parent.as_deref());
            let next = {
                let mut state = self.shared.state.lock().expect("native manager");
                let next = state
                    .next
                    .checked_add(1)
                    .ok_or_else(|| error(503, "native generation identity exhausted"))?;
                state.next = next;
                next
            };
            let opened = Idle::adopt_target(
                self.shared.registry.clone(),
                self.shared.store.clone(),
                target,
                options.default_backend.clone(),
                options.roots.clone(),
                options.operation_limit,
            )
            .await;
            let target = self.publish_generation(next, key, slot, opened).await?;
            let mut state = self.shared.state.lock().expect("native manager");
            if !state.closed {
                state.owners.insert(
                    id.into(),
                    Owner::new(target.id, &row, &options.default_backend),
                );
            }
        }
        self.retire_unused().await?;
        Ok(result)
    }
}
