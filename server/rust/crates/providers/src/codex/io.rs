//! Ordered I/O tasks. Read dispatch never awaits an approval callback or a
//! subscriber, and the only pipe writer owns every admitted frame to completion.
use super::{config::SendGuard, handles::ServerRequest, state::*, wire};
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::{ChildStderr, ChildStdin, ChildStdout},
    sync::{mpsc, oneshot},
    time::Instant,
};
pub(crate) struct Write {
    pub encoded: Vec<u8>,
    pub request: Option<u64>,
    pub deadline: Instant,
    pub guard: Option<SendGuard>,
    pub inbound: Option<(String, u64)>,
    pub acknowledged: Option<oneshot::Sender<Result<(), Error>>>,
    pub delivery: Arc<AtomicU8>,
    pub keep_writing_after_deadline: bool,
}
fn encode(value: Value, limit: usize) -> Result<Vec<u8>, Error> {
    let mut bytes = serde_json::to_vec(&value)
        .map_err(|_| Error::local(ErrorKind::Protocol, "native frame serialization failed"))?;
    bytes.push(b'\n');
    if bytes.len() > limit {
        return Err(Error::local(
            ErrorKind::Capacity,
            "native frame exceeded its safety limit",
        ));
    }
    Ok(bytes)
}
pub(crate) async fn raw(
    state: &State,
    writes: &mpsc::Sender<Write>,
    value: Value,
    inbound: Option<(String, u64)>,
    timeout: Duration,
    limit: usize,
) -> Result<(), Error> {
    let encoded = encode(value, limit)?;
    let deadline = Instant::now() + timeout;
    let delivery = Arc::new(AtomicU8::new(0));
    let (acknowledged, input) = oneshot::channel();
    {
        let inner = state.inner.lock().expect("native state");
        if *state.stop.borrow() {
            return Err(Error::local(
                ErrorKind::Disconnected,
                "native generation is closing",
            ));
        }
        if let Some(error) = &inner.closed {
            return Err(error.clone());
        }
        writes
            .try_send(Write {
                encoded,
                request: None,
                deadline,
                guard: None,
                inbound,
                acknowledged: Some(acknowledged),
                delivery: delivery.clone(),
                keep_writing_after_deadline: false,
            })
            .map_err(|_| Error::local(ErrorKind::Capacity, "native writer admission is full"))?;
    }
    match tokio::time::timeout_at(deadline, input).await {
        Ok(Ok(value)) => value,
        outcome => {
            let mut error = Error::local(
                if outcome.is_err() {
                    ErrorKind::Timeout
                } else {
                    ErrorKind::Disconnected
                },
                "native frame delivery was not acknowledged",
            );
            error.delivery = Delivery::load(&delivery);
            Err(error)
        }
    }
}
pub(crate) fn fallback(
    state: &State,
    writes: &mpsc::Sender<Write>,
    value: Value,
    inbound: Option<(String, u64)>,
    timeout: Duration,
    limit: usize,
) {
    let result = encode(value, limit).and_then(|encoded| {
        writes
            .try_send(Write {
                encoded,
                request: None,
                deadline: Instant::now() + timeout,
                guard: None,
                inbound,
                acknowledged: None,
                delivery: Arc::new(AtomicU8::new(0)),
                keep_writing_after_deadline: false,
            })
            .map_err(|_| {
                Error::local(
                    ErrorKind::Capacity,
                    "native server response admission is full",
                )
            })
    });
    if let Err(error) = result {
        state.fail(error);
    }
}
pub(crate) async fn writer(
    mut pipe: ChildStdin,
    mut input: mpsc::Receiver<Write>,
    state: Arc<State>,
) {
    while let Some(frame) = input.recv().await {
        let admission = (|| {
            // Guards must be synchronous/fast and are evaluated at the writer
            // boundary, after queue waiting, without calling application code
            // under the transport's state lock.
            let allowed = frame.guard.as_ref().is_none_or(|guard| {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| guard())).unwrap_or(false)
            });
            let mut inner = state.inner.lock().expect("native state");
            if *state.stop.borrow() {
                return Err(Error::local(
                    ErrorKind::Disconnected,
                    "native generation is closing",
                ));
            }
            if let Some(error) = &inner.closed {
                return Err(error.clone());
            }
            if frame
                .request
                .is_some_and(|id| !inner.pending.contains_key(&id))
            {
                return Err(Error::local(
                    ErrorKind::Closed,
                    "native request waiter was cancelled before delivery",
                ));
            }
            if !allowed {
                return Err(Error::local(
                    ErrorKind::Ownership,
                    "native control owner changed before delivery",
                ));
            }
            if Instant::now() >= frame.deadline {
                return Err(Error::local(
                    ErrorKind::Timeout,
                    "native frame expired before delivery",
                ));
            }
            if let Some((key, token)) = &frame.inbound {
                if !inner
                    .inbound
                    .get(key)
                    .is_some_and(|entry| entry.token == *token)
                {
                    return Err(Error::local(
                        ErrorKind::Closed,
                        "native server request was already resolved",
                    ));
                }
                let inbound = inner.inbound.remove(key).expect("checked inbound");
                state.activity_changed();
                inbound.active.store(false, Ordering::Release);
            }
            frame.delivery.store(1, Ordering::Release);
            Ok(())
        })();
        let result = match admission {
            Err(error) => Err(error),
            Ok(()) => {
                // An account/status caller's deadline must not retire another
                // thread's active work. Keep the complete admitted frame owned
                // behind bounded admission until write/failure/explicit close.
                let outcome = if frame.keep_writing_after_deadline {
                    Ok(pipe.write_all(&frame.encoded).await)
                } else {
                    tokio::time::timeout_at(frame.deadline, pipe.write_all(&frame.encoded)).await
                };
                match outcome {
                    Ok(Ok(())) => {
                        frame.delivery.store(2, Ordering::Release);
                        Ok(())
                    }
                    outcome => {
                        let mut error = Error::local(
                            if outcome.is_err() {
                                ErrorKind::Timeout
                            } else {
                                ErrorKind::Disconnected
                            },
                            "native stdin write failed after delivery may have begun",
                        );
                        error.delivery = Delivery::PossiblySent;
                        state.fail(error.clone());
                        Err(error)
                    }
                }
            }
        };
        if let Err(error) = &result
            && let Some(id) = frame.request
            && let Some(request) = state
                .inner
                .lock()
                .expect("native state")
                .pending
                .remove(&id)
        {
            let _ = request.result.send(Err(error.clone()));
        }
        if let Some(acknowledged) = frame.acknowledged {
            let _ = acknowledged.send(result);
        }
        if *state.stop.borrow() {
            break;
        }
    }
}
pub(crate) async fn reader(
    pipe: ChildStdout,
    state: Arc<State>,
    writes: mpsc::Sender<Write>,
    requests: Option<mpsc::Sender<ServerRequest>>,
    limit: usize,
    threshold: usize,
    response_timeout: Duration,
) {
    let mut pipe = BufReader::new(pipe);
    let result: Result<(), Error> = async {
        while let Some(bytes) = wire::frame(&mut pipe, limit, false).await? {
            let message = if threshold > 0 && bytes.len() >= threshold {
                tokio::task::spawn_blocking(move || wire::parse(bytes))
                    .await
                    .map_err(|_| Error::local(ErrorKind::Protocol, "native JSON parser failed"))?
            } else {
                wire::parse(bytes)
            };
            let Some(mut message) = message else {
                continue;
            };
            if !state.secrets.is_empty() {
                wire::redact(&mut message, &state.secrets);
            }
            if let Some(id) = message["id"].as_u64()
                && (message.get("result").is_some() || message.get("error").is_some())
            {
                let mut inner = state.inner.lock().expect("native state");
                inner.ambiguous.remove(&id);
                state.activity_changed();
                if let Some(request) = inner.pending.remove(&id) {
                    let result = if let Some(upstream) = message.get("error") {
                        Err(Error {
                            kind: ErrorKind::Rejected,
                            message: "native request was rejected",
                            delivery: Delivery::Sent,
                            upstream: (!request.method.starts_with("account/"))
                                .then(|| upstream.clone()),
                        })
                    } else {
                        Ok(Reply {
                            value: message["result"].take(),
                            notification_watermark: request
                                .boundary
                                .map(|sequence| sequence.load(Ordering::Acquire)),
                        })
                    };
                    let _ = request.result.send(result);
                }
                continue;
            }
            let Some(method) = message["method"]
                .as_str()
                .filter(|method| !method.is_empty())
                .map(str::to_owned)
            else {
                continue;
            };
            if !message["id"].is_null() {
                let Some(key) = wire::id_key(&message["id"]) else {
                    continue;
                };
                let id = message["id"].clone();
                let active = Arc::new(AtomicBool::new(true));
                let token = {
                    let mut inner = state.inner.lock().expect("native state");
                    if let Some(error) = &inner.closed {
                        return Err(error.clone());
                    }
                    if inner.inbound.contains_key(&key) {
                        return Err(Error::local(
                            ErrorKind::Protocol,
                            "duplicate native server request identity",
                        ));
                    }
                    if inner.inbound.len() >= state.pending_limit {
                        return Err(Error::local(
                            ErrorKind::Capacity,
                            "native server request admission is full",
                        ));
                    }
                    inner.next_inbound = inner.next_inbound.checked_add(1).ok_or_else(|| {
                        Error::local(
                            ErrorKind::Capacity,
                            "native server request identities exhausted",
                        )
                    })?;
                    let token = inner.next_inbound;
                    inner.inbound.insert(
                        key.clone(),
                        Inbound {
                            scope: wire::scope(&message),
                            token,
                            active: active.clone(),
                        },
                    );
                    state.activity_changed();
                    token
                };
                let request = ServerRequest {
                    id,
                    method,
                    params: message
                        .get("params")
                        .filter(|p| p.is_object())
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({})),
                    key,
                    token,
                    active,
                    state: state.clone(),
                    writes: writes.clone(),
                    timeout: response_timeout,
                    limit,
                };
                // Drop declines with the same least-privileged responses as
                // the maintained client. A slow callback never blocks stdout.
                if let Some(output) = &requests {
                    let _ = output.try_send(request);
                }
            } else if message["params"].is_object() {
                state.notify(message);
            }
        }
        Err(Error::local(
            ErrorKind::Disconnected,
            "native provider stdout closed",
        ))
    }
    .await;
    if let Err(error) = result {
        state.fail(error);
    }
}
pub(crate) async fn stderr(pipe: ChildStderr, state: Arc<State>, limit: usize) {
    let mut pipe = BufReader::new(pipe);
    loop {
        match wire::frame(&mut pipe, limit, true).await {
            Ok(Some(bytes)) => {
                if state.authentication_submitted.load(Ordering::Acquire) {
                    continue;
                }
                let text = String::from_utf8_lossy(&bytes).trim().to_owned();
                if !text.is_empty() {
                    let mut inner = state.inner.lock().expect("native state");
                    // An auth request may have been admitted while decoding.
                    if !state.authentication_submitted.load(Ordering::Acquire) {
                        inner.stderr.push_back(text);
                        while inner.stderr.len() > 40 {
                            inner.stderr.pop_front();
                        }
                    }
                }
            }
            Ok(None) => break,
            Err(error) => {
                state.fail(error);
                break;
            }
        }
    }
}
