//! Guarded steer/interrupt admission and exact receive-order watermarks.
use super::super::{Error, ErrorKind, SendGuard};
use super::{protocol, turns::Turn};
use serde_json::{Value, json};
use std::sync::Arc;
impl Turn {
    /// Capture the exact subscription boundary at stdin delivery. An item
    /// queued before this write cannot belong to the confirmed request.
    pub async fn confirmed_shell(
        &self,
        command: &str,
        stop: tokio::sync::watch::Receiver<bool>,
        mark: Arc<std::sync::atomic::AtomicU64>,
    ) -> Result<(), Error> {
        use std::sync::atomic::Ordering;
        protocol::nonempty(command)?;
        let owner = self.snapshot()?;
        protocol::nonempty(&owner.turn_id)?;
        let boundary = self
            .runtime()
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .turns
            .get(&self.token())
            .ok_or_else(|| Error::local(ErrorKind::Closed, "native turn owner closed"))?
            .boundary
            .clone();
        let check = Arc::new(move || {
            if *stop.borrow() {
                return false;
            }
            mark.store(boundary.sequence.load(Ordering::Acquire), Ordering::Release);
            true
        });
        let reply = self
            .runtime()
            .request(
                "thread/shellCommand",
                json!({"threadId":owner.thread_id,"command":command}),
                None,
                None,
                Some(self.guard(Some(owner.turn_id), false, Some(check))),
            )
            .await?;
        protocol::acknowledgement(reply.value)
    }
    pub(super) fn guard(
        &self,
        expected: Option<String>,
        completed: bool,
        external: Option<SendGuard>,
    ) -> SendGuard {
        let runtime = Arc::downgrade(&self.runtime().inner);
        let token = self.token();
        Arc::new(move || {
            let Some(runtime) = runtime.upgrade() else {
                return false;
            };
            let valid = {
                let state = runtime.owned.state.lock().expect("native ownership");
                state.turns.get(&token).is_some_and(|e| {
                    !e.closed
                        && e.completed == completed
                        && state.active.get(&e.thread) == Some(&token)
                        && expected.as_ref().is_none_or(|id| &e.current == id)
                        && (!completed || e.retained && e.completed_ids.contains(&e.current))
                })
            };
            valid && external.as_ref().is_none_or(|guard| guard())
        })
    }
    pub async fn interrupt(&self) -> Result<(), Error> {
        let snapshot = self.snapshot()?;
        protocol::nonempty(&snapshot.turn_id)?;
        self.runtime()
            .request(
                "turn/interrupt",
                json!({"threadId":snapshot.thread_id,"turnId":snapshot.turn_id}),
                None,
                None,
                Some(self.guard(Some(snapshot.turn_id), false, None)),
            )
            .await?;
        Ok(())
    }
    pub async fn steer(
        &self,
        input: Vec<Value>,
        message_id: Option<&str>,
        external: Option<SendGuard>,
    ) -> Result<(String, u64), Error> {
        let snapshot = self.snapshot()?;
        protocol::nonempty(&snapshot.turn_id)?;
        let mut params =
            json!({"threadId":snapshot.thread_id,"expectedTurnId":snapshot.turn_id,"input":input});
        if let Some(id) = message_id.filter(|id| !id.is_empty()) {
            params["clientUserMessageId"] = json!(id);
        }
        let boundary = self
            .runtime()
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .turns
            .get(&self.token())
            .ok_or_else(|| Error::local(ErrorKind::Closed, "native turn owner closed"))?
            .boundary
            .clone();
        let reply = self
            .runtime()
            .request(
                "turn/steer",
                params,
                None,
                Some(&boundary),
                Some(self.guard(Some(snapshot.turn_id.clone()), false, external)),
            )
            .await?;
        if reply.value["turnId"] != snapshot.turn_id {
            return Err(protocol::bad(
                "native steer returned a different turn identity",
            ));
        }
        Ok((
            snapshot.turn_id,
            reply
                .notification_watermark
                .ok_or_else(|| protocol::bad("native steer response watermark missing"))?,
        ))
    }
}
