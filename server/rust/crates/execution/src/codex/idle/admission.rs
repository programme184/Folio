//! Per-generation borrower leases, including the choose-manager-before-RPC gap.
//! An idle reservation excludes new same-chat and unknown-scope work, while
//! unrelated chats keep using the same immutable native generation.
use super::*;
use std::sync::Mutex;
use tokio::sync::watch;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BorrowKind {
    Turn,
    Maintenance,
    Approval,
    SideChat,
    Subagent,
    Request,
    Callback,
    Pinned,
    Interactive,
}
impl BorrowKind {
    fn reason(self) -> &'static str {
        match self {
            Self::Turn => "active_turn",
            Self::Maintenance => "maintenance",
            Self::Approval => "approval",
            Self::SideChat => "side_chat",
            Self::Subagent => "subagents",
            Self::Callback => "callback",
            Self::Pinned | Self::Interactive => "native_thread_in_use",
            Self::Request => "runtime_request",
        }
    }
}
struct Work {
    session: Option<String>,
    kind: BorrowKind,
}
#[derive(Default)]
struct State {
    next: u64,
    closed: bool,
    work: BTreeMap<u64, Work>,
    reserved: BTreeSet<String>,
    released: BTreeSet<String>,
}
struct Shared {
    state: Mutex<State>,
    limit: usize,
    changed: watch::Sender<()>,
}
#[derive(Clone)]
pub struct Admission {
    shared: Arc<Shared>,
}
pub struct Borrower {
    shared: Arc<Shared>,
    token: u64,
}
pub(super) struct Reservation {
    shared: Arc<Shared>,
    session: String,
}
impl Admission {
    pub(crate) fn released(&self, id: &str) -> bool {
        self.shared
            .state
            .lock()
            .expect("native admission")
            .released
            .contains(id)
    }
    pub(crate) fn retry_stamp(&self, id: &str) -> Value {
        let state = self.shared.state.lock().expect("native admission");
        let work = state
            .work
            .iter()
            .filter(|(_, work)| work.session.as_deref().is_none_or(|owner| owner == id))
            .map(|(token, work)| json!([token, work.kind.reason()]))
            .collect::<Vec<_>>();
        // Also observe an entire host control lease that started and settled
        // between two coalesced wakeups. Native metadata does not borrow here.
        json!([state.closed, state.next, work])
    }
    pub(crate) fn close_if_unused(&self) -> bool {
        let mut state = self.shared.state.lock().expect("native admission");
        if !state.work.is_empty() || !state.reserved.is_empty() {
            return false;
        }
        state.closed = true;
        self.shared.changed.send_replace(());
        true
    }
    pub fn new(limit: usize) -> Result<Self> {
        if limit == 0 || limit > 4096 {
            return Err(error(400, "invalid native borrower limit"));
        }
        Ok(Self {
            shared: Arc::new(Shared {
                state: Mutex::new(State::default()),
                limit,
                changed: watch::channel(()).0,
            }),
        })
    }
    pub(super) fn authorizes(&self, caller: &Borrower) -> bool {
        if !Arc::ptr_eq(&self.shared, &caller.shared) {
            return false;
        }
        let state = self.shared.state.lock().expect("native admission");
        if state.closed {
            return false;
        }
        state.work.get(&caller.token).is_some_and(|work| {
            work.session
                .as_deref()
                .map_or(state.reserved.is_empty(), |id| {
                    !state.reserved.contains(id) && !state.released.contains(id)
                })
        })
    }
    pub fn changes(&self) -> watch::Receiver<()> {
        self.shared.changed.subscribe()
    }
    pub fn borrow(&self, session: Option<&str>, kind: BorrowKind) -> Result<Borrower> {
        if session.is_some_and(|id| id.is_empty() || id.len() > 512) {
            return Err(error(400, "invalid native borrower scope"));
        }
        let mut state = self.shared.state.lock().expect("native admission");
        if state.closed
            || state.work.len() >= self.shared.limit
            || session.is_some_and(|id| state.released.contains(id))
            || session.map_or(!state.reserved.is_empty(), |id| state.reserved.contains(id))
        {
            return Err(error(409, "native generation admission is busy or closed"));
        }
        state.next = state
            .next
            .checked_add(1)
            .ok_or_else(|| error(503, "native borrower identity exhausted"))?;
        let token = state.next;
        state.work.insert(
            token,
            Work {
                session: session.map(str::to_owned),
                kind,
            },
        );
        self.shared.changed.send_replace(());
        Ok(Borrower {
            shared: self.shared.clone(),
            token,
        })
    }
    pub(super) fn reserve(
        &self,
        session: &str,
        caller: Option<&Borrower>,
    ) -> std::result::Result<Reservation, &'static str> {
        let mut state = self.shared.state.lock().expect("native admission");
        if state.closed {
            return Err("generation_closed");
        }
        if state.released.contains(session) {
            return Err("generation_released");
        }
        if state.reserved.contains(session) {
            return Err("handoff_in_progress");
        }
        let ignored = caller
            .filter(|caller| Arc::ptr_eq(&caller.shared, &self.shared))
            .map(|caller| caller.token);
        let blocked = state
            .work
            .iter()
            .filter(|(token, work)| {
                work.session.as_deref().is_none_or(|owner| owner == session)
                    && !(Some(**token) == ignored
                        && work.session.as_deref() == Some(session)
                        && work.kind == BorrowKind::Request)
            })
            .map(|(_, work)| work.kind)
            .min_by_key(|kind| match kind {
                BorrowKind::Turn => 0,
                BorrowKind::Maintenance => 1,
                BorrowKind::Approval => 2,
                BorrowKind::SideChat => 3,
                BorrowKind::Subagent => 4,
                BorrowKind::Request => 5,
                BorrowKind::Callback => 6,
                BorrowKind::Pinned | BorrowKind::Interactive => 7,
            });
        if let Some(kind) = blocked {
            return Err(kind.reason());
        }
        state.reserved.insert(session.to_owned());
        Ok(Reservation {
            shared: self.shared.clone(),
            session: session.to_owned(),
        })
    }
    pub fn close_admission(&self) {
        self.shared.state.lock().expect("native admission").closed = true;
        self.shared.changed.send_replace(());
    }
}
impl Drop for Borrower {
    fn drop(&mut self) {
        self.shared
            .state
            .lock()
            .expect("native admission")
            .work
            .remove(&self.token);
        self.shared.changed.send_replace(());
    }
}
impl Drop for Reservation {
    fn drop(&mut self) {
        self.shared
            .state
            .lock()
            .expect("native admission")
            .reserved
            .remove(&self.session);
        self.shared.changed.send_replace(());
    }
}

impl Reservation {
    pub fn detach(&self) {
        self.shared
            .state
            .lock()
            .expect("native admission")
            .released
            .insert(self.session.clone());
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reservation_fences_ignored_caller_and_successor_generation_reuse() {
        let admission = Admission::new(8).unwrap();
        let caller = admission.borrow(Some("chat"), BorrowKind::Request).unwrap();
        let other = admission
            .borrow(Some("other"), BorrowKind::Request)
            .unwrap();
        let foreign = Admission::new(8)
            .unwrap()
            .borrow(Some("chat"), BorrowKind::Request)
            .unwrap();
        assert!(admission.reserve("chat", Some(&foreign)).is_err());
        let reservation = admission.reserve("chat", Some(&caller)).unwrap();
        assert!(!admission.authorizes(&caller));
        assert!(admission.authorizes(&other));
        assert!(admission.borrow(None, BorrowKind::Request).is_err());
        reservation.detach();
        drop(reservation);
        assert!(!admission.authorizes(&caller));
        assert!(admission.borrow(Some("chat"), BorrowKind::Request).is_err());
        assert!(admission.borrow(Some("other"), BorrowKind::Request).is_ok());
    }
    #[test]
    fn settled_borrower_notifies_without_timer_and_reasons_keep_priority() {
        let admission = Admission::new(8).unwrap();
        let mut changes = admission.changes();
        let callback = admission
            .borrow(Some("chat"), BorrowKind::Callback)
            .unwrap();
        let turn = admission.borrow(Some("chat"), BorrowKind::Turn).unwrap();
        assert!(matches!(
            admission.reserve("chat", None),
            Err("active_turn")
        ));
        changes.borrow_and_update();
        drop(turn);
        assert!(changes.has_changed().unwrap());
        assert!(matches!(admission.reserve("chat", None), Err("callback")));
        drop(callback);
        assert!(admission.reserve("chat", None).is_ok());
    }
}
