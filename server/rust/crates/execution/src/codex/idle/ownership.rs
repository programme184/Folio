//! Durable roots override observed child edges. Ambiguous aliases never grant
//! a single-chat handoff authority over a different committed chat.
use super::*;
pub(super) struct Ownership {
    owners: BTreeMap<String, BTreeSet<String>>,
}
impl Ownership {
    pub fn new(
        snapshot: &agentsdock_sessions::registry::Snapshot,
        backend: &str,
        runtime: &Runtime,
    ) -> Self {
        let mut owners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for (id, row) in snapshot.records.iter() {
            for thread in agentsdock_sessions::references::codex_ids(row, backend) {
                if agentsdock_sessions::references::committed_codex(row, &thread, backend) {
                    owners.entry(thread).or_default().insert(id.clone());
                }
            }
        }
        let mut edges = runtime.local_activity().parents;
        loop {
            let ready = edges
                .iter()
                .filter(|(_, parent)| owners.contains_key(*parent))
                .map(|(child, parent)| (child.clone(), parent.clone()))
                .collect::<Vec<_>>();
            if ready.is_empty() {
                break;
            }
            for (child, parent) in ready {
                edges.remove(&child);
                if !owners.contains_key(&child) {
                    owners.insert(child, owners[&parent].clone());
                }
            }
        }
        Self { owners }
    }
    pub fn relevant(&self, thread: Option<&str>, id: &str) -> bool {
        thread
            .and_then(|thread| self.owners.get(thread))
            .is_none_or(|owners| owners.contains(id))
    }
    pub fn owns(&self, thread: &str, id: &str) -> bool {
        self.owners
            .get(thread)
            .is_some_and(|owners| owners.contains(id))
    }
    pub fn ambiguous(&self, thread: &str, id: &str) -> bool {
        self.owners
            .get(thread)
            .is_some_and(|owners| owners.contains(id) && owners.len() != 1)
    }
    pub fn blocker(&self, runtime: &Runtime, id: &str) -> Option<&'static str> {
        let work = runtime.client().workload();
        if work.closed {
            return Some("generation_closed");
        }
        if work
            .requests
            .iter()
            .chain(work.server_requests.iter())
            .chain(work.ambiguous.iter())
            .any(|scope| self.relevant(scope.thread.as_deref(), id))
        {
            return Some("runtime_borrowers");
        }
        let local = runtime.local_activity();
        if local
            .active
            .iter()
            .any(|thread| self.relevant(Some(thread), id))
        {
            return Some("native_thread_in_use");
        }
        if local
            .active_goals
            .iter()
            .any(|thread| self.relevant(Some(thread), id))
        {
            return Some("native_goal_active");
        }
        None
    }
}
