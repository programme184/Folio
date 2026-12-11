use super::{
    Command, Config, Error, Message, Receipt, Records, Reply, Result, SaveMode, Snapshot,
    disk::Sink,
};
use serde_json::Value;
use std::sync::Arc;
use tokio::{sync::mpsc, task::JoinHandle, time::Instant};
const MAX_WAITERS: usize = 256;
struct Waiter {
    reply: Reply,
    receipt: Receipt,
}
struct Pending {
    first: Instant,
    last: Instant,
    durable: bool,
    force: bool,
    waiters: Vec<Waiter>,
}
impl Pending {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            first: now,
            last: now,
            durable: false,
            force: false,
            waiters: vec![],
        }
    }
    fn mark(&mut self, mode: SaveMode, waiter: Option<Waiter>) {
        self.last = Instant::now();
        self.durable |= matches!(mode, SaveMode::Durable);
        self.force |= !matches!(mode, SaveMode::Deferred);
        if let Some(waiter) = waiter {
            self.waiters.push(waiter);
        }
    }
    fn deadline(&self, config: Config) -> Instant {
        if self.force {
            Instant::now()
        } else {
            (self.last + config.debounce).min(self.first + config.max_latency)
        }
    }
}
struct Flight {
    task: JoinHandle<Result<()>>,
    revision: u64,
    durable: bool,
    waiters: Vec<Waiter>,
}
async fn completion(flight: &mut Option<Flight>) -> Result<()> {
    match flight {
        Some(flight) => (&mut flight.task)
            .await
            .map_err(|e| Error::storage(format!("session writer failed: {e}")))?,
        None => std::future::pending().await,
    }
}
async fn deadline(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
fn mutate(
    records: &mut Arc<Records>,
    revision: &mut u64,
    command: Command,
    expected: Option<u64>,
) -> Result<Receipt> {
    if expected.is_some_and(|expected| expected != *revision) {
        return Err(Error {
            status: 409,
            message: "session registry changed; retry the operation".into(),
        });
    }
    let next = revision
        .checked_add(1)
        .ok_or_else(|| Error::storage("session revision exhausted"))?;
    // Commands preflight all targets before logical mutation. Copy only when
    // an outstanding reader/write snapshot actually shares this map; records
    // separately share their large payloads across map generations.
    let value = command.apply(Arc::make_mut(records))?;
    *revision = next;
    Ok(Receipt {
        revision: next,
        value,
    })
}
pub(super) async fn run(
    records: Records,
    sink: Arc<dyn Sink>,
    config: Config,
    mut input: mpsc::Receiver<Message>,
) {
    let mut records = Arc::new(records);
    let mut revision = 0;
    let mut persisted = 0;
    let mut durable_revision = 0;
    let mut writes = 0;
    let mut last_error: Option<Error> = None;
    let mut pending: Option<Pending> = None;
    let mut flight: Option<Flight> = None;
    let mut closing = false;
    let mut input_closed = false;
    let mut shutdown: Option<Reply> = None;
    loop {
        if closing && pending.is_none() && flight.is_none() {
            if let Some(reply) = shutdown.take() {
                let _ = reply.send(match last_error {
                    Some(error) => Err(error),
                    None => Ok(Receipt {
                        revision: persisted,
                        value: Value::Null,
                    }),
                });
            }
            break;
        }
        let at = if flight.is_none() {
            pending.as_ref().map(|pending| pending.deadline(config))
        } else {
            None
        };
        tokio::select! {
            biased;
            outcome = completion(&mut flight) => {
                let finished = flight.take().expect("completion has a flight");
                match &outcome {
                    Ok(()) => {
                        persisted = persisted.max(finished.revision);
                        if finished.durable { durable_revision = durable_revision.max(finished.revision); }
                        writes += 1;
                        last_error = None;
                    }
                    Err(error) => last_error = Some(error.clone()),
                }
                for waiter in finished.waiters { let _ = waiter.reply.send(outcome.clone().map(|()| waiter.receipt)); }
            }
            () = deadline(at) => {
                let batch = pending.take().expect("deadline has a pending batch");
                let snapshot = records.clone();
                let sink = sink.clone();
                let durable = batch.durable;
                flight = Some(Flight { task: tokio::task::spawn_blocking(move || sink.publish(&snapshot, durable)), revision, durable, waiters: batch.waiters });
            }
            request = input.recv(), if !input_closed => {
                let Some(request) = request else {
                    input_closed = true;
                    closing = true;
                    if let Some(batch) = &mut pending { batch.force = true; }
                    continue;
                };
                match request {
                    Message::Snapshot(reply) => {
                        let _ = reply.send(Snapshot { records: records.clone(), revision, persisted_revision: persisted, durable_revision, writes, last_write_failed: last_error.is_some() });
                    }
                    Message::Apply { command, expected, mode, reply } => {
                        if closing { let _ = reply.send(Err(Error::closed())); continue; }
                        if !matches!(mode, SaveMode::Deferred) && pending.as_ref().is_some_and(|p| p.waiters.len() >= MAX_WAITERS) {
                            let _ = reply.send(Err(Error { status: 503, message: "session persistence admission is busy".into() })); continue;
                        }
                        match sink.validate().and_then(|()| mutate(&mut records, &mut revision, command, expected)) {
                            Err(error) => { let _ = reply.send(Err(error)); }
                            Ok(receipt) => {
                                let batch = pending.get_or_insert_with(Pending::new);
                                if matches!(mode, SaveMode::Deferred) {
                                    batch.mark(mode, None);
                                    let _ = reply.send(Ok(receipt));
                                } else { batch.mark(mode, Some(Waiter { reply, receipt })); }
                            }
                        }
                    }
                    Message::Flush { durable, reply } => {
                        if closing { let _ = reply.send(Err(Error::closed())); continue; }
                        let batch = pending.get_or_insert_with(Pending::new);
                        if batch.waiters.len() >= MAX_WAITERS { let _ = reply.send(Err(Error { status: 503, message: "session persistence admission is busy".into() })); continue; }
                        batch.mark(if durable { SaveMode::Durable } else { SaveMode::Flush }, Some(Waiter { reply, receipt: Receipt { revision, value: Value::Null } }));
                    }
                    Message::Shutdown(reply) => {
                        if closing { let _ = reply.send(Err(Error::closed())); continue; }
                        closing = true;
                        shutdown = Some(reply);
                        if let Some(batch) = &mut pending { batch.force = true; }
                    }
                }
            }
        }
    }
}
