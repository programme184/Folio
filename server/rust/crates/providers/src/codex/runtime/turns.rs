//! Provisional turns and retained goal streams. A receipt never overwrites
//! newer identities already observed in the native stdout order.
use super::super::{Delivery, Error, ErrorKind, Notification, PendingRequest, Scope};
use super::{Runtime, ownership::Entry, protocol};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{Arc, Weak, atomic::AtomicU8},
    time::Duration,
};
pub(super) struct Handle {
    runtime: Runtime,
    token: u64,
    lease: u64,
}
impl Drop for Handle {
    fn drop(&mut self) {
        self.runtime
            .inner
            .owned
            .release(self.token, true, Some(self.lease));
    }
}
#[derive(Clone)]
pub struct Turn {
    handle: Arc<Handle>,
}
#[derive(Clone, Debug)]
pub struct TurnSnapshot {
    pub thread_id: String,
    pub turn_id: String,
    pub initial_turn_id: String,
    pub completed: bool,
    pub closed: bool,
    pub retained: bool,
    pub delivery: Delivery,
}
pub struct GoalStart(TurnStart);
impl GoalStart {
    pub fn turn(&self) -> Turn {
        self.0.turn()
    }
    /// Goal acknowledgments have no turn ID. Only the ordered notification
    /// stream may bind this owner to a native turn.
    pub async fn accept(&mut self) -> Result<Value, Error> {
        let request = self
            .0
            .pending
            .take()
            .ok_or_else(|| Error::local(ErrorKind::Closed, "goal start already awaited"))?;
        match request.wait().await {
            Ok(reply) => super::goals::goal(
                reply.value["goal"].clone(),
                &self.0.turn.snapshot()?.thread_id,
            ),
            Err(err) => {
                if err.safe_to_retry() {
                    self.0.turn.close()
                }
                Err(err)
            }
        }
    }
}
pub struct TurnStart {
    // Cancel the queued RPC before releasing its provisional domain owner.
    // This ordering also holds when Drop races the writer on another thread.
    pending: Option<PendingRequest>,
    turn: Turn,
}
impl Runtime {
    fn turn_handle(&self, token: u64) -> Result<Turn, Error> {
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        let entry = state
            .turns
            .get_mut(&token)
            .ok_or_else(|| Error::local(ErrorKind::Closed, "native turn owner closed"))?;
        if let Some(handle) = entry.handle.upgrade() {
            return Ok(Turn { handle });
        }
        entry.lease = entry
            .lease
            .checked_add(1)
            .ok_or_else(|| Error::local(ErrorKind::Capacity, "native turn leases exhausted"))?;
        let handle = Arc::new(Handle {
            runtime: self.clone(),
            token,
            lease: entry.lease,
        });
        entry.handle = Arc::downgrade(&handle);
        Ok(Turn { handle })
    }
    pub fn owned_turn(&self, thread: &str) -> Option<Turn> {
        let token = self
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .active
            .get(thread)
            .copied()?;
        self.turn_handle(token).ok()
    }
    pub fn active_turn(&self, thread: &str) -> Option<Turn> {
        let turn = self.owned_turn(thread)?;
        let state = turn.snapshot().ok()?;
        (!state.completed && !state.closed).then_some(turn)
    }
    /// Callers retain this admission object while awaiting accept. If their
    /// wait is cancelled after delivery, `turn()`/`owned_turn()` can reconcile
    /// native notifications without replaying the user input.
    pub fn begin_turn(
        &self,
        thread: &str,
        input: Vec<Value>,
        mut overrides: Value,
        retained: bool,
        timeout: Option<Duration>,
    ) -> Result<TurnStart, Error> {
        protocol::nonempty(thread)?;
        if !overrides.is_object() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "native turn overrides must be an object",
            ));
        }
        overrides["threadId"] = json!(thread);
        overrides["input"] = json!(input);
        self.begin_owned(thread, "turn/start", overrides, retained, timeout)
    }
    /// Install the thread subscription before dispatch. The empty RPC
    /// acknowledgment is not a completion notification.
    pub async fn compact_owned(&self, thread: &str) -> Result<Turn, Error> {
        protocol::nonempty(thread)?;
        let mut start = self.begin_owned(
            thread,
            "thread/compact/start",
            json!({"threadId":thread}),
            false,
            None,
        )?;
        let pending = start.pending.take().expect("new compaction request");
        let result = pending.wait().await?;
        protocol::acknowledgement(result.value)?;
        Ok(start.turn())
    }
    /// The caller has already obtained explicit user confirmation. Only
    /// the native commandExecution/userShell item identifies the command.
    pub async fn confirmed_shell(&self, thread: &str, command: &str) -> Result<Turn, Error> {
        protocol::nonempty(thread)?;
        protocol::nonempty(command)?;
        let mut start = self.begin_owned(
            thread,
            "thread/shellCommand",
            json!({"threadId":thread,"command":command}),
            true,
            None,
        )?;
        let reply = start
            .pending
            .take()
            .expect("new shell request")
            .wait()
            .await?;
        protocol::acknowledgement(reply.value)?;
        Ok(start.turn())
    }
    /// Subscribe before sending the review. Inline delivery must retain both
    /// the requested thread and the turn observed on the notification stream.
    pub async fn review_inline(&self, thread: &str, target: Value) -> Result<Turn, Error> {
        protocol::nonempty(thread)?;
        let mut start = self.begin_owned(
            thread,
            "review/start",
            json!({"threadId":thread,"target":target,"delivery":"inline"}),
            true,
            None,
        )?;
        let pending = start.pending.take().expect("new inline review");
        let reply = pending.wait().await?.value;
        if reply["reviewThreadId"] != thread {
            return Err(protocol::bad("inline review changed thread"));
        }
        let id = reply["turn"]["id"]
            .as_str()
            .filter(|v| !v.is_empty() && v.len() <= 512)
            .ok_or_else(|| protocol::bad("inline review returned no turn identity"))?;
        // Only bind the receipt to the inline operation, never a nested turn.
        let initial = start.turn.snapshot()?.initial_turn_id;
        if initial.is_empty() {
            start.turn.bind_initial(id)?
        } else if initial != id {
            return Err(protocol::bad(
                "review receipt disagreed with initial notification",
            ));
        }
        Ok(start.turn())
    }
    pub fn begin_goal_resume(
        &self,
        thread: &str,
        patch: super::GoalPatch,
        timeout: Option<Duration>,
    ) -> Result<GoalStart, Error> {
        let params = self.goal_params(thread, patch)?;
        if params["status"] != "active" {
            return Err(protocol::bad("goal resume requires active status"));
        }
        self.begin_owned(thread, "thread/goal/set", params, true, timeout)
            .map(GoalStart)
    }
    fn begin_owned(
        &self,
        thread: &str,
        method: &'static str,
        params: Value,
        retained: bool,
        timeout: Option<Duration>,
    ) -> Result<TurnStart, Error> {
        self.claim_thread(thread)?;
        let subscription = self.client().subscribe(Scope {
            thread: Some(thread.into()),
            turn: None,
        })?;
        let boundary = subscription.boundary();
        let sub_id = subscription.id;
        let token = {
            let mut state = self.inner.owned.state.lock().expect("native ownership");
            if state.closed {
                return Err(Error::local(
                    ErrorKind::Disconnected,
                    "native generation closed",
                ));
            }
            if state.active.contains_key(thread) {
                return Err(Error::local(
                    ErrorKind::Ownership,
                    "thread already has a native turn owner",
                ));
            }
            if state.turns.len() >= self.inner.options.turn_owner_limit {
                return Err(Error::local(
                    ErrorKind::Capacity,
                    "native turn owner admission is full",
                ));
            }
            state.next_owner = state.next_owner.checked_add(1).ok_or_else(|| {
                Error::local(ErrorKind::Capacity, "native turn identities exhausted")
            })?;
            let token = state.next_owner;
            state.turns.insert(
                token,
                Entry {
                    thread: thread.into(),
                    current: String::new(),
                    initial: String::new(),
                    completed: false,
                    closed: false,
                    retained,
                    completed_ids: BTreeSet::new(),
                    subscription: sub_id,
                    stream: Arc::new(tokio::sync::Mutex::new(subscription)),
                    delivery: Arc::new(AtomicU8::new(0)),
                    boundary,
                    handle: Weak::new(),
                    lease: 0,
                },
            );
            state.active.insert(thread.into(), token);
            token
        };
        let turn = self.turn_handle(token)?;
        let pending = self.client().begin_request(
            method,
            params,
            timeout,
            None,
            Some(turn.guard(None, false, None)),
        )?;
        if let Some(entry) = self
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .turns
            .get_mut(&token)
        {
            entry.delivery = pending.delivery.clone();
        } else {
            let mut error = Error::local(
                ErrorKind::Ownership,
                "native turn owner closed during admission",
            );
            error.delivery = pending.delivery();
            return Err(error);
        }
        Ok(TurnStart {
            turn,
            pending: Some(pending),
        })
    }
}
impl TurnStart {
    pub fn turn(&self) -> Turn {
        self.turn.clone()
    }
    pub async fn accept(&mut self) -> Result<Turn, Error> {
        let request = self.pending.take().ok_or_else(|| {
            Error::local(ErrorKind::Closed, "native turn start was already awaited")
        })?;
        match request.wait().await {
            Ok(reply) => {
                let accepted = reply.value["turn"]["id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| protocol::bad("native turn start returned no identity"))?;
                self.turn.bind_initial(accepted)?;
                Ok(self.turn.clone())
            }
            Err(error) => {
                if error.safe_to_retry() {
                    self.turn.close();
                }
                Err(error)
            }
        }
    }
}
impl Turn {
    pub(super) fn runtime(&self) -> &Runtime {
        &self.handle.runtime
    }
    pub(super) fn token(&self) -> u64 {
        self.handle.token
    }
    pub fn snapshot(&self) -> Result<TurnSnapshot, Error> {
        let state = self
            .runtime()
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership");
        let entry = state
            .turns
            .get(&self.handle.token)
            .ok_or_else(|| Error::local(ErrorKind::Closed, "native turn owner closed"))?;
        Ok(TurnSnapshot {
            thread_id: entry.thread.clone(),
            turn_id: entry.current.clone(),
            initial_turn_id: entry.initial.clone(),
            completed: entry.completed,
            closed: entry.closed,
            retained: entry.retained,
            delivery: Delivery::load(&entry.delivery),
        })
    }
    fn bind_initial(&self, id: &str) -> Result<(), Error> {
        let mut state = self
            .runtime()
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership");
        let entry = state
            .turns
            .get_mut(&self.handle.token)
            .filter(|e| !e.closed)
            .ok_or_else(|| protocol::bad("native turn owner changed after delivery"))?;
        if !entry.current.is_empty() && entry.current != id {
            if !entry.retained || !entry.completed_ids.contains(id) {
                return Err(protocol::bad(
                    "native turn response disagreed with early notifications",
                ));
            }
        } else {
            entry.current = id.into();
            if !entry.retained {
                self.runtime().inner.owned.scope(
                    entry.subscription,
                    Scope {
                        thread: Some(entry.thread.clone()),
                        turn: Some(id.into()),
                    },
                );
            }
        }
        entry.initial = id.into();
        Ok(())
    }
    pub fn adopt_turn_id(&self, id: &str) -> Result<(), Error> {
        protocol::nonempty(id)?;
        let mut state = self
            .runtime()
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership");
        let entry = state
            .turns
            .get_mut(&self.handle.token)
            .filter(|e| !e.closed)
            .ok_or_else(|| Error::local(ErrorKind::Closed, "native turn owner closed"))?;
        if !entry.current.is_empty() && entry.current != id {
            return Err(protocol::bad("provisional native turn is already bound"));
        }
        entry.current = id.into();
        if entry.initial.is_empty() {
            entry.initial = id.into();
        }
        if !entry.retained {
            self.runtime().inner.owned.scope(
                entry.subscription,
                Scope {
                    thread: Some(entry.thread.clone()),
                    turn: Some(id.into()),
                },
            );
        }
        Ok(())
    }
    pub async fn next(&self) -> Result<Notification, Error> {
        let stream = self
            .runtime()
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .turns
            .get(&self.handle.token)
            .ok_or_else(|| Error::local(ErrorKind::Closed, "native turn owner closed"))?
            .stream
            .clone();
        stream.lock().await.next().await
    }
    pub fn close(&self) {
        self.runtime()
            .inner
            .owned
            .release(self.handle.token, false, None);
    }
}
