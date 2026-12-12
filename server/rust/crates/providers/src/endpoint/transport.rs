use crate::codex::{Error, ErrorKind};
use serde_json::Value;
use std::{future::Future, time::Duration};
use tokio::sync::watch;
pub(super) fn client(timeout: u64) -> Result<reqwest::Client, Error> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .referer(false)
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
        .connect_timeout(Duration::from_secs(timeout))
        .read_timeout(Duration::from_secs(timeout))
        .build()
        .map_err(|_| {
            Error::local(
                ErrorKind::Protocol,
                "endpoint HTTP client could not initialize",
            )
        })
}
pub(super) async fn owned<T>(
    mut cancel: watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> Result<T, Error> {
    tokio::select! { biased;
        _ = cancel.wait_for(|value| *value) => Err(Error::local(ErrorKind::Closed, "endpoint operation cancelled")),
        result = work => Ok(result),
    }
}
pub(super) enum BodyError {
    Network,
    Invalid,
}
pub(super) async fn body(
    mut response: reqwest::Response,
    budget: &mut usize,
) -> Result<Value, BodyError> {
    let mut raw = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| BodyError::Network)? {
        *budget = budget.checked_sub(chunk.len()).ok_or(BodyError::Invalid)?;
        raw.extend_from_slice(&chunk);
    }
    super::decode::parse(&raw).map_err(|_| BodyError::Invalid)
}
