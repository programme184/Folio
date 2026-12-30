use super::*;
impl Manager {
    pub async fn adopt_fork(&self, id: &str, thread: &str) -> Result<()> {
        let row = self.row(id).await?;
        self.shared
            .forks
            .adopt(id, thread, routing::scope(&row)?)
            .await?;
        Ok(())
    }
    /// Drop the retained owner only after the registry has durably detached
    /// the old thread. No caller may borrow it during this transition.
    pub async fn rotate_idle(
        &self,
        id: &str,
        expected: &serde_json::Value,
        mutation: agentsdock_sessions::Mutation,
    ) -> Result<()> {
        use agentsdock_sessions::registry::{Command, CommittedStep};
        let gate = self.gate(id)?;
        let _gate = gate.lock().await;
        let row = self.row(id).await?;
        if row.as_ref() != expected {
            return Err(error(409, "Chat changed before rotation"));
        }
        let owner = self.owner(id, &row)?;
        let _reservation = owner
            .as_ref()
            .map(|g| g.idle.reserve_rotation(id))
            .transpose()?;
        if let Some(owner) = owner
            && let Some(t) = routing::thread(&row, &self.shared.options.default_backend)
            && owner.idle.owned_runtime().is_thread_loaded(&t)
        {
            return Err(error(409, "Thread is still loaded"));
        }
        let session = id.to_owned();
        self.shared
            .registry
            .committed_workflow(Box::new(move |snapshot| {
                Box::pin(async move {
                    if snapshot.records.get(&session) != Some(&row) {
                        return Err(error(409, "Chat changed before rotation"));
                    }
                    Ok(CommittedStep::Commit {
                        command: Command::Patch {
                            id: session,
                            mutation,
                        },
                        next: Box::new(|_| {
                            Box::pin(async { Ok(CommittedStep::Done(serde_json::Value::Null)) })
                        }),
                    })
                })
            }))
            .await?;
        self.shared
            .state
            .lock()
            .expect("native manager")
            .owners
            .remove(id);
        self.wake();
        Ok(())
    }
    /// Internal post-creation port. The host first durably publishes/adopts the
    /// created native thread. This acknowledgement never creates a binding or
    /// permits an arbitrary thread-ID patch/rotation to reuse a live owner.
    pub async fn acknowledge_created_identity(&self, lease: &Lease) -> Result<()> {
        let id = lease.session();
        let gate = self.gate(id)?;
        let _gate = gate.lock().await;
        self.acknowledge_created_identity_owned(lease).await
    }
    // Caller holds the chat gate and a task lease. Shutdown joins admitted
    // tasks before retiring their registered generations.
    pub(super) async fn acknowledge_created_identity_owned(&self, lease: &Lease) -> Result<()> {
        let id = lease.session();
        let row = self.row(id).await?;
        let parent = routing::thread(&row, &self.shared.options.default_backend)
            .ok_or_else(|| error(409, "created native identity is absent"))?;
        if !lease.runtime()?.is_thread_loaded(&parent)
            || !lease.generation.idle.scope_matches(&routing::scope(&row)?)
        {
            return Err(error(
                409,
                "created native identity is not owned by this lease",
            ));
        }
        let store = self.shared.store.clone();
        let thread = parent.clone();
        // This lease already owns the authenticated generation. Forget may
        // revoke new admission after thread/start was sent; acknowledging the
        // durable identity must not reopen those now-revoked credentials.
        let scope = tokio::task::spawn_blocking(move || store.thread_authority(&thread, true))
            .await
            .map_err(|_| error(503, "created native binding validation stopped"))?
            .map_err(|failure| error(failure.status, failure.message))?;
        if !lease.generation.idle.scope_matches(&scope) {
            return Err(error(409, "created native binding differs from this lease"));
        }
        let latest = self.row(id).await?;
        if routing::anchor(&latest) != routing::anchor(&row) {
            return Err(error(
                409,
                "created native identity changed during acknowledgement",
            ));
        }
        let mut state = self.shared.state.lock().expect("native manager");
        if state
            .generations
            .get(&lease.generation.id)
            .is_none_or(|registered| !Arc::ptr_eq(registered, &lease.generation))
        {
            return Err(error(
                409,
                "native creation lease belongs to another manager",
            ));
        }
        let owner = state
            .owners
            .get_mut(id)
            .ok_or_else(|| error(409, "native creation owner is absent"))?;
        if owner.generation != lease.generation.id
            || owner
                .parent
                .as_ref()
                .is_some_and(|previous| previous != &parent)
        {
            return Err(error(
                409,
                "native creation acknowledgement cannot replace an existing identity",
            ));
        }
        owner.parent = Some(parent);
        owner.anchor = routing::anchor(&latest);
        drop(state);
        self.wake();
        Ok(())
    }
}
