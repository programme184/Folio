//! Bounded authenticated application-event stream. Subscription precedes its
//! committed catch-up snapshot, and live duplicates never advance the cursor.
use super::{ServiceState, session_facts};
use agentsdock_sessions::application_events;
use axum::{
    Router,
    extract::{
        Path, State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket},
    },
    http::HeaderMap,
    response::Response,
    routing::get,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::{Semaphore, broadcast};

#[derive(Clone)]
pub struct Hub {
    sender: broadcast::Sender<Arc<Value>>,
    slots: Arc<Semaphore>,
    native: Arc<
        std::sync::Mutex<
            std::collections::HashMap<String, std::sync::Weak<std::sync::atomic::AtomicU64>>,
        >,
    >,
}
impl Default for Hub {
    fn default() -> Self {
        let (sender, _) = broadcast::channel(1024);
        Self {
            sender,
            slots: Arc::new(Semaphore::new(64)),
            native: Default::default(),
        }
    }
}
impl Hub {
    pub(crate) fn closed(&self) -> bool {
        self.slots.is_closed()
    }
    pub(crate) fn publish(&self, event: Value) {
        let _ = self.sender.send(Arc::new(event));
    }
    pub(crate) fn track_native(&self, id: String, tip: &Arc<std::sync::atomic::AtomicU64>) {
        let mut native = self.native.lock().expect("native stream cursors");
        native.retain(|_, tip| tip.strong_count() > 0);
        native.insert(id, Arc::downgrade(tip));
    }
    pub(crate) fn active_tip(&self, id: &str) -> Option<Arc<std::sync::atomic::AtomicU64>> {
        self.native
            .lock()
            .expect("native stream cursors")
            .get(id)?
            .upgrade()
    }
    pub fn close(&self) {
        self.slots.close();
        let _ = self
            .sender
            .send(Arc::new(json!({"type":"_native_shutdown"})));
    }
}

pub fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/sessions/{session_id}/events", get(upgrade))
        .route("/api/emergency-alerts/events", get(emergency))
}
async fn emergency(
    State(s): State<Arc<ServiceState>>,
    headers: HeaderMap,
    q: axum::extract::RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    const NAME: &str = "agentsdock-emergency-v1";
    let requested = headers
        .get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(','))
        .any(|s| s.trim() == NAME);
    let (authorized, ws, _) = authenticate(&s.token, &headers, q, ws, NAME);
    ws.on_upgrade(move|mut socket|async move{
 if !authorized{return close(&mut socket,4401,"unauthorized").await}
 if !requested{return close(&mut socket,4406,"unsupported protocol").await}
 let Ok(_slot)=s.events.slots.clone().try_acquire_owned() else{return close(&mut socket,1013,"busy").await};
 let mut rx=s.events.sender.subscribe();
 let Ok(server)=super::search::identity(&s) else{return close(&mut socket,1011,"identity unavailable").await};
 let Ok(rows)=s.sessions.snapshot().await else{return close(&mut socket,1011,"registry unavailable").await};
 let mut sessions=Vec::new();
 for row in agentsdock_sessions::ordering::sorted(rows.records.values().map(|r|r.as_ref())){
 if row["_fork_initializing"]==true||!super::native_turn_events::enabled(&s,row){continue}
 let Some(id)=row["id"].as_str()else{continue};
 if let Some(summary)=super::alerts::summary(&s,id).await && summary["unacknowledged_emergency_count"]!=0{sessions.push(summary)}
 }
 if !send(&mut socket,&json!({"type":"emergency_snapshot","server_identity":server,"sessions":sessions})).await{return}
 loop{tokio::select!{
 msg=socket.recv()=>if matches!(msg,None|Some(Err(_))|Some(Ok(Message::Close(_)))){return},
 event=rx.recv()=>{
 let Ok(event)=event else{return close(&mut socket,1013,"reconnect for snapshot").await};
 let key=match event["type"].as_str(){
 Some("_native_shutdown")=>return close(&mut socket,1001,"shutdown").await,
 Some("_emergency_projection")=>&event["chat"],
 Some("emergency_alert_raised"|"session_deleted")=>&event["session_id"],
 _=>continue};
 let Some(id)=key.as_str()else{continue};
 let packet=if event["type"]=="session_deleted"{json!({"type":"emergency_removed","server_identity":server,"session_id":id})}
 else if let Some(v)=super::alerts::summary(&s,id).await{json!({"type":"emergency_changed","server_identity":server,"session":v})}
 else{return close(&mut socket,1013,"alert state unavailable").await};
 if !send(&mut socket,&packet).await{return}
 }
 }}
 })
}

async fn upgrade(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    query: axum::extract::RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    let (authorized, ws, query) =
        authenticate(&state.token, &headers, query, ws, "agentsdock-events-v1");
    let after = query
        .get("after")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let liveness = query.get("liveness").is_some_and(|value| value == "true");
    ws.on_upgrade(move |mut socket| async move {
        if !authorized { close(&mut socket,4401,"unauthorized").await; return; }
        if state.ownership.validate().is_err() { close(&mut socket,1012,"state ownership changed").await; return; }
        let Ok(_slot) = state.events.slots.clone().try_acquire_owned() else { close(&mut socket,1013,"event stream capacity unavailable").await; return; };
        // Capture every publication racing the snapshot. Never register only
        // after streaming history, which could silently leave a delivery hole.
        let mut subscription = state.events.sender.subscribe();
        let Ok(snapshot) = state.sessions.snapshot().await else { close(&mut socket,1011,"session registry unavailable").await; return; };
        let Some(row) = snapshot.records.get(&id) else { close(&mut socket,4404,"session not found").await; return; };
        super::local_sessions::maintenance::schedule(&state,&id,row,false);
        let native = super::native_turn_events::enabled(&state, row);
        let journal = if native {
            {
                let Some(journal) = super::native_turn_events::snapshot(&state, &id, after).await else {
                    close(&mut socket,1013,"native event snapshot unavailable; reconnect").await; return;
                };
                journal.events
            }
        } else {
            let Ok(journal) = application_events::Store::open(&state.state_directory).and_then(|store| store.read(row)) else { close(&mut socket,1011,"native event facts unavailable").await; return; };
            if session_facts::for_state(&state,row,Some(!journal.is_empty()),false).await.is_none() { close(&mut socket,1011,"native runtime facts unavailable").await; return; }
            let Some(projected) = journal.iter().map(session_facts::public_event).collect::<Option<Vec<_>>>() else { close(&mut socket,1011,"event projection unavailable").await; return; };
            projected
        };
        let mut cursor = after;
        for event in journal {
            let Some(seq) = event["seq"].as_u64() else { close(&mut socket,1011,"invalid event sequence").await; return; };
            if seq <= cursor || event["type"]=="_event_sequence_checkpoint" { continue; }
            if !send(&mut socket,&event).await { return; }
            cursor = seq;
        }
        if liveness && !send(&mut socket,&status(&id,"ready")).await { return; }
        let mut heartbeat = tokio::time::interval_at(tokio::time::Instant::now()+Duration::from_secs(15),Duration::from_secs(15));
        heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                packet = subscription.recv() => {
                    let Ok(event) = packet else { close(&mut socket,1013,"event delivery fell behind; reconnect").await; return; };
                    if event["type"] == "_native_shutdown" { close(&mut socket,1012,"server restarting").await; return; }
                    if event["session_id"] != id { continue; }
                    if state.ownership.validate().is_err() { close(&mut socket,1012,"state ownership changed").await; return; }
                    if matches!(event["type"].as_str(),Some("side_chat_updated"|"timeline_pins_changed"|"provider_runtime_changed")) {
                        if !send(&mut socket,&event).await { return; }
                        continue;
                    }
                    let seq = event["seq"].as_u64().unwrap_or(0);
                    if seq <= cursor { continue; }
                    if event["type"] == "_native_gap" || seq != cursor.saturating_add(1) { close(&mut socket,1013,"event delivery gap; reconnect").await; return; }
                    if !send(&mut socket,&event).await { return; }
                    cursor = seq;
                }
                message = socket.recv() => match message {
                    Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                    _ => {},
                },
                _ = heartbeat.tick(), if liveness => {
                    if state.ownership.validate().is_err() { close(&mut socket,1012,"state ownership changed").await; return; }
                    if !send(&mut socket,&status(&id,"heartbeat")).await { return; }
                }
            }
        }
    })
}

fn status(id: &str, phase: &str) -> Value {
    json!({"type":"event_stream_status","session_id":id,"version":1,"phase":phase})
}
async fn send(socket: &mut WebSocket, value: &Value) -> bool {
    tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Text(value.to_string().into())),
    )
    .await
    .is_ok_and(|result| result.is_ok())
}
pub(super) fn authenticate(
    token: &str,
    headers: &HeaderMap,
    query: axum::extract::RawQuery,
    ws: WebSocketUpgrade,
    endpoint: &str,
) -> (
    bool,
    WebSocketUpgrade,
    std::collections::HashMap<String, String>,
) {
    let headers_vec = headers
        .iter()
        .map(|(key, value)| (key.as_str().as_bytes().to_vec(), value.as_bytes().to_vec()))
        .collect::<Vec<_>>();
    let protocols = headers
        .get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(',').map(str::trim))
        .collect::<Vec<_>>();
    let query = form_urlencoded::parse(query.0.as_deref().unwrap_or("").as_bytes())
        .into_owned()
        .collect::<std::collections::HashMap<_, _>>();
    let authorized = agentsdock_identity::websocket_authorized(
        token,
        &headers_vec,
        query.get("token").map(String::as_str),
        &protocols,
    );
    let selected = agentsdock_identity::websocket_endpoint_subprotocol(token, endpoint, &protocols)
        .map(str::to_owned);
    let ws = match selected {
        Some(protocol) => ws.protocols([protocol]),
        None => ws,
    };

    (authorized, ws, query)
}
pub(super) async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = tokio::time::timeout(
        Duration::from_secs(5),
        socket.send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        }))),
    )
    .await;
}
