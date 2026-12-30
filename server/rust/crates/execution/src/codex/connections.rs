//! Native custom-connection application service. Whole requests, including
//! temporary probe resources and settings commits, outlive HTTP waiter loss.
mod checks;
mod probe;
mod selection;
use super::{Settings, error, settings::disk};
use agentsdock_providers::{
    codex::{
        credentials::{NewSelection, Store, capabilities::Subject},
        probe as native_probe,
    },
    endpoint::{self, Authentication, Protocol, Target},
    operations::{Task, Tracker},
};
use agentsdock_sessions::registry::{Registry, Result};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

pub struct ConnectionOptions {
    pub executable: Option<PathBuf>,
    pub environment: BTreeMap<OsString, OsString>,
}
struct Inner {
    registry: Registry,
    store: Store,
    settings: Settings,
    endpoint: endpoint::Service,
    probe: native_probe::Service,
    tasks: Tracker,
    options: ConnectionOptions,
    manager: Mutex<Option<super::manager::Manager>>,
}
#[derive(Clone)]
pub struct Connections {
    inner: Arc<Inner>,
}
pub struct ConnectionRequest {
    task: Task<Result<Value>>,
}
impl ConnectionRequest {
    pub async fn wait(self) -> Result<Value> {
        self.task
            .wait()
            .await
            .map_err(|_| error(503, "native connection worker stopped"))?
    }
}
fn native(_: agentsdock_providers::codex::Error) -> agentsdock_sessions::registry::Error {
    error(503, "native connection operation unavailable")
}
fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}
fn input(value: &Value) -> Result<(NewSelection, bool)> {
    let mut value = value.clone();
    let object = value
        .as_object_mut()
        .ok_or_else(|| error(422, "request must be an object"))?;
    let verify = object.remove("verify_connection").unwrap_or(json!(false));
    let verify = verify
        .as_bool()
        .ok_or_else(|| error(422, "verify_connection must be boolean"))?;
    let selected = NewSelection::parse(&value).map_err(|e| error(e.status, e.message))?;
    Ok((selected, verify))
}
impl Connections {
    pub fn new(
        registry: Registry,
        store: Store,
        default_backend: String,
        options: ConnectionOptions,
    ) -> Result<Self> {
        let settings = Settings::new(registry.clone(), store.clone(), default_backend)?;
        Ok(Self {
            inner: Arc::new(Inner {
                registry,
                store,
                settings,
                options,
                endpoint: endpoint::Service::new(8).map_err(native)?,
                probe: native_probe::Service::new(2).map_err(native)?,
                tasks: Tracker::new(16).map_err(native)?,
                manager: Mutex::new(None),
            }),
        })
    }
    /// Read-only inventory probes use only the normal configured login, never
    /// a custom chat's credential revision or an arbitrary project directory.
    pub async fn account_client(&self) -> Result<agentsdock_providers::codex::Client> {
        use agentsdock_providers::codex::{Client, Config};
        let opts = &self.inner.options;
        let unavailable = || error(503, "Codex CLI unavailable");
        let exe = opts.executable.clone().ok_or_else(unavailable)?;
        let cwd = PathBuf::from(
            opts.environment
                .get(std::ffi::OsStr::new("HOME"))
                .ok_or_else(unavailable)?,
        );
        let mut config = Config::new(exe, cwd, opts.environment.clone());
        config.request_timeout = std::time::Duration::from_secs(8);
        Client::start(config).await.map_err(native)
    }
    pub fn store(&self) -> Store {
        self.inner.store.clone()
    }
    pub fn set_manager(&self, manager: super::manager::Manager) {
        *self.inner.manager.lock().expect("connection manager") = Some(manager);
    }
    fn schedule(&self, change: Value, timestamp: &str) -> Result<()> {
        let manager = self
            .inner
            .manager
            .lock()
            .expect("connection manager")
            .clone();
        if let Some(manager) = manager
            && let Some(changed) = change["changed"].as_array()
        {
            for id in changed.iter().filter_map(Value::as_str) {
                manager.schedule_pending(id, timestamp)?;
            }
        }
        Ok(())
    }
    fn start<F, Fut>(&self, work: F) -> Result<ConnectionRequest>
    where
        F: FnOnce(Self) -> Fut + Send + 'static,
        Fut: Future<Output = Result<Value>> + Send + 'static,
    {
        let this = self.clone();
        let task = self
            .inner
            .tasks
            .start(move |_| async move { Ok(work(this).await) })
            .map_err(native)?;
        Ok(ConnectionRequest { task })
    }
    pub async fn status(&self) -> Result<Value> {
        let store = self.inner.store.clone();
        let available = self.inner.options.executable.is_some();
        let mut value = disk(move || store.status(available)).await?;
        value["connection_check_available"] = json!(true);
        Ok(value)
    }
    pub fn save(&self, value: Value, timestamp: String) -> Result<ConnectionRequest> {
        let (selected, verify) = input(&value)?;
        let checked = if verify { Some(input(&value)?.0) } else { None };
        self.start(move |this| async move {
            let change = if let Some(checked) = checked {
                let target = Target::new(checked, Protocol::Responses, Authentication::Bearer)
                    .map_err(native)?;
                let report = this
                    .inner
                    .endpoint
                    .check_credentials(target)
                    .map_err(native)?
                    .wait()
                    .await
                    .map_err(native)?;
                if report.status() != endpoint::CredentialStatus::Verified {
                    return Err(error(
                        400,
                        "API connection check failed. Check the URL and key.",
                    ));
                }
                this.inner
                    .settings
                    .credential_checked_change(selected, &report)
                    .await?
            } else {
                this.inner.settings.change(Some(selected), false).await?
            };
            this.schedule(change, &timestamp)?;
            this.status().await
        })
    }
    pub fn default_model(
        &self,
        expected: String,
        model: Option<String>,
        timestamp: String,
    ) -> Result<ConnectionRequest> {
        self.start(move|this|async move{
            let change=this.inner.settings.change_model(expected,model).await?;
            this.schedule(change,&timestamp)?;
            let current=this.status().await?;
            Ok(json!({"backend":"codex","revision":current["credential_id"],"default_model":current["model"]}))
        })
    }
    pub fn reset(&self, timestamp: String) -> Result<ConnectionRequest> {
        self.start(move |this| async move {
            let change = this.inner.settings.change(None, false).await?;
            this.schedule(change, &timestamp)?;
            this.status().await
        })
    }
    pub async fn shutdown(&self) -> Result<()> {
        let (tasks, endpoint, probe) = tokio::join!(
            self.inner.tasks.shutdown(),
            self.inner.endpoint.shutdown(),
            self.inner.probe.shutdown()
        );
        tasks.map_err(native)?;
        endpoint.map_err(native)?;
        probe.map_err(native)
    }
}
fn requested(row: &Value) -> Value {
    let mut requested = row.clone();
    if let Some(pending) = row["_codex_provider_pending"].as_object()
        && let Some(object) = requested.as_object_mut()
    {
        object.extend(pending.clone());
    }
    requested
}
