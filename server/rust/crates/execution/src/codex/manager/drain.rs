//! Coalesced lifecycle wakeups. No timer or metadata-error feedback loop.
use super::*;
use serde_json::{Value, json};
#[derive(Clone)]
pub enum PendingUpdate {
    Queued,
    Deferred(Value),
    Failed(agentsdock_sessions::registry::Error),
    Applied(Value),
    Unchanged(Value),
    Closed,
}
pub struct Pending {
    updates: watch::Receiver<PendingUpdate>,
}
impl Pending {
    pub fn current(&self) -> PendingUpdate {
        self.updates.borrow().clone()
    }
    pub async fn changed(&mut self) -> Result<PendingUpdate> {
        self.updates
            .changed()
            .await
            .map_err(|_| error(503, "native pending operation closed"))?;
        Ok(self.current())
    }
}
pub(super) struct Entry {
    now: String,
    sequence: u64,
    stamp: Option<Value>,
    pub updates: watch::Sender<PendingUpdate>,
}
impl Manager {
    pub(super) fn wake(&self) {
        let _ = self.shared.wake.try_send(());
    }
    /// Call after a durable pending/goal/session mutation. One accepted intent
    /// stays host-owned after its UI waiter closes; later saves coalesce.
    pub fn schedule_pending(&self, id: &str, now: &str) -> Result<Pending> {
        if id.is_empty() || id.len() > 512 || now.len() > 128 {
            return Err(error(400, "invalid native pending operation identity"));
        }
        let mut state = self.shared.state.lock().expect("native manager");
        if state.closed {
            return Err(error(503, "native manager is closed"));
        }
        if !state.pending.contains_key(id)
            && state.pending.len() >= self.shared.options.session_limit
        {
            return Err(error(409, "native pending capacity is full"));
        }
        state.pending_sequence = state
            .pending_sequence
            .checked_add(1)
            .ok_or_else(|| error(503, "native pending identity exhausted"))?;
        let sequence = state.pending_sequence;
        let entry = state.pending.entry(id.into()).or_insert_with(|| Entry {
            sequence,
            now: now.into(),
            stamp: None,
            updates: watch::channel(PendingUpdate::Queued).0,
        });
        entry.sequence = sequence;
        entry.now = now.into();
        entry.stamp = None;
        entry.updates.send_replace(PendingUpdate::Queued);
        let pending = Pending {
            updates: entry.updates.subscribe(),
        };
        drop(state);
        self.wake();
        Ok(pending)
    }
    pub(super) fn start_drain(&self, mut input: tokio::sync::mpsc::Receiver<()>) -> Result<()> {
        let owner = Arc::downgrade(&self.shared);
        let mut stopping = self.shared.stopping.subscribe();
        let task = self
            .shared
            .drainer
            .start(move |mut cancel| async move {
                loop {
                    tokio::select! {biased;
                        _=stopping.changed()=>break,
                        _=cancel.changed()=>break,
                        next=input.recv()=>if next.is_none(){break;},
                    }
                    let Some(shared) = owner.upgrade() else {
                        break;
                    };
                    let manager = Manager { shared };
                    manager.drain_once().await;
                }
                Ok(())
            })
            .map_err(|_| {
                error(
                    503,
                    "native manager requires an active runtime for drain ownership",
                )
            })?;
        *self.shared.drain_task.lock().expect("native drain") = Some(task);
        Ok(())
    }
    pub(super) fn watch_generation(&self, generation: &Arc<Generation>) -> Result<()> {
        let mut native = generation.idle.owned_runtime().client().activity_changes();
        let mut admission = generation.idle.admission.changes();
        let owner = Arc::downgrade(&self.shared);
        let mut stopping = self.shared.stopping.subscribe();
        let task = self
            .shared
            .watchers
            .start(move |mut cancel| async move {
                loop {
                    tokio::select! {biased;
                        _=stopping.changed()=>break,
                        _=cancel.changed()=>break,
                        changed=native.changed()=>if changed.is_err(){break;},
                        changed=admission.changed()=>if changed.is_err(){break;},
                    }
                    let Some(shared) = owner.upgrade() else {
                        break;
                    };
                    let _ = shared.wake.try_send(());
                }
                Ok(())
            })
            .map_err(|_| error(409, "native watcher admission is full or closed"))?;
        *generation.watcher.lock().expect("native watcher") = Some(task);
        Ok(())
    }
    async fn stamp(&self, id: &str) -> Result<Value> {
        let row = self.row(id).await?;
        let owner = {
            let state = self.shared.state.lock().expect("native manager");
            state
                .owners
                .get(id)
                .and_then(|owner| state.generations.get(&owner.generation))
                .cloned()
        };
        let native = if let Some(owner) = owner.as_ref() {
            owner.idle.retry_stamp(id).await?
        } else {
            Value::Null
        };
        Ok(json!([
            owner.map(|owner| owner.id),
            routing::anchor(&row),
            row["_codex_provider_pending"],
            row["codex_goal"]["status"],
            native
        ]))
    }
    async fn drain_once(&self) {
        let pending = {
            let state = self.shared.state.lock().expect("native manager");
            if state.closed {
                return;
            }
            state
                .pending
                .iter()
                .map(|(id, entry)| {
                    (
                        id.clone(),
                        entry.now.clone(),
                        entry.sequence,
                        entry.stamp.clone(),
                    )
                })
                .collect::<Vec<_>>()
        };
        for (id, now, sequence, previous) in pending {
            let before = match self.stamp(&id).await {
                Ok(stamp) => stamp,
                Err(failure) => {
                    let mut state = self.shared.state.lock().expect("native manager");
                    if state
                        .pending
                        .get(&id)
                        .is_some_and(|entry| entry.sequence == sequence)
                        && let Some(entry) = state.pending.remove(&id)
                    {
                        entry.updates.send_replace(PendingUpdate::Failed(failure));
                    }
                    continue;
                }
            };
            if previous.as_ref() == Some(&before) {
                continue;
            }
            let result = self.apply_pending(&id, &now).await;
            let after = self.stamp(&id).await.ok();
            let retry = after.as_ref().is_some_and(|after| after != &before);
            let mut state = self.shared.state.lock().expect("native manager");
            let Some(entry) = state.pending.get_mut(&id) else {
                continue;
            };
            // A newer accepted save owns a fresh attempt, even if its wall
            // time string happens to be identical to the earlier request.
            if entry.sequence != sequence {
                continue;
            }
            let applied = result.as_ref().is_ok_and(|value| value["applied"] == true);
            let unchanged =
                result.is_ok() && after.as_ref().is_some_and(|stamp| !stamp[2].is_object());
            entry.stamp = Some(before);
            entry.updates.send_replace(match result {
                Ok(value) if applied => PendingUpdate::Applied(value),
                Ok(value) if unchanged => PendingUpdate::Unchanged(value),
                Ok(value) => PendingUpdate::Deferred(value),
                Err(failure) => PendingUpdate::Failed(failure),
            });
            if applied || unchanged {
                state.pending.remove(&id);
            }
            drop(state);
            if retry {
                self.wake();
            }
        }
    }
}
