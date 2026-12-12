use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
};
use tokio::sync::{mpsc, oneshot, watch};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    Queued,
    PossiblySent,
    Sent,
}
impl Delivery {
    pub(crate) fn load(value: &AtomicU8) -> Self {
        match value.load(Ordering::Acquire) {
            0 => Self::Queued,
            1 => Self::PossiblySent,
            _ => Self::Sent,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Disconnected,
    Timeout,
    Protocol,
    Rejected,
    Capacity,
    Closed,
    Ownership,
}
#[derive(Clone, Debug)]
pub struct Error {
    pub kind: ErrorKind,
    pub message: &'static str,
    pub delivery: Delivery,
    pub upstream: Option<Value>,
}
impl Error {
    pub(crate) fn local(kind: ErrorKind, message: &'static str) -> Self {
        Self {
            kind,
            message,
            delivery: Delivery::Queued,
            upstream: None,
        }
    }
    pub fn safe_to_retry(&self) -> bool {
        self.delivery == Delivery::Queued || self.kind == ErrorKind::Rejected
    }
    pub fn request_sent(&self) -> bool {
        self.delivery != Delivery::Queued
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.message)
    }
}
impl std::error::Error for Error {}
#[derive(Clone, Default, Debug)]
pub struct Scope {
    pub thread: Option<String>,
    pub turn: Option<String>,
}
impl Scope {
    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(|s| other.thread.as_ref() == Some(s))
            && self
                .turn
                .as_ref()
                .is_none_or(|s| other.turn.as_ref() == Some(s))
    }
}
#[derive(Clone, Debug)]
pub struct Notification {
    pub sequence: u64,
    pub value: Arc<Value>,
}
pub struct Reply {
    pub value: Value,
    pub notification_watermark: Option<u64>,
}
pub(crate) struct Pending {
    pub scope: Scope,
    pub method: String,
    pub delivery: Arc<AtomicU8>,
    pub result: oneshot::Sender<Result<Reply, Error>>,
    pub boundary: Option<Arc<std::sync::atomic::AtomicU64>>,
}
pub(crate) struct Sink {
    pub scope: Scope,
    pub sequence: Arc<std::sync::atomic::AtomicU64>,
    pub output: mpsc::Sender<Notification>,
    pub terminal: watch::Sender<Option<Error>>,
}
pub(crate) struct Inbound {
    pub scope: Scope,
    pub token: u64,
    pub active: Arc<AtomicBool>,
}
#[derive(Default)]
pub(crate) struct Inner {
    pub next_id: u64,
    pub next_subscription: u64,
    pub next_inbound: u64,
    pub pending: BTreeMap<u64, Pending>,
    pub ambiguous: BTreeMap<u64, Scope>,
    pub subscriptions: BTreeMap<u64, Sink>,
    pub inbound: BTreeMap<String, Inbound>,
    pub stderr: VecDeque<String>,
    pub closed: Option<Error>,
}
pub(crate) struct State {
    pub inner: Mutex<Inner>,
    pub activity: watch::Sender<()>,
    pub stop: watch::Sender<bool>,
    pub authentication_submitted: AtomicBool,
    pub account_epoch: std::sync::atomic::AtomicU64,
    pub secrets: Vec<String>,
    pub pending_limit: usize,
    pub subscription_limit: usize,
    pub notification_limit: usize,
    pub observer: Mutex<Option<std::sync::Weak<dyn Observer>>>,
}
/// Native domain observation runs in stdout receive order, outside the pipe
/// state lock and before subscriber dispatch/response watermarks. No async,
/// provider I/O or application callbacks are allowed here.
pub(crate) trait Observer: Send + Sync {
    fn notification(&self, value: &Value) -> bool;
    fn disconnected(&self);
}
impl State {
    fn observer(&self) -> Option<Arc<dyn Observer>> {
        self.observer
            .lock()
            .expect("native observer")
            .as_ref()
            .and_then(std::sync::Weak::upgrade)
    }
    pub fn fail(&self, mut error: Error) {
        let mut state = self.inner.lock().expect("native transport state");
        if state.closed.is_some() {
            return;
        }
        // Generation failure is not evidence that a later, unadmitted request
        // was sent. Each existing request carries its own delivery boundary.
        error.delivery = Delivery::Queued;
        state.closed = Some(error.clone());
        for (_, request) in std::mem::take(&mut state.pending) {
            let mut error = error.clone();
            error.delivery = Delivery::load(&request.delivery);
            let _ = request.result.send(Err(error));
        }
        for (_, sink) in std::mem::take(&mut state.subscriptions) {
            let _ = sink.terminal.send(Some(error.clone()));
        }
        state.ambiguous.clear();
        self.activity_changed();
        for (_, inbound) in std::mem::take(&mut state.inbound) {
            inbound.active.store(false, Ordering::Release);
        }
        self.stop.send_replace(true);
        drop(state);
        if let Some(observer) = self.observer() {
            observer.disconnected();
        }
    }
    pub fn notify(&self, value: Value) {
        // One immutable native event, irrespective of subscriber count.
        let value = Arc::new(value);
        let method = value["method"].as_str().unwrap_or("");
        if matches!(method, "account/login/completed" | "account/updated") {
            self.account_epoch.fetch_add(1, Ordering::Relaxed);
            return;
        }
        if self
            .observer()
            .is_some_and(|observer| !observer.notification(&value))
        {
            return;
        }
        if matches!(
            method,
            "turn/started"
                | "turn/completed"
                | "thread/closed"
                | "thread/status/changed"
                | "thread/goal/updated"
                | "serverRequest/resolved"
        ) {
            self.activity_changed();
        }
        let scope = super::wire::scope(&value);
        let mut inner = self.inner.lock().expect("native transport state");
        if inner.closed.is_some() {
            return;
        }
        if method == "serverRequest/resolved"
            && let Some(key) = super::wire::id_key(&value["params"]["requestId"])
            && let Some(inbound) = inner.inbound.remove(&key)
        {
            inbound.active.store(false, Ordering::Release);
            self.activity_changed();
        }
        inner.subscriptions.retain(|_, sink| {
            if sink.output.is_closed() {
                return false;
            }
            if !sink.scope.matches(&scope) {
                return true;
            }
            let sequence = sink.sequence.fetch_add(1, Ordering::AcqRel) + 1;
            if sink
                .output
                .try_send(Notification {
                    sequence,
                    value: value.clone(),
                })
                .is_err()
            {
                let mut error = Error::local(
                    ErrorKind::Capacity,
                    "native notification backlog exceeded its safety limit",
                );
                error.delivery = Delivery::Sent;
                let _ = sink.terminal.send(Some(error));
                return false;
            }
            // The completed notification itself remains observable before EOF.
            !(method == "turn/completed" && sink.scope.turn.is_some()
                || method == "thread/closed" && sink.scope.thread.is_some())
        });
    }
}
