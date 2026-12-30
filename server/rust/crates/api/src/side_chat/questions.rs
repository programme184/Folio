//! Request/response side questions use ephemeral forks. No writes to the
//! synchronized chat or the main turn journal.
use super::*;
use agentsdock_execution::codex::idle::BorrowKind;
use axum::{
    http::{HeaderValue, header},
    response::{IntoResponse, Response},
    routing::post,
};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, watch};
const TTL: Duration = Duration::from_secs(600);
type Key = (String, String);
type Reply = Result<Value>;
struct Waiter<'a>(&'a Questions, Key);
impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        let Ok(mut registry) = self.0.0.lock() else {
            return;
        };
        if let Some(r) = registry.receipts.get_mut(&self.1) {
            r.waiters = r.waiters.saturating_sub(1);
            if r.waiters == 0 && r.expires.is_none() {
                r.token.cancel();
            }
        }
    }
}
struct Receipt {
    waiters: usize,
    chat: String,
    hash: String,
    token: CancellationToken,
    expires: Option<Instant>,
    answer: watch::Receiver<Option<Reply>>,
}
struct Request {
    body: Value,
    token: CancellationToken,
    reply: watch::Sender<Option<Reply>>,
}
struct Chat {
    send: mpsc::Sender<Request>,
    closed: CancellationToken,
    last: Option<String>,
    busy: bool,
    expires: Instant,
}
#[derive(Default)]
pub struct Questions(Mutex<Registry>);
#[derive(Default)]
struct Registry {
    chats: HashMap<Key, Chat>,
    receipts: HashMap<Key, Receipt>,
    closed: HashMap<Key, Instant>,
}
impl Registry {
    fn prune(&mut self) {
        let now = Instant::now();
        self.receipts
            .retain(|_, r| r.expires.is_none_or(|t| t > now));
        self.closed.retain(|_, until| *until > now);
        self.chats.retain(|_, c| c.busy || c.expires > now);
    }
    fn close(&mut self, key: Key) {
        if let Some(chat) = self.chats.remove(&key) {
            chat.closed.cancel();
        }
        for ((id, _), r) in &mut self.receipts {
            if id == &key.0 && r.chat == key.1 {
                r.token.cancel()
            }
        }
        self.closed.insert(key, Instant::now() + TTL);
    }
}
impl Questions {
    pub(crate) fn busy(&self) -> bool {
        self.0.lock().map_or(true, |r| {
            r.chats.values().any(|c| c.busy) || r.receipts.values().any(|r| r.expires.is_none())
        })
    }
    pub(crate) fn retire(&self, id: &str) {
        let mut registry = self.0.lock().unwrap();
        let keys = registry
            .chats
            .keys()
            .filter(|k| k.0 == id)
            .cloned()
            .collect::<Vec<_>>();
        for key in keys {
            registry.close(key)
        }
    }
}
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/sessions/{id}/side-questions", post(ask))
        .route(
            "/api/sessions/{id}/side-questions/{request}",
            delete(cancel),
        )
        .route("/api/sessions/{id}/side-chats/{chat}", delete(close))
}
fn respond(result: Reply) -> Response {
    let mut res = result.map(Json).into_response();
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}
fn cancelled() -> Error {
    err(409, "Side question cancelled")
}
fn expired() -> Error {
    err(410, "Side chat expired. Start a new side conversation.")
}
fn failed() -> Error {
    err(502, "Codex could not answer the side question")
}
async fn ask(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(mut body): Json<Value>,
) -> Response {
    let result = async {
        if !s.native_desktop_preview || !identifier(&id) {
            return Err(invalid());
        }
        if let Some(h) = body.as_object_mut().ok_or_else(invalid)?.remove("history") {
            if !h.as_array().is_some_and(Vec::is_empty) {
                return Err(err(
                    409,
                    "Native side questions cannot replay copied history",
                ));
            }
        }
        if !body["side_chat_id"].is_string() {
            return Err(err(409, "Native side chat ID required"));
        }
        validate(&body)?;
        let gate = s
            .turn_receipts
            .as_ref()
            .ok_or_else(|| storage(()))?
            .lifecycle(&id)
            .await
            .map_err(storage)?;
        if !s
            .sessions
            .snapshot()
            .await
            .map_err(storage)?
            .records
            .contains_key(&id)
        {
            return Err(err(404, "Chat not found"));
        }
        let (mut rx, _waiter) = submit(&s, id, body)?;
        drop(gate);
        let reply = rx
            .wait_for(Option::is_some)
            .await
            .map_err(|_| failed())?
            .clone();
        reply.ok_or_else(failed)?
    }
    .await;
    respond(result)
}
fn submit(
    s: &Arc<ServiceState>,
    id: String,
    body: Value,
) -> Result<(watch::Receiver<Option<Reply>>, Waiter<'_>)> {
    let req = body["request_id"].as_str().ok_or_else(invalid)?.to_owned();
    let chat = body["side_chat_id"]
        .as_str()
        .ok_or_else(invalid)?
        .to_owned();
    let key = (id.clone(), chat.clone());
    let hash = digest(&body.to_string());
    let mut registry = s.questions.0.lock().map_err(storage)?;
    registry.prune();
    if let Some(r) = registry.receipts.get_mut(&(id.clone(), req.clone())) {
        if r.token.is_cancelled() {
            return Err(cancelled());
        }
        if hash != r.hash {
            return Err(stale());
        }
        r.waiters += 1;
        return Ok((r.answer.clone(), Waiter(&s.questions, (id, req))));
    }
    if registry.closed.contains_key(&key) {
        return Err(expired());
    }
    if registry.receipts.len() >= 512 {
        return Err(err(429, "Too many side questions"));
    }
    if !registry.chats.contains_key(&key) {
        if !body["after_request_id"].is_null() {
            return Err(expired());
        }
        if registry.chats.len() >= 32 {
            return Err(err(429, "Too many open side chats"));
        }
        let (send, rx) = mpsc::channel(1);
        let closed = CancellationToken::new();
        tokio::spawn(worker(Arc::downgrade(s), key.clone(), rx));
        registry.chats.insert(
            key.clone(),
            Chat {
                send,
                closed,
                last: None,
                busy: false,
                expires: Instant::now() + TTL,
            },
        );
    }
    let c = registry.chats.get_mut(&key).unwrap();
    if c.busy || c.last.as_deref() != body["after_request_id"].as_str() {
        return Err(stale());
    }
    let token = c.closed.child_token();
    let (reply, answer) = watch::channel(None);
    c.send
        .try_send(Request {
            body,
            reply,
            token: token.clone(),
        })
        .map_err(|_| expired())?;
    c.busy = true;
    registry.receipts.insert(
        (id.clone(), req.clone()),
        Receipt {
            waiters: 1,
            chat,
            hash,
            token,
            answer: answer.clone(),
            expires: None,
        },
    );
    Ok((answer, Waiter(&s.questions, (id, req))))
}
async fn cancel(State(s): State<Arc<ServiceState>>, Path((id, req)): Path<Key>) -> Response {
    if !identifier(&id) || !identifier(&req) {
        return respond(Err(invalid()));
    }
    let status = {
        let mut registry = s.questions.0.lock().unwrap();
        registry.prune();
        let key = (id, req.clone());
        if let Some(r) = registry.receipts.get(&key) {
            r.token.cancel();
            "cancelled"
        } else {
            if registry.receipts.len() >= 512 {
                return respond(Err(err(429, "Too many side questions")));
            }
            let token = CancellationToken::new();
            token.cancel();
            registry.receipts.insert(
                key,
                Receipt {
                    token,
                    chat: String::new(),
                    hash: String::new(),
                    expires: Some(Instant::now() + TTL),
                    waiters: 0,
                    answer: watch::channel(None).1,
                },
            );
            "not_found"
        }
    };
    respond(Ok(json!({"request_id":req,"status":status})))
}
async fn close(State(s): State<Arc<ServiceState>>, Path((id, chat)): Path<Key>) -> Response {
    if !identifier(&id) || !identifier(&chat) {
        return respond(Err(invalid()));
    }
    let mut registry = s.questions.0.lock().unwrap();
    registry.prune();
    if registry.closed.len() >= 1024 && !registry.chats.contains_key(&(id.clone(), chat.clone())) {
        return respond(Err(err(429, "Too many closed chats")));
    }
    registry.close((id, chat.clone()));
    respond(Ok(json!({"side_chat_id":chat,"status":"closed"})))
}
async fn worker(weak: std::sync::Weak<ServiceState>, key: Key, mut rx: mpsc::Receiver<Request>) {
    let mut fork = None;
    let id = &key.0;
    loop {
        // Closing drops the sole sender and cancels its child tokens. Drain
        // an already accepted request so its waiters get a cancellation
        // and its receipt acquires an expiry, even before the first poll.
        let msg = match tokio::time::timeout(TTL, rx.recv()).await {
            Ok(Some(v)) => v,
            Ok(None) => break,
            Err(_) => {
                let Some(s) = weak.upgrade() else { break };
                let mut registry = s.questions.0.lock().unwrap();
                // Serialize the final empty check with submit. A replacement
                // worker may already own the key after an idle eviction.
                match rx.try_recv() {
                    Ok(v) => v,
                    Err(mpsc::error::TryRecvError::Disconnected) => break,
                    Err(mpsc::error::TryRecvError::Empty) => {
                        registry.chats.remove(&key);
                        break;
                    }
                }
            }
        };
        let Some(s) = weak.upgrade() else { break };
        let req = msg.body["request_id"].as_str().unwrap().to_owned();
        let result = async {
            if msg.token.is_cancelled() {
                return Err(cancelled());
            }
            let row = s
                .sessions
                .snapshot()
                .await
                .map_err(storage)?
                .records
                .get(id)
                .cloned()
                .ok_or_else(|| err(404, "Chat not found"))?;
            if row["archived"] == true || row["backend"] != "codex" {
                return Err(err(409, "Requires an active Codex chat"));
            }
            let parent = agentsdock_sessions::provider_settings::restoration_parent(&row, "codex")
                .ok_or_else(|| err(409, "Start the main conversation first"))?;
            let (mut params, overrides) = provider::settings(&row, &Value::Null, &msg.body);
            if fork.is_none() {
                let lease = s
                    .codex_manager
                    .as_ref()
                    .ok_or_else(failed)?
                    .acquire(id, BorrowKind::SideChat)
                    .await
                    .map_err(|_| failed())?;
                let runtime = lease.runtime().map_err(|_| failed())?;
                params
                    .as_object_mut()
                    .unwrap()
                    .remove("deferGoalContinuation");
                params["ephemeral"] = json!(true);
                let thread = runtime
                    .fork_thread(&parent, params, None)
                    .await
                    .map_err(|_| err(503, "Could not create temporary fork"))?;
                if thread == parent {
                    return Err(failed());
                }
                // A temporary fork belongs to this worker until unsubscribe.
                // Claim its exact ledger entry before thread/read or turn/start.
                provider::adopt(&s, &row, &thread)
                    .await
                    .map_err(|_| err(503, "Could not claim temporary fork"))?;
                fork = Some((lease, parent.clone(), thread));
            }
            let (lease, original, thread) = fork.as_ref().unwrap();
            if original != &parent {
                return Err(expired());
            }
            let runtime = lease.runtime().map_err(|_| failed())?;
            if msg.token.is_cancelled() {
                return Err(cancelled());
            }
            let meta = runtime
                .read_thread(thread, false)
                .await
                .map_err(|_| err(503, "Could not inspect temporary fork"))?;
            if meta["ephemeral"] != true || !meta["path"].is_null() {
                return Err(err(503, "Codex did not confirm a temporary fork"));
            }
            let answer = provider::answer(
                runtime,
                thread,
                &msg.body,
                overrides.clone(),
                &msg.token,
                None,
            )
            .await
            .map_err(|_| failed())?;
            let mut v = json!({"session_id":id,"request_id":req,"backend":"codex","answer":answer});
            for k in ["model", "effort"] {
                if overrides[k].is_string() {
                    v[k] = overrides[k].clone()
                }
            }
            Ok(v)
        }
        .await;
        let mut registry = s.questions.0.lock().unwrap();
        let result = if msg.token.is_cancelled() {
            Err(cancelled())
        } else {
            result
        };
        let until = Instant::now() + TTL;
        if let Some(r) = registry.receipts.get_mut(&(id.clone(), req.clone())) {
            r.expires = Some(until)
        }
        let success = result.is_ok();
        msg.reply.send_replace(Some(result));
        if rx.is_closed() {
            break;
        }
        if !success {
            registry.chats.remove(&key);
            registry.closed.insert(key.clone(), until);
            break;
        }
        if let Some(c) = registry.chats.get_mut(&key) {
            c.last = Some(req);
            c.busy = false;
            c.expires = until;
        }
    }
    if let Some((lease, _, thread)) = fork
        && let Ok(runtime) = lease.runtime()
    {
        let _ = runtime.unsubscribe_thread(&thread).await;
    }
}
