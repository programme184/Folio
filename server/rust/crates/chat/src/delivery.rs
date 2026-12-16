//! Bounded native journal ownership across lost HTTP waiters. No idle disk
//! worker or scan: each accepted batch moves the writer through one blocking
//! task, then publishes its durable receipt in sequence order.
use crate::{
    sequence::Sequence,
    writer::{Writer, check_batch},
};
use agentsdock_lifecycle::ProcessOwnership;
use serde_json::Value;
use std::sync::{Arc, Mutex, Weak};
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::{broadcast, mpsc, oneshot, watch};
mod budget;
mod waiting;
mod worker;
pub use budget::{Budget, Publication};

pub type Events = Arc<Publication>;
pub type Observer = Arc<dyn Fn(&Value) + Send + Sync>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidBatch,
    Full,
    Closed,
    Storage,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidBatch => "invalid or oversized native event batch",
            Self::Full => "native event journal admission is full",
            Self::Closed => "native event journal is closed",
            Self::Storage => "native event journal requires recovery",
        })
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;
struct Batch {
    events: Vec<Value>,
    reply: oneshot::Sender<Result<Events>>,
    credit: OwnedSemaphorePermit,
}
struct Admission {
    sender: Option<mpsc::Sender<Batch>>,
    events: Option<broadcast::Sender<Events>>,
}
struct Shared {
    admission: Mutex<Admission>,
    tip: watch::Receiver<Sequence>,
    done: watch::Receiver<Option<Result<()>>>,
    stopping: watch::Sender<bool>,
    budget: Budget,
    observer: Mutex<Option<Observer>>,
}
impl Shared {
    fn fence(&self) {
        let mut admission = self.admission.lock().expect("journal admission");
        self.stopping.send_replace(true);
        admission.sender.take();
        admission.events.take();
    }
}
#[derive(Clone)]
pub struct Journal {
    shared: Arc<Shared>,
}
pub struct Receipt {
    result: oneshot::Receiver<Result<Events>>,
}
impl Receipt {
    pub async fn wait(self) -> Result<Events> {
        self.result.await.map_err(|_| Error::Storage)?
    }
}
impl Journal {
    /// Host owns opening/recovery through shutdown. Cancellation retains the
    /// state lease in the in-progress blocking task until it finishes.
    pub async fn open(ownership: Arc<ProcessOwnership>, id: String) -> Result<Self> {
        Self::open_with_budget(ownership, id, Budget::process()).await
    }
    /// All journals in one host share this budget, including publications held
    /// by slow receivers after their original journal closes.
    pub async fn open_with_budget(
        ownership: Arc<ProcessOwnership>,
        id: String,
        budget: Budget,
    ) -> Result<Self> {
        Self::open_scanned(ownership, id, budget, (), |_, _| {})
            .await
            .map(|(journal, ())| journal)
    }

    /// Fold verified events while opening the exclusive writer. The returned
    /// journal still owns the exact inspected file. Discard the fold on error.
    pub async fn open_inspected<S: Send + 'static>(
        ownership: Arc<ProcessOwnership>,
        id: String,
        initial: S,
        observe: fn(&mut S, &Value),
    ) -> Result<(Self, S)> {
        Self::open_scanned(ownership, id, Budget::process(), initial, observe).await
    }

    async fn open_scanned<S: Send + 'static>(
        ownership: Arc<ProcessOwnership>,
        id: String,
        budget: Budget,
        mut state: S,
        observe: fn(&mut S, &Value),
    ) -> Result<(Self, S)> {
        let slot = budget
            .writers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error::Full)?;
        let (writer, slot, state) = tokio::task::spawn_blocking(move || {
            let writer =
                Writer::open_inspected(ownership, &id, |event| observe(&mut state, event))?;
            Ok::<_, std::io::Error>((writer, slot, state))
        })
        .await
        .map_err(|_| Error::Storage)?
        .map_err(|_| Error::Storage)?;
        let (sender, receiver) = mpsc::channel(8);
        let (events, _) = broadcast::channel(32);
        let (tip, cursor) = watch::channel(writer.sequence().clone());
        let (done, completion) = watch::channel(None);
        let (stopping, stopped) = watch::channel(false);
        let shared = Arc::new(Shared {
            admission: Mutex::new(Admission {
                sender: Some(sender),
                events: Some(events.clone()),
            }),
            tip: cursor,
            done: completion,
            stopping,
            budget,
            observer: Mutex::new(None),
        });
        tokio::spawn(worker::run(worker::Worker {
            writer,
            input: receiver,
            shared: Arc::downgrade(&shared),
            events,
            tip,
            done,
            slot,
            stopping: stopped,
        }));
        Ok((Self { shared }, state))
    }
    /// Install the service's live delivery observer before admitting a batch.
    /// The observer sees committed rows only and must not perform blocking I/O.
    pub fn observe_commits(&self, observer: Observer) {
        *self.shared.observer.lock().expect("journal observer") = Some(observer);
    }
    /// Acceptance transfers ownership to the journal. Dropping the receipt
    /// never cancels/replays a write or suppresses its durable broadcast.
    pub fn append(&self, events: Vec<Value>) -> Result<Receipt> {
        let charge = self.charge(&events)?;
        let credit = self
            .shared
            .budget
            .bytes
            .clone()
            .try_acquire_many_owned(charge as u32)
            .map_err(|_| Error::Full)?;
        let admission = self.shared.admission.lock().expect("journal admission");
        let sender = admission.sender.as_ref().ok_or(Error::Closed)?;
        let (reply, result) = oneshot::channel();
        sender
            .try_send(Batch {
                events,
                reply,
                credit,
            })
            .map_err(|e| match e {
                mpsc::error::TrySendError::Full(_) => Error::Full,
                mpsc::error::TrySendError::Closed(_) => Error::Closed,
            })?;
        Ok(Receipt { result })
    }
    fn charge(&self, events: &[Value]) -> Result<usize> {
        if *self.shared.stopping.borrow() {
            return Err(Error::Closed);
        }
        let charge = check_batch(events).map_err(|_| Error::InvalidBatch)?;
        if charge > self.shared.budget.capacity {
            return Err(Error::InvalidBatch);
        }
        Ok(charge)
    }
    /// Subscribe before capturing a history boundary. Lag is an error; the
    /// application must reconnect/catch up instead of silently dropping text.
    pub fn subscribe(&self) -> Result<broadcast::Receiver<Events>> {
        Ok(self
            .shared
            .admission
            .lock()
            .expect("journal admission")
            .events
            .as_ref()
            .ok_or(Error::Closed)?
            .subscribe())
    }
    pub fn tip(&self) -> Sequence {
        self.shared.tip.borrow().clone()
    }
    /// Fence every clone synchronously before joining all accepted batches.
    /// A lost shutdown waiter cannot cancel the drain or release the writer.
    pub async fn close(&self) -> Result<()> {
        self.shared.fence();
        let mut done = self.shared.done.clone();
        done.wait_for(Option::is_some)
            .await
            .map_err(|_| Error::Storage)?;
        done.borrow().as_ref().copied().expect("journal closed")
    }
}
