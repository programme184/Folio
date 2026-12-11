use super::super::{Runtime, protocol};
use super::{
    ForkFailure, Observation,
    operation::{self, WorkGuard},
};
use crate::codex::{Delivery, Error, ErrorKind};
use serde_json::Value;
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::sync::{oneshot, watch};
struct Watch {
    runtime: Runtime,
    source: String,
    observation: Arc<Observation>,
}
impl Drop for Watch {
    fn drop(&mut self) {
        let mut state = self
            .runtime
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership");
        if state
            .fork_watches
            .get(&self.source)
            .is_some_and(|watch| Arc::ptr_eq(watch, &self.observation))
        {
            state.fork_watches.remove(&self.source);
        }
    }
}
fn cancelled(delivery: Delivery) -> Error {
    let mut error = Error::local(ErrorKind::Closed, "native fork request was cancelled");
    error.delivery = delivery;
    error
}
async fn cancellation(
    disposition: &AtomicU8,
    wake: &mut watch::Receiver<bool>,
    stop: &mut watch::Receiver<bool>,
) {
    if disposition.load(Ordering::Acquire) == operation::CANCELLED || *stop.borrow() {
        return;
    }
    tokio::select! {_=wake.changed()=>(),_=stop.changed()=>()};
}
pub(super) struct Job {
    pub runtime: Runtime,
    pub source: String,
    pub params: Value,
    pub offer: oneshot::Sender<Result<String, ForkFailure>>,
    pub done: oneshot::Sender<Result<(), ForkFailure>>,
    pub disposition: Arc<AtomicU8>,
    pub wake: watch::Receiver<bool>,
    pub guard: WorkGuard,
}
pub(super) async fn run(job: Job) {
    let Job {
        runtime,
        source,
        params,
        offer,
        done,
        disposition,
        mut wake,
        guard: _guard,
    } = job;
    let mut stop = runtime.inner.forks.stopping.subscribe();
    let lock = runtime.inner.forks.source_lock(&source);
    let result = tokio::select! {guard=lock.lock_owned()=>Some(guard),_=cancellation(&disposition,&mut wake,&mut stop)=>None};
    let Some(_source_guard) = result else {
        let error = ForkFailure {
            cause: cancelled(Delivery::Queued),
            unretired_thread_ids: vec![],
        };
        let _ = offer.send(Err(error.clone()));
        let _ = done.send(Err(error));
        return;
    };
    if disposition.load(Ordering::Acquire) == operation::CANCELLED || *stop.borrow() {
        let error = ForkFailure {
            cause: cancelled(Delivery::Queued),
            unretired_thread_ids: vec![],
        };
        let _ = offer.send(Err(error.clone()));
        let _ = done.send(Err(error));
        return;
    }
    if let Some(port) = &runtime.inner.options.fork_persistence
        && let Err(cause) = port.validate_source(&source).await
    {
        let failure = ForkFailure {
            cause,
            unretired_thread_ids: vec![],
        };
        let _ = offer.send(Err(failure.clone()));
        let _ = done.send(Err(failure));
        return;
    }
    let observation = {
        let mut state = runtime.inner.owned.state.lock().expect("native ownership");
        let watch = Arc::new(Observation::new(
            source.clone(),
            params["cwd"].as_str().unwrap_or("").trim().into(),
            state.known.epoch(),
            runtime.inner.options.fork_candidate_limit,
        ));
        state.fork_watches.insert(source.clone(), watch.clone());
        watch
    };
    let _watch = Watch {
        runtime: runtime.clone(),
        source: source.clone(),
        observation: observation.clone(),
    };
    let ephemeral = params["ephemeral"] == true;
    let prepared = tokio::select! {result=runtime.prepare("thread/fork",params)=>Some(result),_=cancellation(&disposition,&mut wake,&mut stop)=>None};
    let prepared = match prepared {
        Some(Ok(params)) => params,
        other => {
            let mut cause = match other {
                Some(Err(error)) => error,
                _ => cancelled(Delivery::Queued),
            };
            cause.delivery = Delivery::Queued;
            let error = ForkFailure {
                cause,
                unretired_thread_ids: vec![],
            };
            let _ = offer.send(Err(error.clone()));
            let _ = done.send(Err(error));
            return;
        }
    };
    let guarded = disposition.clone();
    let stopping = runtime.inner.forks.stopping.clone();
    let send_guard = Arc::new(move || {
        guarded.load(Ordering::Acquire) != operation::CANCELLED && !*stopping.borrow()
    });
    let outcome = match runtime.client().begin_request(
        "thread/fork",
        prepared,
        Some(runtime.inner.options.lifecycle_timeout),
        None,
        Some(send_guard),
    ) {
        Err(error) => Err(error),
        Ok(request) => {
            let delivery = request.delivery.clone();
            let result = {
                let pending = request.wait();
                tokio::pin!(pending);
                tokio::select! {result=&mut pending=>Some(result),_=cancellation(&disposition,&mut wake,&mut stop)=>None}
            };
            // Cancellation drops/removes the pending RPC before delivery is
            // classified; the writer's state lock serializes that boundary.
            match result {
                Some(result) => result,
                None => Err(cancelled(Delivery::load(&delivery))),
            }
        }
    };
    let mut returned = None;
    let outcome = match outcome {
        Ok(reply) => (match protocol::thread(reply.value, None) {
            Ok(thread) => {
                let id = thread["id"].as_str().expect("validated thread").to_owned();
                let mut state = runtime.inner.owned.state.lock().expect("native ownership");
                if id == source
                    || state.known.before(&id, observation.known_epoch)
                    || state.claims.contains(&id)
                {
                    Err(protocol::bad(
                        "native fork returned an existing thread identity",
                    ))
                } else {
                    returned = Some(id.clone());
                    state.known.insert(id.clone());
                    if thread
                        .get("forkedFromId")
                        .is_some_and(|parent| parent != &source)
                    {
                        Err(protocol::bad(
                            "native fork returned a different source identity",
                        ))
                    } else {
                        if !state.closed {
                            state.loaded.insert(id.clone());
                        }
                        Ok(id)
                    }
                }
            }
            Err(error) => Err(error),
        })
        .map_err(|mut error| {
            error.delivery = Delivery::Sent;
            error
        }),
        Err(error) => Err(error),
    };
    let outcome = match outcome {
        Ok(id) => runtime
            .persist_fork_child(&id)
            .await
            .map(|()| id)
            .map_err(|mut error| {
                error.delivery = Delivery::Sent;
                error
            }),
        Err(error) => Err(error),
    };
    let cause = match outcome {
        Ok(id) => {
            if offer.send(Ok(id)).is_err() {
                disposition
                    .compare_exchange(
                        operation::PENDING,
                        operation::CANCELLED,
                        Ordering::AcqRel,
                        Ordering::Acquire,
                    )
                    .ok();
            }
            loop {
                let current = disposition.load(Ordering::Acquire);
                if current == operation::ADOPTED {
                    let _ = done.send(Ok(()));
                    return;
                }
                if current == operation::CANCELLED {
                    break;
                }
                cancellation(&disposition, &mut wake, &mut stop).await;
                if *stop.borrow() {
                    disposition
                        .compare_exchange(
                            operation::PENDING,
                            operation::CANCELLED,
                            Ordering::AcqRel,
                            Ordering::Acquire,
                        )
                        .ok();
                }
            }
            let error = finish(
                &runtime,
                &observation,
                cancelled(Delivery::Sent),
                returned,
                ephemeral,
            )
            .await;
            let _ = done.send(Err(error));
            return;
        }
        Err(error) => error,
    };
    let error = finish(&runtime, &observation, cause, returned, ephemeral).await;
    let _ = offer.send(Err(error.clone()));
    let _ = done.send(Err(error));
}
async fn finish(
    runtime: &Runtime,
    watch: &Observation,
    cause: Error,
    returned: Option<String>,
    ephemeral: bool,
) -> ForkFailure {
    let mut unretired = vec![];
    if ephemeral && !runtime.client().ready() {
        return ForkFailure {
            cause,
            unretired_thread_ids: unretired,
        };
    }
    let candidate = if let Some(id) = returned {
        Some(id)
    } else if cause.request_sent()
        && cause.kind != ErrorKind::Rejected
        && !(ephemeral && !runtime.client().ready())
    {
        late_candidate(runtime, watch).await
    } else {
        None
    };
    if let Some(id) = candidate {
        // A late positive candidate receives the same durable authority check
        // as a successful reply. A scope collision never authorizes deletion.
        let _ = runtime.persist_fork_child(&id).await;
        if runtime.retire_fork_child(&id, &watch.source).await.is_err()
            && runtime.retain_fork_child(&id, &watch.source)
        {
            unretired.push(id);
        }
    }
    ForkFailure {
        cause,
        unretired_thread_ids: unretired,
    }
}
async fn late_candidate(runtime: &Runtime, watch: &Observation) -> Option<String> {
    let deadline = tokio::time::Instant::now() + runtime.inner.options.fork_cleanup_grace;
    loop {
        let changed = watch.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        let candidates = watch.matching().await?;
        if !candidates.is_empty() {
            tokio::task::yield_now().await;
            let candidates = watch.matching().await?;
            return (candidates.len() == 1).then(|| candidates[0].clone());
        }
        if !runtime.client().ready() {
            return None;
        }
        tokio::select! {_=changed=>(),_=tokio::time::sleep_until(deadline)=>return None};
    }
}
