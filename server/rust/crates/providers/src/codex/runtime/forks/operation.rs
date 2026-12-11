use super::{ForkFailure, Shared};
use crate::codex::{Delivery, Error, ErrorKind};
use std::sync::{
    Arc,
    atomic::{AtomicU8, Ordering},
};
use tokio::sync::{oneshot, watch};
pub(super) const PENDING: u8 = 0;
pub(super) const ADOPTED: u8 = 1;
pub(super) const CANCELLED: u8 = 2;
pub struct ForkOperation {
    pub(super) offer: oneshot::Receiver<Result<String, ForkFailure>>,
    pub(super) done: oneshot::Receiver<Result<(), ForkFailure>>,
    pub(super) disposition: Arc<AtomicU8>,
    pub(super) signal: watch::Sender<bool>,
}
impl ForkOperation {
    pub fn cancel(&self) {
        if self
            .disposition
            .compare_exchange(PENDING, CANCELLED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.signal.send_replace(true);
        }
    }
    pub async fn cancel_and_wait(self) -> Result<String, ForkFailure> {
        self.cancel();
        self.wait().await
    }
    pub async fn wait(mut self) -> Result<String, ForkFailure> {
        let offer = (&mut self.offer).await.map_err(|_| lost())??;
        // The adoption linearization has no following await: a dropped waiter
        // cannot accept a child and then lose its identity before returning it.
        if self
            .disposition
            .compare_exchange(PENDING, ADOPTED, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            self.signal.send_replace(true);
            return Ok(offer);
        }
        match (&mut self.done).await {
            Ok(Err(error)) => Err(error),
            _ => Err(lost()),
        }
    }
}
impl Drop for ForkOperation {
    fn drop(&mut self) {
        self.cancel();
    }
}
fn lost() -> ForkFailure {
    let mut cause = Error::local(
        ErrorKind::Disconnected,
        "native fork worker ended before ownership transfer",
    );
    cause.delivery = Delivery::PossiblySent;
    ForkFailure {
        cause,
        unretired_thread_ids: vec![],
    }
}
pub(super) struct WorkGuard {
    pub shared: Arc<Shared>,
    pub _permit: tokio::sync::OwnedSemaphorePermit,
}
impl Drop for WorkGuard {
    fn drop(&mut self) {
        self.shared.active.fetch_sub(1, Ordering::AcqRel);
        self.shared.changed.notify_waiters();
    }
}
