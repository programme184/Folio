//! Secret-free work evidence. A vanished waiter does not prove that an already
//! delivered native request stopped; retain its scope until a response.
use super::{
    Client,
    state::{Delivery, Scope, State},
};
use tokio::sync::watch;
#[derive(Clone, Debug)]
pub struct Workload {
    pub closed: bool,
    pub requests: Vec<Scope>,
    pub server_requests: Vec<Scope>,
    pub ambiguous: Vec<Scope>,
}
impl Client {
    pub fn workload(&self) -> Workload {
        let state = self.state();
        let inner = state.inner.lock().expect("native state");
        Workload {
            closed: inner.closed.is_some() || *state.stop.borrow(),
            requests: inner.pending.values().map(|p| p.scope.clone()).collect(),
            server_requests: inner.inbound.values().map(|p| p.scope.clone()).collect(),
            ambiguous: inner.ambiguous.values().cloned().collect(),
        }
    }
    pub fn activity_changes(&self) -> watch::Receiver<()> {
        self.state().activity.subscribe()
    }
}
impl State {
    pub(crate) fn activity_changed(&self) {
        self.activity.send_replace(());
    }
    pub(crate) fn abandon_request(&self, id: u64) {
        let mut inner = self.inner.lock().expect("native state");
        if let Some(pending) = inner.pending.remove(&id) {
            if Delivery::load(&pending.delivery) != Delivery::Queued && inner.closed.is_none() {
                inner.ambiguous.insert(id, pending.scope);
            }
            self.activity_changed();
        }
    }
}
