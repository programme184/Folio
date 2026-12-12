use super::super::{
    Delivery, Scope, Subscription,
    handles::Boundary,
    state::{Observer, State},
    wire,
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, Weak, atomic::AtomicU8},
};
pub struct Entry {
    pub thread: String,
    pub current: String,
    pub initial: String,
    pub completed: bool,
    pub closed: bool,
    pub retained: bool,
    pub completed_ids: BTreeSet<String>,
    pub subscription: u64,
    pub stream: Arc<tokio::sync::Mutex<Subscription>>,
    pub delivery: Arc<AtomicU8>,
    pub boundary: Boundary,
    pub handle: Weak<super::turns::Handle>,
    pub lease: u64,
}
/// A fork captures one epoch, without copying the known-thread index on later
/// insertions. Identity tombstones last until this generation fully retires.
#[derive(Default)]
pub struct Known {
    ids: BTreeMap<String, u64>,
    epoch: u64,
}
impl Known {
    pub fn insert(&mut self, id: String) {
        if !self.ids.contains_key(&id) {
            self.epoch = self.epoch.saturating_add(1);
            self.ids.insert(id, self.epoch);
        }
    }
    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains_key(id)
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn before(&self, id: &str, epoch: u64) -> bool {
        self.ids.get(id).is_some_and(|seen| *seen <= epoch)
    }
}
#[derive(Default)]
pub struct StateData {
    pub closed: bool,
    pub loaded: BTreeSet<String>,
    pub load_epochs: BTreeMap<String, Arc<()>>,
    pub known: Known,
    pub claims: BTreeSet<String>,
    pub fork_watches: BTreeMap<String, Arc<super::forks::Observation>>,
    pub names: BTreeMap<String, String>,
    pub name_order: VecDeque<String>,
    pub next_owner: u64,
    pub active: BTreeMap<String, u64>,
    pub native_busy: BTreeMap<String, Option<String>>,
    pub native_parents: BTreeMap<String, String>,
    pub native_goals: BTreeSet<String>,
    pub turns: BTreeMap<u64, Entry>,
}
impl StateData {
    pub fn cache_name(&mut self, thread: &Value) {
        let Some(id) = thread["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.chars().count() <= 512)
        else {
            return;
        };
        let Some(name) = thread["name"]
            .as_str()
            .filter(|s| !s.trim().is_empty() && s.chars().count() <= 4096)
        else {
            return;
        };
        self.name_order.retain(|old| old != id);
        self.name_order.push_back(id.into());
        self.names.insert(id.into(), name.into());
        while self.name_order.len() > 1024 {
            if let Some(id) = self.name_order.pop_front() {
                self.names.remove(&id);
            }
        }
    }
}
pub struct Owned {
    pub state: Mutex<StateData>,
    pub transport: Weak<State>,
}
impl Owned {
    pub fn new(transport: &Arc<State>) -> Self {
        Self {
            state: Mutex::new(StateData::default()),
            transport: Arc::downgrade(transport),
        }
    }
    pub fn scope(&self, id: u64, scope: Scope) {
        if let Some(transport) = self.transport.upgrade()
            && let Some(sink) = transport
                .inner
                .lock()
                .expect("native state")
                .subscriptions
                .get_mut(&id)
        {
            sink.scope = scope;
        }
    }
    pub fn close_subscription(&self, id: u64) {
        if let Some(transport) = self.transport.upgrade() {
            transport
                .inner
                .lock()
                .expect("native state")
                .subscriptions
                .remove(&id);
        }
    }
    pub fn release(&self, token: u64, only_idle: bool, lease: Option<u64>) {
        let mut state = self.state.lock().expect("native ownership");
        let Some(entry) = state.turns.get(&token) else {
            return;
        };
        if lease.is_some_and(|lease| lease != entry.lease) {
            return;
        }
        if only_idle
            && !entry.closed
            && (entry.retained || !entry.completed)
            && Delivery::load(&entry.delivery) != Delivery::Queued
        {
            return;
        }
        let entry = state.turns.remove(&token).expect("checked owner");
        if state.active.get(&entry.thread) == Some(&token) {
            state.active.remove(&entry.thread);
        }
        self.close_subscription(entry.subscription);
    }
}
impl Observer for Owned {
    fn notification(&self, value: &Value) -> bool {
        let method = value["method"].as_str().unwrap_or("");
        let scope = wire::scope(value);
        let thread = scope.thread.as_deref().unwrap_or("");
        let turn = scope.turn.as_deref().unwrap_or("");
        let mut state = self.state.lock().expect("native ownership");
        if state.closed {
            return false;
        }
        if let Some(parent) =
            value["params"]["thread"]["source"]["subAgent"]["thread_spawn"]["parent_thread_id"]
                .as_str()
                .filter(|p| !p.is_empty())
            && !thread.is_empty()
        {
            state.native_parents.insert(thread.into(), parent.into());
        }
        if method == "thread/goal/updated" && !thread.is_empty() {
            if value["params"]["goal"]["status"] == "active" {
                state.native_goals.insert(thread.into());
            } else if value["params"]["goal"].is_null()
                || value["params"]["goal"]["status"].as_str().is_some_and(|s| {
                    [
                        "paused",
                        "blocked",
                        "usageLimited",
                        "budgetLimited",
                        "complete",
                    ]
                    .contains(&s)
                })
            {
                state.native_goals.remove(thread);
            }
        }
        match method {
            "turn/started" if !thread.is_empty() && !turn.is_empty() => {
                state.native_busy.insert(thread.into(), Some(turn.into()));
            }
            "turn/completed" if !thread.is_empty() && !turn.is_empty() => {
                if state
                    .native_busy
                    .get(thread)
                    .is_some_and(|current| current.as_deref() == Some(turn))
                {
                    state.native_busy.remove(thread);
                }
            }
            "thread/status/changed" if !thread.is_empty() => {
                match value["params"]["status"]["type"].as_str() {
                    Some("active") => {
                        state.native_busy.entry(thread.into()).or_insert(None);
                    }
                    Some("idle" | "notLoaded") => {
                        state.native_busy.remove(thread);
                    }
                    _ => {}
                }
            }
            "thread/closed" => {
                state.native_busy.remove(thread);
            }
            _ => {}
        }
        match method {
            "thread/name/updated" => {
                state.names.remove(thread);
                state.cache_name(
                    &serde_json::json!({"id":thread,"name":value["params"]["threadName"]}),
                );
            }
            "thread/started" => {
                if let Some(source) = value["params"]["thread"]["forkedFromId"].as_str()
                    && let Some(watch) = state.fork_watches.get(source)
                {
                    watch.observe(&value["params"]["thread"], &state.known);
                }
                state.cache_name(&value["params"]["thread"]);
                if !thread.is_empty() {
                    state.loaded.insert(thread.into());
                    state.load_epochs.insert(thread.into(), Arc::new(()));
                }
            }
            "thread/closed" => {
                state.loaded.remove(thread);
                if let Some(token) = state.active.remove(thread)
                    && let Some(entry) = state.turns.get_mut(&token)
                {
                    entry.closed = true;
                }
            }
            _ => (),
        }
        let mut finished_orphan = None;
        if let Some(token) = state.active.get(thread).copied()
            && let Some(entry) = state.turns.get_mut(&token)
        {
            if method == "turn/started" && entry.completed_ids.contains(turn) {
                return false;
            }
            if !turn.is_empty() && (entry.current.is_empty() || method == "turn/started") {
                if entry.initial.is_empty() {
                    entry.initial = turn.into();
                }
                entry.current = turn.into();
                if method == "turn/started" {
                    entry.completed = false;
                }
                if !entry.retained {
                    self.scope(
                        entry.subscription,
                        Scope {
                            thread: Some(thread.into()),
                            turn: Some(turn.into()),
                        },
                    );
                }
            }
            if method == "turn/completed"
                && (turn.is_empty() || entry.current.is_empty() || entry.current == turn)
            {
                entry.completed = true;
                if !turn.is_empty() {
                    entry.completed_ids.insert(turn.into());
                }
                if !entry.retained {
                    if entry.handle.strong_count() == 0 {
                        finished_orphan = Some(token);
                    }
                    state.active.remove(thread);
                }
            }
        }
        if let Some(token) = finished_orphan {
            state.turns.remove(&token);
        }
        if method == "thread/started" && !thread.is_empty() {
            state.known.insert(thread.into());
        }
        true
    }
    fn disconnected(&self) {
        let mut state = self.state.lock().expect("native ownership");
        state.closed = true;
        state.loaded.clear();
        state.load_epochs.clear();
        // Negative identity/claim evidence must outlive a disconnected process
        // while its fork workers decide which history they may retire.
        for watch in state.fork_watches.values() {
            watch.changed.notify_waiters();
        }
        state.names.clear();
        state.name_order.clear();
        state.active.clear();
        for entry in state.turns.values_mut() {
            entry.closed = true;
        }
    }
}
