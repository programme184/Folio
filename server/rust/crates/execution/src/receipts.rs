//! Coalesced, host-owned send acceptance. Actions must validate current policy
//! and persist turn_started/turn_queued before starting any provider work.
mod worker;
use agentsdock_chat::receipts::{self as disk, Prepared, Store};
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_providers::operations::Tracker;
use agentsdock_sessions::registry::{Error, Registry, Result};
use agentsdock_storage::private_directory::{Append, Directory};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    future::Future,
    sync::{Arc, Mutex, Weak},
};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard, watch};
type Key = (String, String);
struct Entry {
    fingerprint: String,
    identity: u64,
    result: watch::Receiver<Option<Result<Value>>>,
}
#[derive(Default)]
struct State {
    closed: bool,
    next: u64,
    active: BTreeMap<Key, Entry>,
    gates: BTreeMap<String, Weak<AsyncMutex<()>>>,
    closing: Option<watch::Receiver<Option<Result<()>>>>,
}
struct Shared {
    owner: Arc<ProcessOwnership>,
    registry: Registry,
    tracker: Tracker,
    state: Mutex<State>,
    claim: Mutex<Option<Append>>,
    limit: usize,
}
#[derive(Clone)]
pub struct Receipts {
    shared: Arc<Shared>,
}
pub struct Request {
    result: watch::Receiver<Option<Result<Value>>>,
}
pub struct Acceptance {
    response: Value,
    proof: agentsdock_chat::delivery::Events,
}
impl Acceptance {
    pub fn new(response: Value, proof: agentsdock_chat::delivery::Events) -> Self {
        Self { response, proof }
    }
}
impl Request {
    pub async fn wait(mut self) -> Result<Value> {
        self.result
            .wait_for(Option::is_some)
            .await
            .map_err(|_| error(503, "native send worker stopped; retain this request ID"))?;
        self.result
            .borrow()
            .as_ref()
            .expect("settled receipt")
            .clone()
    }
}
pub struct Shutdown {
    result: watch::Receiver<Option<Result<()>>>,
}
impl Shutdown {
    pub async fn wait(mut self) -> Result<()> {
        self.result
            .wait_for(Option::is_some)
            .await
            .map_err(|_| error(503, "native send shutdown stopped"))?;
        self.result
            .borrow()
            .as_ref()
            .expect("settled receipt shutdown")
            .clone()
    }
}
fn error(status: u16, message: &str) -> Error {
    Error {
        status,
        message: message.into(),
    }
}
fn failure(error: disk::Error) -> Error {
    let status = match error {
        disk::Error::Invalid => 400,
        disk::Error::Conflict | disk::Error::Uncertain => 409,
        disk::Error::Storage => 503,
    };
    Error {
        status,
        message: error.to_string(),
    }
}
impl Receipts {
    pub async fn new(
        owner: Arc<ProcessOwnership>,
        registry: Registry,
        limit: usize,
    ) -> Result<Self> {
        if registry.state_directory() != Some(owner.state_directory())
            || !(1..=1024).contains(&limit)
        {
            return Err(error(400, "invalid native send ownership configuration"));
        }
        let owned = owner.clone();
        let claim = tokio::task::spawn_blocking(move || {
            owned
                .validate()
                .map_err(|_| std::io::Error::other("state ownership changed"))?;
            let root = Directory::open(owned.state_directory(), true)?.child("admin", true)?;
            Append::open(root, "native-turn-receipts-owner.lock")
        })
        .await
        .map_err(|_| error(503, "native send ownership worker stopped"))?
        .map_err(|_| error(503, "native send receipts already owned or unavailable"))?;
        let tracker =
            Tracker::new(limit).map_err(|_| error(400, "invalid native send capacity"))?;
        Ok(Self {
            shared: Arc::new(Shared {
                owner,
                registry,
                tracker,
                state: Mutex::new(State::default()),
                claim: Mutex::new(Some(claim)),
                limit,
            }),
        })
    }
    fn gate_locked(state: &mut State, id: &str, limit: usize) -> Result<Arc<AsyncMutex<()>>> {
        if id.is_empty()
            || id.len() > 256
            || id == "."
            || id == ".."
            || id.contains('/')
            || id.chars().any(char::is_control)
        {
            return Err(error(400, "invalid native send session"));
        }
        if state.closed {
            return Err(error(503, "native send admission is closed"));
        }
        if let Some(gate) = state.gates.get(id).and_then(Weak::upgrade) {
            return Ok(gate);
        }
        state.gates.retain(|_, gate| gate.strong_count() > 0);
        if state.gates.len() >= limit {
            return Err(error(409, "native session lifecycle capacity is full"));
        }
        let gate = Arc::new(AsyncMutex::new(()));
        state.gates.insert(id.into(), Arc::downgrade(&gate));
        Ok(gate)
    }
    /// Other app mutations/deletion use this same gate. Stop/control that wakes
    /// a launch must remain independently routable; never recursively acquire.
    pub async fn lifecycle(&self, id: &str) -> Result<OwnedMutexGuard<()>> {
        let gate = Self::gate_locked(
            &mut self.shared.state.lock().expect("send receipts"),
            id,
            self.shared.limit,
        )?;
        Ok(gate.lock_owned().await)
    }
    /// Fingerprints are server-derived from the complete validated request.
    /// This trusted action port is not a public body parser or route grant.
    pub fn submit<F, Fut>(
        &self,
        session: &str,
        id: &str,
        fingerprint: &str,
        action: F,
    ) -> Result<Request>
    where
        F: FnOnce() -> Fut + Send + 'static,
        Fut: Future<Output = Result<Acceptance>> + Send + 'static,
    {
        if !disk::valid_request_id(id) || !disk::valid_fingerprint(fingerprint) {
            return Err(error(400, "invalid native send request identity"));
        }
        let key = (session.into(), id.into());
        let mut state = self.shared.state.lock().expect("send receipts");
        if state.closed {
            return Err(error(503, "native send admission is closed"));
        }
        if let Some(entry) = state.active.get(&key) {
            if entry.fingerprint != fingerprint {
                return Err(failure(disk::Error::Conflict));
            }
            return Ok(Request {
                result: entry.result.clone(),
            });
        }
        let gate = Self::gate_locked(&mut state, session, self.shared.limit)?;
        let identity = state
            .next
            .checked_add(1)
            .ok_or_else(|| error(503, "native send identity exhausted"))?;
        let (send, result) = watch::channel(None);
        let shared = self.shared.clone();
        let work_key = key.clone();
        let hash = fingerprint.to_owned();
        let task = self
            .shared
            .tracker
            .start(move |_| async move {
                let _gate = gate.lock_owned().await;
                let output = worker::execute(shared.clone(), &work_key, &hash, action).await;
                let mut state = shared.state.lock().expect("send receipts");
                if state
                    .active
                    .get(&work_key)
                    .is_some_and(|entry| entry.identity == identity)
                {
                    state.active.remove(&work_key);
                }
                send.send_replace(Some(output));
                Ok(())
            })
            .map_err(|_| error(409, "native send admission is full or closed"))?;
        drop(task); // No caller owns cancellation; every accepted action joins shutdown.
        state.next = identity;
        state.active.insert(
            key,
            Entry {
                fingerprint: fingerprint.into(),
                identity,
                result: result.clone(),
            },
        );
        Ok(Request { result })
    }
    pub fn start_shutdown(&self) -> Result<Shutdown> {
        let runtime = tokio::runtime::Handle::try_current()
            .map_err(|_| error(503, "native send shutdown needs an active runtime"))?;
        let mut state = self.shared.state.lock().expect("send receipts");
        if let Some(result) = &state.closing {
            return Ok(Shutdown {
                result: result.clone(),
            });
        }
        state.closed = true;
        let (done, result) = watch::channel(None);
        state.closing = Some(result.clone());
        let shared = self.shared.clone();
        runtime.spawn(async move {
            let outcome = shared
                .tracker
                .shutdown()
                .await
                .map_err(|_| error(503, "native send cleanup requires recovery"));
            shared.claim.lock().expect("send claim").take();
            done.send_replace(Some(outcome));
        });
        Ok(Shutdown { result })
    }
    pub async fn shutdown(&self) -> Result<()> {
        self.start_shutdown()?.wait().await
    }
}
