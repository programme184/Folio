//! Request/subscription lifetimes and generation-bound approval receipts.
use super::{
    io::{self, Write},
    state::*,
    wire,
};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
pub struct PendingRequest {
    pub(crate) id: u64,
    pub(crate) input: oneshot::Receiver<Result<Reply, Error>>,
    pub(crate) delivery: Arc<AtomicU8>,
    pub(crate) deadline: Instant,
    pub(crate) state: Arc<State>,
}
impl PendingRequest {
    pub fn delivery(&self) -> Delivery {
        Delivery::load(&self.delivery)
    }
    pub async fn wait(mut self) -> Result<Reply, Error> {
        match tokio::time::timeout_at(self.deadline, &mut self.input).await {
            Ok(Ok(value)) => value,
            Ok(Err(_)) => {
                let mut e = Error::local(ErrorKind::Disconnected, "native request result closed");
                e.delivery = self.delivery();
                Err(e)
            }
            Err(_) => {
                // Serialize removal with the actual writer boundary. If bytes
                // may have crossed it, the error must never claim safe replay.
                self.state
                    .inner
                    .lock()
                    .expect("native state")
                    .pending
                    .remove(&self.id);
                let mut e = Error::local(ErrorKind::Timeout, "native request deadline exceeded");
                e.delivery = self.delivery();
                Err(e)
            }
        }
    }
}
impl Drop for PendingRequest {
    fn drop(&mut self) {
        self.state
            .inner
            .lock()
            .expect("native state")
            .pending
            .remove(&self.id);
    }
}
pub struct Subscription {
    pub(crate) id: u64,
    pub(crate) state: Arc<State>,
    pub(crate) sequence: Arc<AtomicU64>,
    pub(crate) input: mpsc::Receiver<Notification>,
    pub(crate) terminal: watch::Receiver<Option<Error>>,
    pub(crate) watch_terminal: bool,
}
#[derive(Clone)]
pub(crate) struct Boundary {
    pub state: std::sync::Weak<State>,
    pub sequence: Arc<AtomicU64>,
}
impl Subscription {
    pub(crate) fn boundary(&self) -> Boundary {
        Boundary {
            state: Arc::downgrade(&self.state),
            sequence: self.sequence.clone(),
        }
    }
    pub fn watermark(&self) -> u64 {
        self.sequence.load(Ordering::Acquire)
    }
    pub fn set_scope(&self, scope: Scope) -> Result<(), Error> {
        let mut inner = self.state.inner.lock().expect("native state");
        let sink = inner
            .subscriptions
            .get_mut(&self.id)
            .ok_or_else(|| Error::local(ErrorKind::Closed, "native subscription closed"))?;
        sink.scope = scope;
        Ok(())
    }
    pub async fn next(&mut self) -> Result<Notification, Error> {
        loop {
            if let Some(error) = self.terminal.borrow().clone() {
                self.input.close();
                while self.input.try_recv().is_ok() {}
                return Err(error);
            }
            tokio::select! { biased;
                changed = self.terminal.changed(), if self.watch_terminal => { if changed.is_err() {self.watch_terminal=false;} },
                value = self.input.recv() => return value.ok_or_else(|| Error::local(ErrorKind::Closed,"native subscription closed")),
            }
        }
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        self.state
            .inner
            .lock()
            .expect("native state")
            .subscriptions
            .remove(&self.id);
    }
}
pub struct ServerRequests {
    pub(crate) input: mpsc::Receiver<ServerRequest>,
}
impl ServerRequests {
    pub async fn next(&mut self) -> Option<ServerRequest> {
        self.input.recv().await
    }
}
pub struct ServerRequest {
    pub(crate) id: Value,
    pub(crate) method: String,
    pub(crate) params: Value,
    pub(crate) key: String,
    pub(crate) token: u64,
    pub(crate) active: Arc<AtomicBool>,
    pub(crate) state: Arc<State>,
    pub(crate) writes: mpsc::Sender<Write>,
    pub(crate) timeout: Duration,
    pub(crate) limit: usize,
}
impl ServerRequest {
    pub fn id(&self) -> &Value {
        &self.id
    }
    pub fn method(&self) -> &str {
        &self.method
    }
    pub fn params(&self) -> &Value {
        &self.params
    }
    pub fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }
    pub async fn respond(self, result: Value) -> Result<(), Error> {
        if !result.is_object() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "native server request response must be an object",
            ));
        }
        io::raw(
            &self.state,
            &self.writes,
            json!({"id":self.id,"result":result}),
            Some((self.key.clone(), self.token)),
            self.timeout,
            self.limit,
        )
        .await
    }
}
impl Drop for ServerRequest {
    fn drop(&mut self) {
        if self.active() {
            io::fallback(
                &self.state,
                &self.writes,
                wire::decline(self.id.clone(), &self.method),
                Some((self.key.clone(), self.token)),
                self.timeout,
                self.limit,
            );
        }
    }
}
