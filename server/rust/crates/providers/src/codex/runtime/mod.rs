//! Native thread/turn/goal ownership above one immutable transport generation.
//! HTTP, provider credentials and AgentsDock event persistence belong above
//! this layer. No global discovery or implicit process replacement occurs here.
mod activity;
mod continuation;
pub use activity::LocalActivity;
mod forks;
mod goals;
mod inspection;
mod ownership;
mod protocol;
mod threads;
mod turn_control;
mod turns;
mod unsubscribe;
use super::{Client, Error, ErrorKind, Reply, SendGuard, handles::Boundary};
pub use forks::{
    Effect, ForkCleanupRef, ForkFailure, ForkOperation, ForkPersistence, PersistenceFailure,
};
pub use goals::GoalPatch;
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
pub use turns::{GoalStart, Turn, TurnSnapshot, TurnStart};

pub struct Options {
    pub lifecycle_timeout: Duration,
    pub preserved_provider_id: Option<String>,
    pub protected_environment_keys: Vec<String>,
    pub turn_owner_limit: usize,
    pub fork_operation_limit: usize,
    pub fork_candidate_limit: usize,
    pub fork_cleanup_grace: Duration,
    pub fork_persistence: Option<Arc<dyn ForkPersistence>>,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            lifecycle_timeout: Duration::from_secs(300),
            preserved_provider_id: None,
            protected_environment_keys: vec![],
            turn_owner_limit: 1024,
            fork_operation_limit: 128,
            fork_candidate_limit: 128,
            fork_cleanup_grace: Duration::from_secs(30),
            fork_persistence: None,
        }
    }
}
struct Inner {
    client: Client,
    owned: Arc<ownership::Owned>,
    options: Options,
    forks: Arc<forks::Shared>,
}
impl Drop for Inner {
    fn drop(&mut self) {
        // A generation cannot outlive its last domain owner, even when a
        // transport clone remains or an ambiguous turn has no live handle.
        self.client.state().stop.send_replace(true);
    }
}
#[derive(Clone)]
pub struct Runtime {
    inner: Arc<Inner>,
}
impl Runtime {
    pub fn attach(client: Client, options: Options) -> Result<Self, Error> {
        if options.turn_owner_limit == 0
            || options.fork_operation_limit == 0
            || options.fork_candidate_limit == 0
        {
            return Err(Error::local(
                ErrorKind::Protocol,
                "invalid native turn owner limit",
            ));
        }
        let owned = Arc::new(ownership::Owned::new(&client.state()));
        client.observe(owned.clone())?;
        let forks = Arc::new(forks::Shared::new(options.fork_operation_limit));
        Ok(Self {
            inner: Arc::new(Inner {
                client,
                owned,
                options,
                forks,
            }),
        })
    }
    pub fn client(&self) -> &Client {
        &self.inner.client
    }
    pub async fn close(&self) {
        self.inner.forks.stopping.send_replace(true);
        self.client().close().await;
        self.drain_forks().await;
    }
    pub fn is_thread_loaded(&self, thread: &str) -> bool {
        self.inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .loaded
            .contains(thread)
    }
    pub fn cached_thread_name(&self, thread: &str) -> Option<String> {
        self.inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .names
            .get(thread)
            .cloned()
    }
    async fn request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        boundary: Option<&Boundary>,
        guard: Option<SendGuard>,
    ) -> Result<Reply, Error> {
        let params = self.prepare(method, params).await?;
        self.client()
            .begin_bound_request(method, params, timeout, boundary, guard)?
            .wait()
            .await
    }
    async fn prepare(&self, method: &str, mut params: Value) -> Result<Value, Error> {
        if !params.is_object() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "native request must be an object",
            ));
        }
        if matches!(method, "thread/start" | "thread/resume" | "thread/fork")
            && let Some(provider) = &self.inner.options.preserved_provider_id
        {
            if params
                .get("modelProvider")
                .filter(|value| !value.is_null())
                .is_some_and(|value| value != provider)
            {
                return Err(Error::local(
                    ErrorKind::Ownership,
                    "native provider identity differs from the preserved route",
                ));
            }
            params["modelProvider"] = json!(provider);
        }
        let project_edit = cfg!(windows)
            && params["sandbox"] == "workspace-write"
            && params["approvalPolicy"] == "never"
            && params["cwd"].is_string()
            && params["runtimeWorkspaceRoots"] == json!([params["cwd"]])
            && matches!(method, "thread/start" | "thread/resume");
        if (project_edit || !self.inner.options.protected_environment_keys.is_empty())
            && matches!(method, "thread/start" | "thread/resume" | "thread/fork")
        {
            let cwd = params
                .get("cwd")
                .filter(|v| !v.is_null() && *v != "")
                .cloned()
                .unwrap_or_else(|| json!(self.client().cwd()));
            let effective = self
                .client()
                .request("config/read", json!({"includeLayers":false,"cwd":cwd}))
                .await?
                .value;
            let config = effective
                .get("config")
                .filter(|v| v.is_object())
                .ok_or_else(|| {
                    Error::local(
                        ErrorKind::Protocol,
                        "native shell environment policy could not be verified",
                    )
                })?;
            // Without a Windows sandbox backend Codex rejects in-project
            // patches even when the turn explicitly permits workspace writes.
            if project_edit
                && config["windows"]["sandbox"].is_null()
                && config["windows.sandbox"].is_null()
                && params["config"]["windows.sandbox"].is_null()
                && params["config"]["windows"]["sandbox"].is_null()
            {
                params["config"]["windows.sandbox"] = json!("unelevated");
            }
            let policy = &config["shell_environment_policy"];
            if !policy.is_null() && !policy.is_object() {
                return Err(Error::local(
                    ErrorKind::Protocol,
                    "native shell environment policy could not be verified",
                ));
            }
            let mut exclusions = protocol::strings(&policy["exclude"])?;
            let mut overrides = match params.get("config") {
                None | Some(Value::Null) => serde_json::Map::new(),
                Some(Value::Object(map)) => map.clone(),
                _ => {
                    return Err(Error::local(
                        ErrorKind::Protocol,
                        "invalid native thread configuration",
                    ));
                }
            };
            exclusions.extend(protocol::strings(
                &overrides
                    .get("shell_environment_policy.exclude")
                    .cloned()
                    .unwrap_or(Value::Null),
            )?);
            exclusions.extend(
                self.inner
                    .options
                    .protected_environment_keys
                    .iter()
                    .cloned(),
            );
            let mut seen = std::collections::BTreeSet::new();
            exclusions.retain(|key| seen.insert(key.clone()));
            overrides.insert("shell_environment_policy.exclude".into(), json!(exclusions));
            params["config"] = Value::Object(overrides);
        }
        Ok(params)
    }
}
