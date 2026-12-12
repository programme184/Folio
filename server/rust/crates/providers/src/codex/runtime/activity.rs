//! Receive-order activity includes autonomous native goals/subagents, even when
//! there is no AgentsDock Turn handle. Activity alone never proves ownership.
use super::Runtime;
use std::collections::{BTreeMap, BTreeSet};
#[derive(Clone, Debug)]
pub struct LocalActivity {
    pub loaded: BTreeSet<String>,
    pub active: BTreeSet<String>,
    pub parents: BTreeMap<String, String>,
    pub active_goals: BTreeSet<String>,
}
impl Runtime {
    pub fn local_activity(&self) -> LocalActivity {
        let state = self.inner.owned.state.lock().expect("native ownership");
        let mut active = state.native_busy.keys().cloned().collect::<BTreeSet<_>>();
        for (thread, token) in &state.active {
            if state
                .turns
                .get(token)
                .is_some_and(|turn| !turn.completed && !turn.closed)
            {
                active.insert(thread.clone());
            }
        }
        LocalActivity {
            loaded: state.loaded.clone(),
            active,
            parents: state.native_parents.clone(),
            active_goals: state.native_goals.clone(),
        }
    }
}
