use super::*;
use std::future::Future;

/// A whole request/turn callback is owned by the manager once admitted. Its
/// lease stays live through every SDK operation in the callback, including
/// after the original HTTP waiter disconnects.
pub struct OwnedWork<T> {
    task: agentsdock_providers::operations::Task<Result<T>>,
}
impl<T: Send + 'static> OwnedWork<T> {
    pub async fn wait(self) -> Result<T> {
        self.task
            .wait()
            .await
            .map_err(|_| error(503, "native manager task worker stopped"))?
    }
}
impl Manager {
    pub async fn start_owned<T, F, Fut>(
        &self,
        id: &str,
        kind: BorrowKind,
        work: F,
    ) -> Result<OwnedWork<T>>
    where
        T: Send + 'static,
        F: FnOnce(Lease) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        if id.is_empty() || id.len() > 512 {
            return Err(error(400, "invalid native manager session"));
        }
        // Acquire before acknowledging the work. After admission, shutdown
        // joins this callback instead of making an accepted task fail acquire.
        let lease = self.acquire(id, kind).await?;
        let state = self.shared.state.lock().expect("native manager");
        if state.closed {
            return Err(error(503, "native manager is closed"));
        }
        let task = self
            .shared
            .tasks
            .start(move |_| async move { Ok(work(lease).await) })
            .map_err(|_| error(409, "native manager task admission is full or closed"))?;
        drop(state);
        Ok(OwnedWork { task })
    }
}
