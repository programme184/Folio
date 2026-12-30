//! One initialized transport generation, with bounded synchronous admission.
use super::{
    config::{Config, SendGuard},
    handles::*,
    io::{self, Write},
    state::*,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    process::Command,
    sync::{mpsc, oneshot, watch},
    time::Instant,
};
struct Handle {
    state: Arc<State>,
    writes: mpsc::Sender<Write>,
    requests: Mutex<Option<ServerRequests>>,
    done: watch::Receiver<bool>,
    timeout: Duration,
    frame_limit: usize,
    initialize_result: Mutex<Option<Value>>,
    pid: u32,
    cwd: PathBuf,
}
impl Drop for Handle {
    fn drop(&mut self) {
        self.state.stop.send_replace(true);
    }
}
#[derive(Clone)]
pub struct Client {
    handle: Arc<Handle>,
}
impl Client {
    pub async fn start(mut config: Config) -> Result<Self, Error> {
        if config.frame_limit == 0
            || config.pending_limit == 0
            || config.subscription_limit == 0
            || config.notification_limit == 0
            || !config.initialize.is_object()
        {
            return Err(Error::local(
                ErrorKind::Protocol,
                "invalid native transport configuration",
            ));
        }
        config.sensitive_values.retain(|value| !value.is_empty());
        let (stop, _) = watch::channel(false);
        let (done, completion) = watch::channel(false);
        let state = Arc::new(State {
            inner: Mutex::new(Inner::default()),
            activity: watch::channel(()).0,
            stop,
            authentication_submitted: AtomicBool::new(!config.sensitive_values.is_empty()),
            account_epoch: AtomicU64::new(0),
            secrets: config.sensitive_values,
            pending_limit: config.pending_limit,
            subscription_limit: config.subscription_limit,
            notification_limit: config.notification_limit,
            observer: Mutex::new(None),
        });
        let mut command = Command::new(&config.executable);
        // Without a bypass Windows can route local Responses requests through
        // its system proxy, even when no proxy variables were inherited.
        #[cfg(windows)]
        if !config
            .environment
            .keys()
            .any(|key| key.eq_ignore_ascii_case("NO_PROXY"))
        {
            config
                .environment
                .insert("NO_PROXY".into(), "localhost,127.0.0.1,::1".into());
        }
        command
            .arg("app-server")
            .args(&config.app_server_args)
            .args(["--listen", "stdio://"])
            .current_dir(&config.cwd)
            .env_clear()
            .envs(&config.environment)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let (mut child, signals) = crate::process::spawn(&mut command)?;
        let pid = child.id().expect("spawned provider PID");
        let (writes, input) = mpsc::channel(config.pending_limit);
        let (request_sender, requests) = mpsc::channel(config.pending_limit);
        let tasks = vec![
            tokio::spawn(io::writer(
                child.stdin.take().expect("piped stdin"),
                input,
                state.clone(),
            )),
            tokio::spawn(io::reader(
                child.stdout.take().expect("piped stdout"),
                state.clone(),
                writes.clone(),
                config.forward_server_requests.then_some(request_sender),
                config.frame_limit,
                config.parse_offload_threshold,
                config.request_timeout,
            )),
            tokio::spawn(io::stderr(
                child.stderr.take().expect("piped stderr"),
                state.clone(),
                config.frame_limit,
            )),
        ];
        tokio::spawn(crate::process::supervise(
            child,
            signals,
            state.clone(),
            tasks,
            config.process_exit_timeout,
            done,
        ));
        let client = Self {
            handle: Arc::new(Handle {
                state,
                writes,
                requests: Mutex::new(
                    config
                        .forward_server_requests
                        .then_some(ServerRequests { input: requests }),
                ),
                done: completion,
                timeout: config.request_timeout,
                frame_limit: config.frame_limit,
                initialize_result: Mutex::new(None),
                pid,
                cwd: config.cwd,
            }),
        };
        let initialized = async {
            let result = client.request("initialize", config.initialize).await?;
            if !result.value.is_object() {
                return Err(Error::local(
                    ErrorKind::Protocol,
                    "native initialize returned a non-object",
                ));
            }
            client
                .send_raw(json!({"method":"initialized"}), None)
                .await?;
            *client
                .handle
                .initialize_result
                .lock()
                .expect("initialize result") = Some(result.value);
            Ok(())
        }
        .await;
        if let Err(error) = initialized {
            client.close().await;
            return Err(error);
        }
        Ok(client)
    }
    pub fn process_id(&self) -> u32 {
        self.handle.pid
    }
    pub fn cwd(&self) -> &Path {
        &self.handle.cwd
    }
    pub(crate) fn state(&self) -> Arc<State> {
        self.handle.state.clone()
    }
    pub(crate) fn observe(&self, observer: Arc<dyn Observer>) -> Result<(), Error> {
        let inner = self.handle.state.inner.lock().expect("native state");
        if *self.handle.state.stop.borrow() {
            return Err(Error::local(
                ErrorKind::Disconnected,
                "native generation is closing",
            ));
        }
        if let Some(error) = &inner.closed {
            return Err(error.clone());
        }
        let mut slot = self.handle.state.observer.lock().expect("native observer");
        if slot.as_ref().is_some_and(|owner| owner.strong_count() > 0) {
            return Err(Error::local(
                ErrorKind::Ownership,
                "native generation already has a domain owner",
            ));
        }
        *slot = Some(Arc::downgrade(&observer));
        Ok(())
    }
    pub fn initialize_result(&self) -> Option<Value> {
        self.handle
            .initialize_result
            .lock()
            .expect("initialize result")
            .clone()
    }
    pub fn ready(&self) -> bool {
        let stopping = *self.handle.state.stop.borrow();
        !stopping
            && self
                .handle
                .state
                .inner
                .lock()
                .expect("native state")
                .closed
                .is_none()
            && self.initialize_result().is_some()
    }
    pub fn account_epoch(&self) -> u64 {
        self.handle.state.account_epoch.load(Ordering::Acquire)
    }
    pub fn stderr_tail(&self) -> Vec<String> {
        self.handle
            .state
            .inner
            .lock()
            .expect("native state")
            .stderr
            .iter()
            .cloned()
            .collect()
    }
    pub fn take_server_requests(&self) -> Option<ServerRequests> {
        self.handle.requests.lock().expect("server requests").take()
    }
    pub async fn close(&self) {
        self.handle.state.stop.send_replace(true);
        let mut done = self.handle.done.clone();
        while !*done.borrow() && done.changed().await.is_ok() {}
    }
    /// Admission is synchronous and bounded. Dropping a queued handle removes
    /// it before the writer boundary; dropping a delivered handle never retries.
    pub fn begin_request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        boundary: Option<&Subscription>,
        guard: Option<SendGuard>,
    ) -> Result<PendingRequest, Error> {
        let boundary = boundary.map(Subscription::boundary);
        self.begin_bound_request(method, params, timeout, boundary.as_ref(), guard)
    }
    pub(crate) fn begin_bound_request(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
        boundary: Option<&Boundary>,
        guard: Option<SendGuard>,
    ) -> Result<PendingRequest, Error> {
        if method.is_empty() || !params.is_object() {
            return Err(Error::local(ErrorKind::Protocol, "invalid native request"));
        }
        if boundary.is_some_and(|s| {
            !std::sync::Weak::ptr_eq(&s.state, &Arc::downgrade(&self.handle.state))
        }) {
            return Err(Error::local(
                ErrorKind::Ownership,
                "notification boundary belongs to another generation",
            ));
        }
        let deadline = Instant::now() + timeout.unwrap_or(self.handle.timeout);
        let (result, input) = oneshot::channel();
        let delivery = Arc::new(AtomicU8::new(0));
        let mut inner = self.handle.state.inner.lock().expect("native state");
        if *self.handle.state.stop.borrow() {
            return Err(Error::local(
                ErrorKind::Disconnected,
                "native generation is closing",
            ));
        }
        if let Some(error) = &inner.closed {
            return Err(error.clone());
        }
        if inner.pending.len() + inner.ambiguous.len() >= self.handle.state.pending_limit {
            return Err(Error::local(
                ErrorKind::Capacity,
                "native request admission is full",
            ));
        }
        inner.next_id = inner.next_id.checked_add(1).ok_or_else(|| {
            Error::local(ErrorKind::Capacity, "native request identities exhausted")
        })?;
        let id = inner.next_id;
        let mut encoded = serde_json::to_vec(&json!({"id":id,"method":method,"params":params}))
            .map_err(|_| {
                Error::local(ErrorKind::Protocol, "native request serialization failed")
            })?;
        encoded.push(b'\n');
        if encoded.len() > self.handle.frame_limit {
            return Err(Error::local(
                ErrorKind::Capacity,
                "native request frame exceeded its safety limit",
            ));
        }
        // Suppress unstructured diagnostics before any auth request is queued.
        if method.starts_with("account/") {
            self.handle
                .state
                .authentication_submitted
                .store(true, Ordering::Release);
            inner.stderr.clear();
        }
        inner.pending.insert(
            id,
            Pending {
                method: method.into(),
                scope: super::wire::params_scope(&params),
                delivery: delivery.clone(),
                result,
                boundary: boundary.map(|s| s.sequence.clone()),
            },
        );
        if self
            .handle
            .writes
            .try_send(Write {
                encoded,
                request: Some(id),
                deadline,
                guard,
                inbound: None,
                acknowledged: None,
                delivery: delivery.clone(),
                keep_writing_after_deadline: method.starts_with("account/"),
            })
            .is_err()
        {
            inner.pending.remove(&id);
            return Err(Error::local(
                ErrorKind::Capacity,
                "native writer admission is full",
            ));
        }
        self.handle.state.activity_changed();
        Ok(PendingRequest {
            id,
            input,
            delivery,
            deadline,
            state: self.handle.state.clone(),
        })
    }
    pub async fn request(&self, method: &str, params: Value) -> Result<Reply, Error> {
        self.begin_request(method, params, None, None, None)?
            .wait()
            .await
    }
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), Error> {
        if method.is_empty() || !params.is_object() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "invalid native notification",
            ));
        }
        self.send_raw(json!({"method":method,"params":params}), None)
            .await
    }
    async fn send_raw(&self, value: Value, inbound: Option<(String, u64)>) -> Result<(), Error> {
        io::raw(
            &self.handle.state,
            &self.handle.writes,
            value,
            inbound,
            self.handle.timeout,
            self.handle.frame_limit,
        )
        .await
    }
    pub fn subscribe(&self, scope: Scope) -> Result<Subscription, Error> {
        let mut inner = self.handle.state.inner.lock().expect("native state");
        if *self.handle.state.stop.borrow() {
            return Err(Error::local(
                ErrorKind::Disconnected,
                "native generation is closing",
            ));
        }
        if let Some(error) = &inner.closed {
            return Err(error.clone());
        }
        if inner.subscriptions.len() >= self.handle.state.subscription_limit {
            return Err(Error::local(
                ErrorKind::Capacity,
                "native subscription admission is full",
            ));
        }
        inner.next_subscription = inner.next_subscription.checked_add(1).ok_or_else(|| {
            Error::local(
                ErrorKind::Capacity,
                "native subscription identities exhausted",
            )
        })?;
        let id = inner.next_subscription;
        let (output, input) = mpsc::channel(self.handle.state.notification_limit);
        let (terminal, status) = watch::channel(None);
        let sequence = Arc::new(AtomicU64::new(0));
        inner.subscriptions.insert(
            id,
            Sink {
                scope,
                sequence: sequence.clone(),
                output,
                terminal,
            },
        );
        Ok(Subscription {
            id,
            state: self.handle.state.clone(),
            sequence,
            input,
            terminal: status,
            watch_terminal: true,
        })
    }
}
