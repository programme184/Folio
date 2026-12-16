use super::*;
use serde_json::Value;
impl Manager {
    pub(super) async fn open(&self, row: &Value) -> Result<Arc<Generation>> {
        let scope = routing::scope(row)?;
        // Reusing an authenticated live SDK does not grant a new chat access
        // to credentials revoked since that SDK was started. Existing owners
        // use acquire's separate retained-generation path.
        let store = self.shared.store.clone();
        let requested = scope.clone();
        let selected = tokio::task::spawn_blocking(move || store.for_binding(&requested))
            .await
            .map_err(|_| error(503, "native manager credential validation stopped"))?
            .map_err(|failure| error(failure.status, failure.message))?;
        let parent = routing::thread(row, &self.shared.options.default_backend);
        let key = routing::key(selected.route_identity(), parent.as_deref());
        let mut opening = {
            let mut state = self.shared.state.lock().expect("native manager");
            if state.closed {
                return Err(error(503, "native manager is closed"));
            }
            if let Some(ready) = state
                .cache
                .get(&key)
                .and_then(|id| state.generations.get(id))
            {
                if !ready
                    .idle
                    .admission
                    .released(row["id"].as_str().expect("validated manager row"))
                {
                    return Ok(ready.clone());
                }
                state.cache.remove(&key);
            }
            if let Some(opening) = state.opening.get(&key) {
                opening.clone()
            } else {
                let slot = self
                    .shared
                    .slots
                    .clone()
                    .try_acquire_owned()
                    .map_err(|_| error(409, "native generation capacity is full"))?;
                let id = state
                    .next
                    .checked_add(1)
                    .ok_or_else(|| error(503, "native generation identity exhausted"))?;
                state.next = id;
                let (send, opening) = watch::channel(None);
                let this = self.clone();
                let selected = scope.clone();
                let cache_key = key.clone();
                let job = self
                    .shared
                    .starts
                    .start(move |_| async move {
                        let options = &this.shared.options;
                        let opened = if let Some(parent) = parent {
                            Idle::start_for_thread(
                                this.shared.registry.clone(),
                                this.shared.store.clone(),
                                &parent,
                                options.config.clone(),
                                options.default_backend.clone(),
                                options.roots.clone(),
                                options.operation_limit,
                            )
                            .await
                        } else {
                            Idle::start(
                                this.shared.registry.clone(),
                                this.shared.store.clone(),
                                selected,
                                options.config.clone(),
                                options.default_backend.clone(),
                                options.roots.clone(),
                                options.operation_limit,
                            )
                            .await
                        };
                        let result = this
                            .publish_generation(id, cache_key.clone(), slot, opened)
                            .await;
                        this.shared
                            .state
                            .lock()
                            .expect("native manager")
                            .opening
                            .remove(&cache_key);
                        send.send_replace(Some(result));
                        Ok(())
                    })
                    .map_err(|_| {
                        error(409, "native generation startup admission is full or closed")
                    })?;
                // Startup belongs to starts, including after every waiter disappears.
                drop(job);
                state.opening.insert(key.clone(), opening.clone());
                opening
            }
        };
        opening
            .wait_for(|value| value.is_some())
            .await
            .map_err(|_| error(503, "native generation startup worker stopped"))?;
        opening
            .borrow()
            .as_ref()
            .expect("completed native startup")
            .clone()
    }
    pub(super) async fn publish_generation(
        &self,
        id: u64,
        key: routing::Key,
        slot: OwnedSemaphorePermit,
        opened: Result<Idle>,
    ) -> Result<Arc<Generation>> {
        let idle = opened?;
        if idle.route_identity() != Some(&key.identity) {
            idle.close().await?;
            return Err(error(
                409,
                "native credentials changed during SDK preparation",
            ));
        }
        let generation = Arc::new(Generation {
            id,
            key: key.clone(),
            idle,
            _slot: slot,
            watcher: Mutex::new(None),
        });
        if let Err(failure) = self.watch_generation(&generation) {
            generation.idle.close().await?;
            return Err(failure);
        }
        let closed = {
            let mut state = self.shared.state.lock().expect("native manager");
            if state.closed {
                true
            } else {
                state.cache.insert(key, id);
                state.generations.insert(id, generation.clone());
                false
            }
        };
        if closed {
            generation.idle.close().await?;
            return Err(error(503, "native manager closed during SDK startup"));
        }
        Ok(generation)
    }
}
