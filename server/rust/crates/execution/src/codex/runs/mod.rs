//! Single native turn consumption under a whole manager-owned callback.
//! This trusted port is not public send admission, queue policy or goal ownership.
use super::{
    error,
    manager::{Manager, OwnedWork},
    output::Projector,
};
use agentsdock_chat::delivery::Journal;
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_sessions::registry::Result;
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::sync::{oneshot, watch};
mod admission;
mod pump;
pub struct ShellRequest {
    pub command: String,
    pub reply: oneshot::Sender<Result<()>>,
    pub observe: Box<dyn FnMut(&str, &Value, &mut Vec<Value>) -> bool + Send + Sync>,
}
/// Application telemetry is processed after native identity validation and
/// before the same journal commit as the notification's projected output.
pub type NoticeObserver = Box<dyn FnMut(&str, &Value, &mut Vec<Value>) + Send + Sync>;
mod recovery;
pub use admission::{Accepted, Admission, Launch, start_accepted, start_observed};
pub use recovery::{
    NativeStatus, RecoveryStatus, inspect_recovery, reconcile_completed, reconcile_terminal,
};

#[derive(Clone)]
pub struct Stop {
    requested: watch::Sender<bool>,
}
impl Stop {
    pub fn channel() -> (Self, watch::Receiver<bool>) {
        let (requested, rx) = watch::channel(false);
        (Self { requested }, rx)
    }
    /// Idempotent and independent of the send/lifecycle lock. Never interrupts
    /// another turn or retires a generation shared by unrelated chats.
    pub fn request(&self) {
        self.request_once();
    }

    pub fn requested(&self) -> bool {
        *self.requested.borrow()
    }

    fn request_once(&self) -> bool {
        self.requested.send_if_modified(|requested| {
            let first = !*requested;
            *requested = true;
            first
        })
    }
}

/// Parameters already resolved by the application permission/model policy.
/// No field in this type establishes authority from a public HTTP request.
pub struct Prepared {
    pub run: String,
    pub thread: Value,
    pub input: Vec<Value>,
    pub overrides: Value,
}

pub async fn start(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
    prepared: Prepared,
) -> Result<(Stop, OwnedWork<Value>)> {
    start_inner(manager, ownership, session, prepared, None, |_, _| {}).await
}

async fn start_inner(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
    mut prepared: Prepared,
    admission: Option<(
        Admission,
        oneshot::Sender<Result<crate::receipts::Acceptance>>,
    )>,
    on_open: impl FnOnce(&Journal, &Stop) + Send,
) -> Result<(Stop, OwnedWork<Value>)> {
    let (root, mut shutdown) = manager.run_context();
    if ownership.state_directory() != root {
        return Err(error(503, "native run requires its manager's owned root"));
    }
    // Validate before thread creation; the bound native identity is validated
    // again by the manager and projector inside the retained callback.
    Projector::new(prepared.run.clone(), "validation".into())?;
    if !prepared.overrides.is_object() {
        return Err(error(400, "invalid prepared native turn overrides"));
    }
    if admission.is_some() {
        // Correlate native history after a lost ACK/crash by application run
        // identity, never by guessing equal prompt text or replaying input.
        prepared.overrides["clientUserMessageId"] = json!(prepared.run);
    }
    manager.row(session).await?;
    // Inspect under the same pinned writer that would publish this run. Do
    // this before opening/resuming an SDK so an uncertain run never starts
    // either a successor or a competing provider owner.
    let (journal, evidence) = Journal::open_inspected(
        ownership,
        session.to_owned(),
        recovery::Evidence::default(),
        recovery::Evidence::observe,
    )
    .await
    .map_err(|_| error(503, "native run journal is unavailable"))?;
    if !matches!(evidence, recovery::Evidence::Idle) {
        journal
            .close()
            .await
            .map_err(|_| error(503, "native run journal requires recovery"))?;
        return Err(error(409, "previous native run requires recovery"));
    }
    let cleanup = journal.clone();
    let (control, mut stopped) = Stop::channel();
    on_open(&journal, &control);
    let shutdown_stop = control.clone();
    let mut stop_watch = stopped.clone();
    let work = manager.start_with_thread(session, prepared.thread, move |lease, thread| async move {
        if *shutdown.borrow() {
            journal.close().await.map_err(|_| error(503, "native run journal requires recovery"))?;
            return Err(error(503, "native run stopped before delivery during shutdown"));
        }
        let admitted = admission.is_some();
        let run = prepared.run.clone();
        let result = {
            let stopped_by_shutdown = AtomicBool::new(false);
            let running = async {
                let mut observer=None;
                let mut shells=None;
                let metadata = if let Some((mut admission, accepted)) = admission {
                    shells=admission.shell.take();
                    if let Some(attach)=admission.requests.take()
                        && let Some(stream)=lease.runtime()?.client().take_server_requests(){
                            attach(stream);
                        }
                    observer=admission.observer.take();
                    let metadata = admission.metadata.clone();
                    let activity = lease.runtime()?.local_activity();
                    let result = if activity.active.contains(&thread) || activity.active_goals.contains(&thread) {
                        Err(error(409, "native run admission requires an idle thread"))
                    } else {
                        admission.publish(&journal, &run, &thread).await
                    };
                    let failure = result.as_ref().err().cloned();
                    let _ = accepted.send(result);
                    if let Some(failure) = failure { return Err(failure); }
                    Some(metadata)
                } else { None };
                let mut result = pump::consume(lease.runtime()?, &thread, prepared.run, prepared.input,
                    prepared.overrides, &journal, &mut stopped,observer,shells).await?;
                if let Some(metadata) = metadata {
                    if stopped_by_shutdown.load(Ordering::Relaxed) && result["terminal"]["stopped"] == true {
                        result["terminal"]["interrupted_by_shutdown"] = json!(true);
                    }
                    admission::finish(&journal, &run, &thread, &result["terminal"], metadata).await?;
                }
                Ok(result)
            };
            tokio::pin!(running);
            let deadline = async {
                tokio::select! {
                    _ = async { let _ = shutdown.wait_for(|value| *value).await; } => {
                        stopped_by_shutdown.store(shutdown_stop.request_once(), Ordering::Relaxed);
                        tokio::time::sleep(Duration::from_secs(5)).await;
                    }
                    _ = async { let _ = stop_watch.wait_for(|value| *value).await; } => {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                            _ = async { let _ = shutdown.wait_for(|value| *value).await; } => {
                                tokio::time::sleep(Duration::from_secs(5)).await;
                            }
                        }
                    }
                }
            };
            // Bound the entire drain, including publication backpressure.
            // Dropping this future after delivery retains native ambiguity;
            // it never proves success or authorizes replay of the input.
            tokio::select! {
                result = &mut running => result,
                _ = deadline => Err(error(503, "native run stop or shutdown requires recovery")),
            }
        };
        journal.close().await.map_err(|_| error(503, "native run journal requires recovery"))?;
        // lease is held until stream/control/publication and journal close join.
        result.map(|mut result| {
            result["generation"] = json!(lease.generation());
            result["tip"] = json!(journal.tip().as_str());
            result["application_lifecycle_recorded"] = json!(admitted);
            result
        })
    }).await;
    match work {
        Ok(work) => Ok((control, work)),
        Err(failure) => {
            cleanup
                .close()
                .await
                .map_err(|_| error(503, "native run journal requires recovery"))?;
            Err(failure)
        }
    }
}

fn timestamp() -> Result<String> {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| error(503, "native run clock unavailable"))?
        .as_secs();
    let seconds =
        libc::time_t::try_from(seconds).map_err(|_| error(503, "native run clock overflow"))?;
    let mut utc = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: valid aligned storage initialized by the platform UTC conversion.
    let utc = unsafe {
        #[cfg(unix)]
        let failed = libc::gmtime_r(&seconds, utc.as_mut_ptr()).is_null();
        #[cfg(windows)]
        let failed = libc::gmtime_s(utc.as_mut_ptr(), &seconds) != 0;
        if failed {
            return Err(error(503, "native run clock conversion failed"));
        }
        utc.assume_init()
    };
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        utc.tm_year + 1900,
        utc.tm_mon + 1,
        utc.tm_mday,
        utc.tm_hour,
        utc.tm_min,
        utc.tm_sec
    ))
}
