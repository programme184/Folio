//! Durable application acceptance before native turn/start. Public request
//! policy/provenance is resolved by the caller, never derived from these maps.
use super::*;
use crate::receipts::Acceptance;
use agentsdock_chat::receipts::valid_request_id;

pub struct Admission {
    after_accept: Option<std::pin::Pin<Box<dyn std::future::Future<Output = Result<()>> + Send>>>,
    pub(super) requests:
        Option<Box<dyn FnOnce(agentsdock_providers::codex::ServerRequests) + Send + Sync>>,
    pub(super) shell: Option<tokio::sync::mpsc::Receiver<ShellRequest>>,
    pub(super) observer: Option<NoticeObserver>,
    request: String,
    started: serde_json::Map<String, Value>,
    pub(super) metadata: serde_json::Map<String, Value>,
}
impl Admission {
    /// Run after durable publication, before the provider can see the prompt.
    pub fn after_accept(
        mut self,
        work: impl std::future::Future<Output = Result<()>> + Send + 'static,
    ) -> Self {
        self.after_accept = Some(Box::pin(work));
        self
    }
    pub fn on_requests(
        mut self,
        f: impl FnOnce(agentsdock_providers::codex::ServerRequests) + Send + Sync + 'static,
    ) -> Self {
        self.requests = Some(Box::new(f));
        self
    }
    pub fn with_shell(mut self, rx: tokio::sync::mpsc::Receiver<ShellRequest>) -> Self {
        self.shell = Some(rx);
        self
    }
    pub fn observe(mut self, observer: NoticeObserver) -> Self {
        self.observer = Some(observer);
        self
    }
    /// `started` contains display prompt/files/references/model/effort.
    /// `metadata` contains already-authorized run provenance shared with its
    /// terminal. Neither map may supply an event envelope or native identity.
    pub fn new(request: String, started: Value, metadata: Value) -> Result<Self> {
        if !valid_request_id(&request) {
            return Err(error(400, "invalid native run acceptance identity"));
        }
        let map = |value: Value| -> Result<serde_json::Map<String, Value>> {
            let Value::Object(map) = value else {
                return Err(error(400, "invalid native run event payload"));
            };
            if [
                "id",
                "seq",
                "ts",
                "session_id",
                "type",
                "backend",
                "transport",
                "run_id",
                "client_request_id",
                "provider_thread_id",
                "provider_turn_id",
                "provider_initial_turn_id",
                "native_dispatch_skipped",
                "exit_code",
                "result_text",
                "stopped",
                "is_error",
                "status",
            ]
            .iter()
            .any(|key| map.contains_key(*key))
            {
                return Err(error(400, "native run event envelope is application-owned"));
            }
            Ok(map)
        };
        let started = map(started)?;
        let metadata = map(metadata)?;
        if metadata.keys().any(|key| started.contains_key(key)) {
            return Err(error(400, "native run event metadata conflicts"));
        }
        Ok(Self {
            after_accept: None,
            shell: None,
            requests: None,
            observer: None,
            request,
            started,
            metadata,
        })
    }
    pub(super) async fn publish(
        self,
        journal: &Journal,
        run: &str,
        thread: &str,
    ) -> Result<Acceptance> {
        let mut event = self.started;
        event.extend(self.metadata);
        event.insert("client_request_id".into(), json!(self.request));
        event.insert("provider_thread_id".into(), json!(thread));
        let event = envelope(Value::Object(event), "turn_started", run)?;
        let proof = journal
            .append_wait(vec![event])
            .await
            .map_err(|_| error(503, "native run acceptance unavailable"))?
            .wait()
            .await
            .map_err(|_| error(503, "native run acceptance requires recovery"))?;
        if let Some(work) = self.after_accept
            && let Err(cause) = work.await
        {
            finish(journal,run,thread,&json!({"status":"failed","native_dispatch_skipped":true,"error":"Could not save chat access. Select the chat again."}),serde_json::Map::new()).await?;
            return Err(cause);
        }
        Ok(Acceptance::new(json!({"run_id":run,"queued":false}), proof))
    }
}

pub struct Accepted {
    result: oneshot::Receiver<Result<Acceptance>>,
}
impl Accepted {
    pub async fn wait(self) -> Result<Acceptance> {
        self.result.await.map_err(|_| {
            error(
                503,
                "native run acceptance unsettled; retain this request ID",
            )
        })?
    }
}
pub struct Launch {
    pub stop: Stop,
    pub work: OwnedWork<Value>,
    pub accepted: Accepted,
}
/// Call inside a `Receipts::submit` action after validating the current complete
/// application policy. `accepted.wait()` returns before the turn finishes.
/// The callback, native lease and output cleanup remain manager-owned.
pub async fn start_accepted(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
    prepared: Prepared,
    admission: Admission,
) -> Result<Launch> {
    start_observed(manager, ownership, session, prepared, admission, |_, _| {}).await
}

pub async fn start_observed(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
    prepared: Prepared,
    admission: Admission,
    on_open: impl FnOnce(&Journal, &Stop) + Send,
) -> Result<Launch> {
    let (send, result) = oneshot::channel();
    let (stop, work) = start_inner(
        manager,
        ownership,
        session,
        prepared,
        Some((admission, send)),
        on_open,
    )
    .await?;
    Ok(Launch {
        stop,
        work,
        accepted: Accepted { result },
    })
}

fn envelope(mut event: Value, kind: &str, run: &str) -> Result<Value> {
    event["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
    event["ts"] = json!(timestamp()?);
    event["type"] = json!(kind);
    event["run_id"] = json!(run);
    event["backend"] = json!("codex");
    event["transport"] = json!("app-server");
    Ok(event)
}
pub(super) async fn finish(
    journal: &Journal,
    run: &str,
    thread: &str,
    terminal: &Value,
    metadata: serde_json::Map<String, Value>,
) -> Result<()> {
    let stopped = terminal["stopped"] == true;
    let failed = terminal["status"] != "completed" && !stopped || !terminal["error"].is_null();
    let mut event = Value::Object(metadata);
    event["provider_thread_id"] = json!(thread);
    event["provider_turn_id"] = terminal["provider_turn_id"].clone();
    // This pump owns one native turn, never a retained autonomous goal stream.
    event["provider_initial_turn_id"] = terminal["provider_turn_id"].clone();
    if terminal["native_dispatch_skipped"] == true {
        event["native_dispatch_skipped"] = json!(true);
    }
    if terminal["interrupted_by_shutdown"] == true {
        event["interrupted_by_shutdown"] = json!(true);
    }
    event["result_text"] = terminal["result_text"].clone();
    event["stopped"] = json!(stopped);
    event["exit_code"] = if stopped {
        Value::Null
    } else {
        json!(if failed { 1 } else { 0 })
    };
    let event = envelope(event, "turn_finished", run)?;
    if let Some(message) = terminal["error"].as_str().filter(|s| !s.is_empty()) {
        let event = envelope(json!({"message":message}), "error", run)?;
        journal
            .append_wait(vec![event])
            .await
            .map_err(|_| error(503, "native run error publication unavailable"))?
            .wait()
            .await
            .map_err(|_| error(503, "native run error publication requires recovery"))?;
    }
    journal
        .append_wait(vec![event])
        .await
        .map_err(|_| error(503, "native run terminal publication unavailable"))?
        .wait()
        .await
        .map_err(|_| error(503, "native run terminal publication requires recovery"))?;
    Ok(())
}
