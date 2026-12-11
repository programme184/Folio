//! Lazy, ownership-checked recovery credential/process assembly.
use super::*;
use agentsdock_providers::codex::{Config, credentials::Store};
use std::{future::Future, pin::Pin};
pub(super) type Preparation = Pin<Box<dyn Future<Output = Result<Prepared>> + Send + 'static>>;
pub(super) type Prepare = Box<dyn FnOnce(Binding) -> Preparation + Send + 'static>;
pub(super) struct Prepared {
    pub peer: Arc<dyn Retirement>,
    owned: Option<Arc<NativeRetirement>>,
}
impl Prepared {
    pub fn borrowed(peer: Arc<dyn Retirement>) -> Self {
        Self { peer, owned: None }
    }
    pub async fn close(&self) {
        if let Some(peer) = &self.owned {
            peer.close().await;
        }
    }
}
impl Forks {
    /// Resolve credentials only after the committed ownership check. The
    /// effect owns this recovery process through cleanup even if its caller
    /// disappears. No normal-account/current-endpoint substitution occurs.
    pub async fn recover_from_store(
        &self,
        thread: &str,
        store: Store,
        config: Config,
    ) -> Result<Outcome> {
        if store.state_directory() != self.ledger.state_directory() {
            return Err(error(
                503,
                "recovery credential store does not share owned state",
            ));
        }
        self.recover_prepared(
            thread,
            Box::new(move |scope| {
                Box::pin(async move {
                    let resolved = tokio::task::spawn_blocking(move || store.for_binding(&scope))
                        .await
                        .map_err(|_| error(503, "native credential reader stopped"))?
                        .map_err(|failure| error(failure.status, failure.message))?;
                    let scope = resolved.authority().clone();
                    let peer =
                        Arc::new(NativeRetirement::start(resolved.configure(config), scope).await?);
                    Ok(Prepared {
                        peer: peer.clone(),
                        owned: Some(peer),
                    })
                })
            }),
        )
        .await
    }
}
