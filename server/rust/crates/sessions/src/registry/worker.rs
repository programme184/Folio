use super::{
    Command, CommittedStep, CommittedWorkflow, Config, Error, Message, Receipt, Records, Reply,
    Result, SaveMode, Snapshot, disk::Sink, journal::Outcome,
};
use serde_json::Value;
use std::{collections::VecDeque, sync::Arc};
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
enum Work {
    Effect(Result<CommittedStep>),
    Cleanup(Result<Value>),
    Snapshot(Result<()>),
    Transaction(Outcome),
    Recovery(Result<Records>),
}
enum Kind {
    Effect {
        reply: Reply,
    },
    Cleanup {
        reply: Reply,
    },
    Snapshot {
        revision: u64,
        durable: bool,
        waiters: Vec<Waiter>,
    },
    Transaction {
        candidate: Arc<Records>,
        receipt: Receipt,
        reply: Reply,
        next: Option<CommittedWorkflow>,
    },
    Recovery {
        reply: Reply,
    },
}
struct Flight {
    task: JoinHandle<Work>,
    kind: Kind,
}
impl Flight {
    fn exclusive(&self) -> bool {
        !matches!(self.kind, Kind::Snapshot { .. })
    }
}
#[derive(Clone, Copy)]
enum Recovery {
    Cleanup,
    Uncertain,
}
fn recovery_error() -> Error {
    Error::ownership("native transaction recovery required".into())
}
fn busy() -> Error {
    Error::ownership("session persistence admission is busy".into())
}
async fn completion(flight: &mut Option<Flight>) -> std::result::Result<Work, String> {
    match flight {
        Some(flight) => (&mut flight.task).await.map_err(|error| error.to_string()),
        None => std::future::pending().await,
    }
}
async fn deadline(at: Option<Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
async fn receive(
    input: &mut mpsc::Receiver<Message>,
    queued: &mut VecDeque<Message>,
    replay: bool,
    input_closed: bool,
) -> (Option<Message>, bool) {
    if replay {
        return (queued.pop_front(), true);
    }
    if input_closed {
        std::future::pending().await
    } else {
        (input.recv().await, false)
    }
}
fn execute(
    records: &mut Arc<Records>,
    revision: &mut u64,
    command: Command,
    expected: Option<u64>,
    reserved: &std::collections::BTreeSet<String>,
) -> Result<Receipt> {
    command.check_reserved(reserved)?;
    if command.requires_revision() && expected.is_none() {
        return Err(Error {
            status: 400,
            message: "prepared deletion requires an observed registry revision".into(),
        });
    }
    if expected.is_some_and(|expected| expected != *revision) {
        return Err(Error {
            status: 409,
            message: "session registry changed; retry the operation".into(),
        });
    }
    let next = revision
        .checked_add(1)
        .ok_or_else(|| Error::storage("session revision exhausted"))?;
    let value = command.apply(Arc::make_mut(records))?;
    *revision = next;
    Ok(Receipt {
        revision: next,
        value,
    })
}
fn reject(message: Message, error: Error) {
    match message {
        Message::Snapshot(reply) => {
            let _ = reply.send(Err(error));
        }
        Message::Effect { reply, .. }
        | Message::Apply { reply, .. }
        | Message::Transaction { reply, .. }
        | Message::Flush { reply, .. }
        | Message::Recover(reply)
        | Message::Cleanup(reply)
        | Message::Shutdown(reply) => {
            let _ = reply.send(Err(error));
        }
    }
}
fn defer(queued: &mut VecDeque<Message>, message: Message, front: bool) {
    if queued.len() >= MAX_WAITERS && !matches!(message, Message::Shutdown(_)) {
        reject(message, busy());
    } else if front {
        queued.push_front(message);
    } else {
        queued.push_back(message);
    }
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
    let mut recovery: Option<Recovery> = None;
    let mut pending: Option<Pending> = None;
    let mut flight: Option<Flight> = None;
    let mut queued = VecDeque::new();
    let mut input_closed = false;
    let mut closing = false;
    let mut stop_admission = false;
    let mut shutdown: Option<Reply> = None;
    loop {
        if input_closed && queued.is_empty() {
            closing = true;
            if let Some(batch) = &mut pending {
                batch.force = true;
            }
        }
        if closing && pending.is_none() && flight.is_none() {
            // Release the same-process claim before acknowledging shutdown.
            drop(sink);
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
            pending.as_ref().map(|batch| batch.deadline(config))
        } else {
            None
        };
        let exclusive = flight.as_ref().is_some_and(Flight::exclusive);
        let front_exclusive = queued.front().is_some_and(|m| {
            matches!(
                m,
                Message::Transaction { .. }
                    | Message::Recover(_)
                    | Message::Cleanup(_)
                    | Message::Effect { .. }
            )
        });
        let replay = !queued.is_empty()
            && !exclusive
            && !(front_exclusive && (flight.is_some() || pending.is_some()));
        tokio::select! {
            biased;
            outcome=completion(&mut flight)=>{
                let finished = flight.take().expect("completion has flight");
                match finished.kind {
                    Kind::Snapshot {
                        revision: written,
                        durable,
                        waiters,
                    } => {
                        let result = match outcome {
                            Ok(Work::Snapshot(result)) => result,
                            Err(error) => Err(Error::storage(format!("session writer failed: {error}"))),
                            _ => Err(Error::storage("invalid writer result")),
                        };
                        match &result {
                            Ok(()) => {
                                persisted = persisted.max(written);
                                if durable {
                                    durable_revision = durable_revision.max(written);
                                }
                                writes += 1;
                                last_error = None;
                            }
                            Err(error) => last_error = Some(error.clone()),
                        }
                        for waiter in waiters {
                            let _ = waiter.reply.send(result.clone().map(|()| waiter.receipt));
                        }
                    }
                    Kind::Transaction {
                        candidate,
                        receipt,
                        reply,
                        next,
                    } => {
                        let result = match outcome {
                            Ok(Work::Transaction(Outcome::Committed { cleanup_pending })) => {
                                records = candidate;
                                revision = receipt.revision;
                                persisted = revision;
                                durable_revision = revision;
                                writes += 1;
                                last_error = None;
                                recovery = if cleanup_pending {
                                    Some(Recovery::Cleanup)
                                } else {
                                    None
                                };
                                Ok(receipt)
                            }
                            Ok(Work::Transaction(Outcome::Aborted {
                                error,
                                recovery_required,
                            })) => {
                                if recovery_required {
                                    recovery = Some(Recovery::Uncertain);
                                }
                                last_error = Some(error.clone());
                                Err(error)
                            }
                            Ok(Work::Transaction(Outcome::Uncertain(error))) => {
                                recovery = Some(Recovery::Uncertain);
                                last_error = Some(error.clone());
                                Err(error)
                            }
                            other => {
                                let error = Error::ownership(format!(
                                    "transaction writer stopped; recovery required: {}",
                                    other
                                        .err()
                                        .unwrap_or_else(|| "invalid writer result".into())
                                ));
                                recovery = Some(Recovery::Uncertain);
                                last_error = Some(error.clone());
                                Err(error)
                            }
                        };
                        match (result, next) {
                            (Ok(_), Some(effect)) if recovery.is_none() => {
                                let snapshot=Snapshot {records:records.clone(),revision,persisted_revision:persisted,durable_revision,writes,last_write_failed:false,recovery_required:false,pending_cleanup:sink.reserved().len()};
                                flight=Some(Flight {task:tokio::spawn(async move {Work::Effect(effect(snapshot).await)}),kind:Kind::Effect {reply}});
                            }
                            (Ok(_), Some(_)) => {let _=reply.send(Err(recovery_error()));}
                            (result, _) => {let _=reply.send(result);}
                        }
                    }
                    Kind::Effect {reply} => {
                        let result=match outcome {Ok(Work::Effect(result))=>result,Err(_)=>Err(Error::storage("committed application effect stopped; external recovery may be required")),_=>Err(Error::storage("invalid committed effect result"))};
                        match result {
                            Ok(CommittedStep::Done(value)) => {let _=reply.send(Ok(Receipt {revision,value}));}
                            Err(error) => {let _=reply.send(Err(error));}
                            Ok(CommittedStep::Commit {command,next:effect}) => {
                                let retirements=command.retirement_ids();
                                let mut candidate=records.clone();let mut next=revision;
                                match sink.validate().and_then(|()|execute(&mut candidate,&mut next,command,Some(revision),&sink.reserved())) {
                                    Err(error)=>{let _=reply.send(Err(error));}
                                    Ok(receipt)=>{
                                        let before=records.clone();let after=candidate.clone();let sink=sink.clone();
                                        flight=Some(Flight {task:tokio::task::spawn_blocking(move ||Work::Transaction(sink.transact_cleanup(&before,&after,&retirements))),kind:Kind::Transaction {candidate,receipt,reply,next:Some(effect)}});
                                    }
                                }
                            }
                        }
                    }
                    Kind::Cleanup {reply} => {
                        let result=match outcome {Ok(Work::Cleanup(result))=>result,Err(error)=>Err(Error::storage(format!("session cleanup failed: {error}"))),_=>Err(Error::storage("invalid cleanup result"))};
                        let _=reply.send(result.map(|value|Receipt {revision,value}));
                    }
                    Kind::Recovery { reply } => {
                        let result = match outcome {
                            Ok(Work::Recovery(result)) => result,
                            Err(error) => Err(Error::storage(format!("session recovery failed: {error}"))),
                            _ => Err(Error::storage("invalid recovery result")),
                        };
                        let result = match result {
                            Ok(restored) => match revision.checked_add(1) {
                                Some(next) => {
                                    records = Arc::new(restored);
                                    revision = next;
                                    persisted = next;
                                    durable_revision = next;
                                    recovery = None;
                                    last_error = None;
                                    Ok(Receipt {
                                        revision,
                                        value: Value::Null,
                                    })
                                }
                                None => Err(Error::storage("session revision exhausted")),
                            },
                            Err(error) => {
                                recovery = Some(Recovery::Uncertain);
                                last_error = Some(error.clone());
                                Err(error)
                            }
                        };
                        let _ = reply.send(result);
                    }
                }
            }
            ()=deadline(at)=>{
                let batch = pending.take().expect("deadline has pending batch");
                let snapshot = records.clone();
                let sink = sink.clone();
                let durable = batch.durable;
                flight = Some(Flight {
                    task: tokio::task::spawn_blocking(move || Work::Snapshot(sink.publish(&snapshot, durable))),
                    kind: Kind::Snapshot {
                        revision,
                        durable,
                        waiters: batch.waiters,
                    },
                });
            }
            (message,from_queue)=receive(&mut input,&mut queued,replay,input_closed)=>{
                let Some(mut message) = message else {
                    input_closed = true;
                    if let Some(batch) = &mut pending {
                        batch.force = true;
                    }
                    continue;
                };
                if let Message::Snapshot(reply) = message {
                    let result = if matches!(recovery, Some(Recovery::Uncertain)) {
                        Err(recovery_error())
                    } else {
                        Ok(Snapshot {
                            records: records.clone(),
                            revision,
                            persisted_revision: persisted,
                            durable_revision,
                            writes,
                            last_write_failed: last_error.is_some(),
                            recovery_required: recovery.is_some(),
                            pending_cleanup:sink.reserved().len(),
                        })
                    };
                    let _ = reply.send(result);
                    continue;
                }
                if closing || (stop_admission && !from_queue) {
                    reject(message, Error::closed());
                    continue;
                }
                if matches!(message, Message::Shutdown(_)) {
                    stop_admission = true;
                }
                let is_barrier = matches!(message, Message::Transaction { .. } | Message::Recover(_) | Message::Cleanup(_) | Message::Effect {..});
                if exclusive
                    || (!from_queue && !queued.is_empty())
                    || (is_barrier && (flight.is_some() || pending.is_some()))
                {
                    if let Message::Transaction {
                        baseline_attempted, ..
                    } = &mut message
                    {
                        *baseline_attempted = true;
                    }
                    if let Some(batch) = &mut pending {
                        batch.force = true;
                        batch.durable = true;
                    }
                    defer(&mut queued, message, from_queue);
                    continue;
                }
                match message {
                    Message::Apply {
                        command,
                        expected,
                        mode,
                        reply,
                    } => {
                        if recovery.is_some() {
                            let _ = reply.send(Err(recovery_error()));
                            continue;
                        }
                        if command.requires_transaction() {
                            let _ = reply.send(Err(Error {
                                status: 400,
                                message: "sensitive session changes require a registry transaction".into(),
                            }));
                            continue;
                        }
                        if !matches!(mode, SaveMode::Deferred)
                            && pending
                                .as_ref()
                                .is_some_and(|batch| batch.waiters.len() >= MAX_WAITERS)
                        {
                            let _ = reply.send(Err(busy()));
                            continue;
                        }
                        match sink
                            .validate()
                            .and_then(|()| execute(&mut records, &mut revision, command, expected, &sink.reserved()))
                        {
                            Err(error) => {
                                let _ = reply.send(Err(error));
                            }
                            Ok(receipt) => {
                                let batch = pending.get_or_insert_with(Pending::new);
                                if matches!(mode, SaveMode::Deferred) {
                                    batch.mark(mode, None);
                                    let _ = reply.send(Ok(receipt));
                                } else {
                                    batch.mark(mode, Some(Waiter { reply, receipt }));
                                }
                            }
                        }
                    }
                    Message::Transaction {
                        command,
                        expected,
                        baseline_attempted,
                        reply,
                    } => {
                        if recovery.is_some() {
                            let _ = reply.send(Err(recovery_error()));
                            continue;
                        }
                        if revision > persisted {
                            if baseline_attempted {
                                let _ = reply.send(Err(last_error.clone().unwrap_or_else(|| {
                                    Error::storage("prior session snapshot did not commit")
                                })));
                                continue;
                            }
                            let batch = pending.get_or_insert_with(Pending::new);
                            batch.force = true;
                            batch.durable = true;
                            defer(
                                &mut queued,
                                Message::Transaction {
                                    command,
                                    expected,
                                    baseline_attempted: true,
                                    reply,
                                },
                                true,
                            );
                            continue;
                        }
                        let retirements=command.retirement_ids();
                        let mut candidate = records.clone();
                        let mut next = revision;
                        match sink
                            .validate()
                            .and_then(|()| execute(&mut candidate, &mut next, command, expected, &sink.reserved()))
                        {
                            Err(error) => {
                                let _ = reply.send(Err(error));
                            }
                            Ok(receipt) => {
                                let before = records.clone();
                                let after = candidate.clone();
                                let sink = sink.clone();
                                flight = Some(Flight {
                                    task: tokio::task::spawn_blocking(move || {
                                        Work::Transaction(sink.transact_cleanup(&before, &after, &retirements))
                                    }),
                                    kind: Kind::Transaction {
                                        candidate,
                                        receipt,
                                        reply,
                                        next: None,
                                    },
                                });
                            }
                        }
                    }
                    Message::Effect {effect,check,baseline_attempted,reply} => {
                        if recovery.is_some() {let _=reply.send(Err(recovery_error()));continue;}
                        if let Some(check)=check {
                            let snapshot=Snapshot {records:records.clone(),revision,persisted_revision:persisted,durable_revision,writes,last_write_failed:last_error.is_some(),recovery_required:false,pending_cleanup:sink.reserved().len()};
                            let checked=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||check(&snapshot)))
                                .unwrap_or_else(|_|Err(Error::storage("application preflight stopped before publication")));
                            match checked {
                                Ok(None)=>{},Ok(Some(value))=>{let _=reply.send(Ok(Receipt {revision,value}));continue;},
                                Err(error)=>{let _=reply.send(Err(error));continue;},
                            }
                        }
                        if !baseline_attempted {
                            // Even revision zero loaded from a legacy file must
                            // cross a real durable publication before an SDK
                            // delete or external-ledger acknowledgement.
                            let batch=pending.get_or_insert_with(Pending::new);
                            batch.force=true;batch.durable=true;
                            defer(&mut queued,Message::Effect {effect,check:None,baseline_attempted:true,reply},true);
                            continue;
                        }
                        if last_error.is_some() || revision>durable_revision {
                            let _=reply.send(Err(last_error.clone().unwrap_or_else(||Error::storage("prior session snapshot is not durable"))));continue;
                        }
                        if let Err(error)=sink.validate() {let _=reply.send(Err(error));continue;}
                        let snapshot=Snapshot {records:records.clone(),revision,persisted_revision:persisted,durable_revision,writes,last_write_failed:false,recovery_required:false,pending_cleanup:sink.reserved().len()};
                        flight=Some(Flight {task:tokio::spawn(async move {Work::Effect(effect(snapshot).await)}),kind:Kind::Effect {reply}});
                    }
                    Message::Cleanup(reply) => {
                        if recovery.is_some() {let _=reply.send(Err(recovery_error()));continue;}
                        let snapshot=records.clone();let sink=sink.clone();
                        flight=Some(Flight {task:tokio::task::spawn_blocking(move ||Work::Cleanup(sink.drain_cleanup(&snapshot))),kind:Kind::Cleanup {reply}});
                    }
                    Message::Recover(reply) => {
                        if recovery.is_none() {
                            let _ = reply.send(Ok(Receipt {
                                revision,
                                value: Value::Null,
                            }));
                            continue;
                        }
                        let sink = sink.clone();
                        flight = Some(Flight {
                            task: tokio::task::spawn_blocking(move || Work::Recovery(sink.recover())),
                            kind: Kind::Recovery { reply },
                        });
                    }
                    Message::Flush { durable, reply } => {
                        if recovery.is_some() {
                            let _ = reply.send(Err(recovery_error()));
                            continue;
                        }
                        let batch = pending.get_or_insert_with(Pending::new);
                        if batch.waiters.len() >= MAX_WAITERS {
                            let _ = reply.send(Err(busy()));
                            continue;
                        }
                        batch.mark(
                            if durable {
                                SaveMode::Durable
                            } else {
                                SaveMode::Flush
                            },
                            Some(Waiter {
                                reply,
                                receipt: Receipt {
                                    revision,
                                    value: Value::Null,
                                },
                            }),
                        );
                    }
                    Message::Shutdown(reply) => {
                        closing = true;
                        shutdown = Some(reply);
                        if let Some(batch) = &mut pending {
                            batch.force = true;
                        }
                        if recovery.is_some() && last_error.is_none() {
                            last_error = Some(recovery_error());
                        }
                    }
                    Message::Snapshot(_) => unreachable!("snapshots handled before admission"),
                }
            }
        }
    }
}
