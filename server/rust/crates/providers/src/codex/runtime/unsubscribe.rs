//! Unsubscribe retires the observed owner/subscriptions only, never a successor
//! installed while its response was in flight.
use super::super::{Error, SendGuard};
use super::{Runtime, protocol};
use serde_json::json;
use std::{collections::BTreeSet, sync::Arc};
impl Runtime {
    pub async fn unsubscribe_thread(&self, thread: &str) -> Result<String, Error> {
        protocol::nonempty(thread)?;
        let (owner, current) = {
            let state = self.inner.owned.state.lock().expect("native ownership");
            let owner = state.active.get(thread).copied();
            let current = owner
                .and_then(|token| state.turns.get(&token))
                .map(|entry| entry.current.clone());
            (owner, current)
        };
        let transport = self.client().state();
        let subscriptions: BTreeSet<u64> = transport
            .inner
            .lock()
            .expect("native state")
            .subscriptions
            .iter()
            .filter(|(_, sink)| sink.scope.thread.as_deref() == Some(thread))
            .map(|(id, _)| *id)
            .collect();
        let runtime = Arc::downgrade(&self.inner);
        let observed_thread = thread.to_owned();
        let observed_ids = subscriptions.clone();
        let observed_current = current.clone();
        let same_scope: SendGuard = Arc::new(move || {
            let Some(runtime) = runtime.upgrade() else {
                return false;
            };
            let state = runtime.owned.state.lock().expect("native ownership");
            if state.closed
                || state.active.get(&observed_thread).copied() != owner
                || owner
                    .and_then(|token| state.turns.get(&token))
                    .map(|e| &e.current)
                    != observed_current.as_ref()
            {
                return false;
            }
            !runtime
                .client
                .state()
                .inner
                .lock()
                .expect("native state")
                .subscriptions
                .iter()
                .any(|(id, sink)| {
                    sink.scope.thread.as_ref() == Some(&observed_thread)
                        && !observed_ids.contains(id)
                })
        });
        let reply = self
            .request(
                "thread/unsubscribe",
                json!({"threadId":thread}),
                None,
                None,
                Some(same_scope.clone()),
            )
            .await?;
        let status = reply.value["status"]
            .as_str()
            .filter(|status| matches!(*status, "notLoaded" | "notSubscribed" | "unsubscribed"))
            .ok_or_else(|| protocol::bad("native unsubscribe response is invalid"))?
            .to_owned();
        {
            let mut state = self.inner.owned.state.lock().expect("native ownership");
            let mut wire = transport.inner.lock().expect("native state");
            if owner.is_some_and(|token| {
                state.active.get(thread) == Some(&token)
                    && state.turns.get(&token).map(|entry| &entry.current) != current.as_ref()
            }) {
                return Ok(status);
            }
            let unchanged = !state.closed
                && wire.closed.is_none()
                && state.active.get(thread).copied() == owner
                && owner
                    .and_then(|token| state.turns.get(&token))
                    .map(|entry| &entry.current)
                    == current.as_ref()
                && !wire.subscriptions.iter().any(|(id, sink)| {
                    sink.scope.thread.as_deref() == Some(thread) && !subscriptions.contains(id)
                });
            if unchanged {
                state.loaded.remove(thread);
            }
            if let Some(token) = owner.filter(|token| state.active.get(thread) == Some(token)) {
                state.active.remove(thread);
                if let Some(entry) = state.turns.get_mut(&token) {
                    entry.closed = true;
                    entry.completed = true;
                }
            }
            for id in subscriptions {
                wire.subscriptions.remove(&id);
            }
        }
        Ok(status)
    }
}
