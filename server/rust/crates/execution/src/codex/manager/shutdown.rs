use super::*;
pub struct Retirement {
    task: agentsdock_providers::operations::Task<Result<usize>>,
}
impl Retirement {
    pub async fn wait(self) -> Result<usize> {
        self.task
            .wait()
            .await
            .map_err(|_| error(503, "native manager retirement worker stopped"))?
    }
}
pub struct Shutdown {
    completion: watch::Receiver<Option<Result<()>>>,
}
impl Shutdown {
    pub async fn wait(mut self) -> Result<()> {
        self.completion
            .wait_for(|value| value.is_some())
            .await
            .map_err(|_| error(503, "native manager shutdown worker stopped"))?;
        self.completion
            .borrow()
            .as_ref()
            .expect("completed native shutdown")
            .clone()
    }
}
impl Manager {
    /// Called on a blocking worker after retirement. Exclude fresh opens
    /// for the duration of one bounded atomic login replacement.
    pub fn with_idle_login(&self, write: impl FnOnce() -> Result<()>) -> Result<()> {
        let state = self.shared.state.lock().expect("native manager");
        if state.closed
            || !state.pending.is_empty()
            || state.opening.keys().any(|k| k.identity.uses_cli_login())
            || state
                .generations
                .values()
                .any(|g| g.key.identity.uses_cli_login())
        {
            return Err(error(409, "Codex is using the current login"));
        }
        write()
    }
    pub async fn retire_unused(&self) -> Result<usize> {
        self.start_retire()?.wait().await
    }
    /// Accepted eviction owns cleanup even when its waiter disappears.
    /// Shutdown joins this worker after fencing new requests.
    pub fn start_retire(&self) -> Result<Retirement> {
        self.retirement(false)
    }
    /// Discard idle CLI generations on explicit sign-in refresh. Never
    /// interrupt a live turn or change a pinned custom connection.
    pub async fn reload_login(&self) -> Result<()> {
        self.retirement(true)?.wait().await?;
        Ok(())
    }
    fn retirement(&self, reload: bool) -> Result<Retirement> {
        let state = self.shared.state.lock().expect("native manager");
        if state.closed {
            return Err(error(503, "native manager is closed"));
        }
        let this = self.clone();
        let task = self
            .shared
            .operations
            .start(move |_| async move { Ok(this.retire_owned(reload).await) })
            .map_err(|_| error(409, "native manager retirement admission is full or closed"))?;
        Ok(Retirement { task })
    }
    async fn retire_owned(&self, reload: bool) -> Result<usize> {
        let (retired, busy) = {
            let mut state = self.shared.state.lock().expect("native manager");
            if reload
                && (!state.pending.is_empty()
                    || state.opening.keys().any(|k| k.identity.uses_cli_login()))
            {
                return Err(error(
                    409,
                    "Wait for Codex startup and connection changes to finish",
                ));
            }
            let ids = state
                .generations
                .iter()
                .filter(|(id, generation)| {
                    (if reload {
                        generation.key.identity.uses_cli_login()
                    } else {
                        !state.owners.values().any(|owner| owner.generation == **id)
                    }) && generation.idle.retire_if_unused()
                })
                .map(|(id, _)| *id)
                .collect::<Vec<_>>();
            let retired = ids
                .into_iter()
                .filter_map(|id| {
                    let generation = state.generations.remove(&id)?;
                    if reload {
                        state.owners.retain(|_, owner| owner.generation != id)
                    }
                    if state.cache.get(&generation.key) == Some(&id) {
                        state.cache.remove(&generation.key);
                    }
                    Some(generation)
                })
                .collect::<Vec<_>>();
            let busy = reload
                && state
                    .generations
                    .values()
                    .any(|g| g.key.identity.uses_cli_login());
            (retired, busy)
        };
        let mut failure = None;
        for generation in &retired {
            let watcher = generation.watcher.lock().expect("native watcher").take();
            if let Some(watcher) = watcher {
                let _ = watcher.cancel_and_wait().await;
            }
            if let Err(error) = generation.idle.close().await {
                failure = Some(error);
            }
        }
        if busy {
            return Err(error(
                409,
                "Finish Codex work and unload active threads before reloading sign-in",
            ));
        }
        failure.map_or(Ok(retired.len()), Err)
    }
    /// Shutdown fences every clone before joining admitted start/handoff work.
    /// Registry shutdown belongs to the host after this method completes.
    pub async fn close(&self) -> Result<()> {
        self.start_close()?.wait().await
    }
    /// Accepted shutdown is host-owned even if every waiter disappears.
    pub fn start_close(&self) -> Result<Shutdown> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| error(503, "native manager shutdown requires an active runtime"))?;
        let mut state = self.shared.state.lock().expect("native manager");
        if let Some(completion) = state.closing.as_ref() {
            return Ok(Shutdown {
                completion: completion.clone(),
            });
        }
        state.closed = true;
        self.shared.slots.close();
        self.shared.stopping.send_replace(true);
        for entry in state.pending.values() {
            entry.updates.send_replace(PendingUpdate::Closed);
        }
        state.pending.clear();
        let generations = state.generations.values().cloned().collect::<Vec<_>>();
        let (done, completion) = watch::channel(None);
        state.closing = Some(completion.clone());
        let this = self.clone();
        runtime.spawn(async move {
            done.send_replace(Some(this.close_owned(generations).await));
        });
        Ok(Shutdown { completion })
    }
    async fn close_owned(&self, generations: Vec<Arc<Generation>>) -> Result<()> {
        let mut failure = None;
        if self.shared.tasks.shutdown().await.is_err() {
            failure = Some(error(503, "native manager task cleanup stopped"));
        }
        for generation in generations {
            if let Err(error) = generation.idle.close().await {
                failure = Some(error);
            }
        }
        if self.shared.starts.shutdown().await.is_err() {
            failure = Some(error(503, "native manager startup cleanup stopped"));
        }
        if self.shared.operations.shutdown().await.is_err() {
            failure = Some(error(503, "native manager operation cleanup stopped"));
        }
        if self.shared.watchers.shutdown().await.is_err() {
            failure = Some(error(503, "native manager watcher cleanup stopped"));
        }
        if self.shared.drainer.shutdown().await.is_err() {
            failure = Some(error(503, "native manager drain cleanup stopped"));
        }
        let mut state = self.shared.state.lock().expect("native manager");
        state.owners.clear();
        state.cache.clear();
        state.opening.clear();
        state.generations.clear();
        failure.map_or(Ok(()), Err)
    }
}
