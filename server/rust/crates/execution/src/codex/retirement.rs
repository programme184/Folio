//! Dedicated recovery process, never a borrowed active turn/runtime owner.
use super::*;
use agentsdock_providers::codex::{Client, Config, ErrorKind};
use serde_json::json;
use std::{future::Future, pin::Pin};
use tokio::sync::Mutex;
pub type RetirementFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;
pub trait Retirement: Send + Sync {
    fn binding(&self) -> Binding;
    fn retire<'a>(&'a self, thread: &'a str) -> RetirementFuture<'a>;
}
pub struct NativeRetirement {
    client: Client,
    scope: Binding,
    deleted: Mutex<BTreeSet<String>>,
}
impl NativeRetirement {
    /// Config must be supplied from verified original credential selection.
    /// No ambient fallback or live manager/client borrowing is permitted.
    pub async fn start(config: Config, scope: Binding) -> Result<Self> {
        let client = Client::start(config)
            .await
            .map_err(|_| error(503, "native fork recovery process could not start"))?;
        Ok(Self {
            client,
            scope,
            deleted: Mutex::new(BTreeSet::new()),
        })
    }
    pub async fn close(&self) {
        self.client.close().await;
    }
}
impl Retirement for NativeRetirement {
    fn binding(&self) -> Binding {
        self.scope.clone()
    }
    fn retire<'a>(&'a self, thread: &'a str) -> RetirementFuture<'a> {
        Box::pin(async move {
            let mut deleted = self.deleted.lock().await;
            if deleted.contains(thread) {
                return Ok(());
            }
            match self
                .client
                .request("thread/delete", json!({"threadId":thread}))
                .await
            {
                Ok(reply) if reply.value.is_object() => (),
                // Verified native 0.177.1 absence contract. A crash can occur
                // after SDK deletion but before our durable acknowledgement.
                // Match exact scope/id/code/message; generic rejection,
                // permissions, transport failures and unknown SDK errors must
                // retain the reference rather than guess that history is gone.
                Err(failure) if absent(&failure, thread) => (),
                _ => {
                    return Err(error(
                        503,
                        "native fork retirement did not acknowledge deletion or exact absence",
                    ));
                }
            }
            deleted.insert(thread.into());
            Ok(())
        })
    }
}

fn absent(failure: &agentsdock_providers::codex::Error, thread: &str) -> bool {
    failure.kind == ErrorKind::Rejected
        && failure.upstream.as_ref().is_some_and(|upstream| {
            upstream["code"] == -32600
                && upstream["message"] == format!("no rollout found for thread id {thread}")
                && upstream["data"].is_null()
        })
}
#[cfg(test)]
mod tests {
    use super::*;
    use agentsdock_providers::codex::{Delivery, Error as SdkError};
    #[test]
    fn exact_missing_rollout_reconciles_a_prior_delete_but_other_rejections_do_not() {
        let mut failure = SdkError {
            kind: ErrorKind::Rejected,
            message: "native request was rejected",
            delivery: Delivery::Sent,
            upstream: Some(json!({"code":-32600,"message":"no rollout found for thread id child"})),
        };
        assert!(absent(&failure, "child"));
        assert!(!absent(&failure, "other"));
        for value in [
            json!({"code":-32000,"message":"no rollout found for thread id child"}),
            json!({"code":-32600,"message":"thread not loaded: child"}),
            json!({"code":-32600,"message":"permission denied"}),
            json!({"code":-32600,"message":"no rollout found for thread id child","data":{"reason":"unavailable"}}),
        ] {
            failure.upstream = Some(value);
            assert!(!absent(&failure, "child"));
        }
        failure.kind = ErrorKind::Disconnected;
        failure.upstream =
            Some(json!({"code":-32600,"message":"no rollout found for thread id child"}));
        assert!(!absent(&failure, "child"));
    }
}
