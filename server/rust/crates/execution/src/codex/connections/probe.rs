//! Private probe resource lifetime, joined before reporting completion.
use super::*;
use agentsdock_storage::private_directory::Directory;

impl Connections {
    pub(super) async fn probe(&self, selected: NewSelection, subject: Subject) -> Result<Value> {
        let executable = self
            .inner
            .options
            .executable
            .clone()
            .ok_or_else(|| error(503, "native Codex binary is not configured"))?;
        let parent = self
            .inner
            .store
            .state_directory()
            .join("admin/connection-probes");
        let leaf = format!("probe_{}", uuid::Uuid::new_v4().simple());
        let path = parent.join(&leaf);
        let root = Directory::open(self.inner.store.state_directory(), true)
            .map_err(|_| error(503, "probe storage unavailable"))?;
        root.child("admin", true)
            .and_then(|admin| admin.child("connection-probes", true))
            .and_then(|parent| parent.child(&leaf, true))
            .map_err(|_| error(503, "private probe workspace unavailable"))?;
        let result = async {
            let report = self
                .inner
                .probe
                .start(
                    native_probe::Spec {
                        executable,
                        workspace: path,
                        environment: self.inner.options.environment.clone(),
                    },
                    selected,
                )
                .map_err(native)?
                .wait()
                .await
                .map_err(native)?;
            let public = report.public().clone();
            let store = self.inner.store.clone();
            disk(move || store.record_probe(&subject, &report)).await?;
            Ok(public)
        }
        .await;
        let cleanup = tokio::task::spawn_blocking(move || {
            agentsdock_sessions::deletion::files::local_tree(&parent, &leaf)
        })
        .await
        .map_err(|_| error(503, "probe cleanup worker stopped"))?
        .map_err(|_| error(503, "probe cleanup failed"))?;
        if !cleanup.failures.is_empty() {
            return Err(error(503, "probe cleanup remains pending"));
        }
        result
    }
}
