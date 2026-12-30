//! Desktop port forwarding is limited to authenticated, unarchived chats,
//! one TCP loopback connection per binary WebSocket.
use super::ServiceState;
use axum::{
    extract::{
        Path, RawQuery, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::HeaderMap,
    response::Response,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
const PROTOCOL: &str = "agentsdock-port-tunnel-v1";
const FRAME: usize = 1024 * 1024;
const IO: Duration = Duration::from_secs(30);
const GLOBAL: usize = 64;
const SESSION: usize = 16;
#[derive(Default)]
pub struct Registry(Mutex<HashMap<String, HashMap<uuid::Uuid, CancellationToken>>>);
struct Slot<'a> {
    registry: &'a Registry,
    id: &'a str,
    key: uuid::Uuid,
    cancel: CancellationToken,
}
impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut all = self.registry.0.lock().unwrap();
        if let Some(group) = all.get_mut(self.id) {
            group.remove(&self.key);
            if group.is_empty() {
                all.remove(self.id);
            }
        }
    }
}
impl Registry {
    pub fn retire(&self, id: &str) {
        if let Some(group) = self.0.lock().unwrap().get(id) {
            for token in group.values() {
                token.cancel();
            }
        }
    }
    fn reserve<'a>(&'a self, id: &'a str) -> Option<Slot<'a>> {
        let mut all = self.0.lock().unwrap();
        if all.values().map(HashMap::len).sum::<usize>() >= GLOBAL {
            return None;
        }
        let group = all.entry(id.to_string()).or_default();
        if group.len() >= SESSION {
            return None;
        }
        let slot = Slot {
            registry: self,
            id,
            key: uuid::Uuid::new_v4(),
            cancel: CancellationToken::new(),
        };
        group.insert(slot.key, slot.cancel.clone());
        Some(slot)
    }
    pub fn capability(&self) -> Value {
        let all = self.0.lock().unwrap();
        json!({"available":true,"required":false,"version":1,"websocket_protocol":PROTOCOL,
            "websocket_path_template":"/api/sessions/{session_id}/ports/{port}/tunnel/ws","transport":"binary_websocket",
            "destination_host":"127.0.0.1","minimum_port":1024,"maximum_port":65535,"max_active_connections":GLOBAL,
            "max_active_connections_per_session":SESSION,"max_client_frame_bytes":FRAME,
            "active_sessions":all.len(),"active_connections":all.values().map(HashMap::len).sum::<usize>()})
    }
}
fn authorized(token: &str, headers: &HeaderMap, query: &str, p: &[&str]) -> bool {
    ![
        "authorization",
        "cookie",
        "x-agentsdock-token",
        "x-zenithdock-token",
    ]
    .iter()
    .any(|h| headers.contains_key(*h))
        && !form_urlencoded::parse(query.as_bytes()).any(|(k, _)| k.eq_ignore_ascii_case("token"))
        && p.iter()
            .filter(|p| p.to_ascii_lowercase().starts_with("agentsdock-token."))
            .count()
            == 1
        && agentsdock_identity::websocket_token_subprotocol(token, p)
            .is_some_and(|v| !v.contains('='))
}
pub async fn upgrade(
    State(s): State<Arc<ServiceState>>,
    Path((id, port)): Path<(String, String)>,
    headers: HeaderMap,
    RawQuery(q): RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    let p = headers
        .get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(str::trim)
        .collect::<Vec<_>>();
    let ok = authorized(&s.token, &headers, q.as_deref().unwrap_or(""), &p);
    let protocol = p.iter().filter(|v| **v == PROTOCOL).count() == 1;
    let ws = if protocol {
        ws.protocols([PROTOCOL])
    } else {
        ws
    };
    ws.max_message_size(FRAME + 1)
        .on_upgrade(move |mut socket| async move {
            let result = if !ok || !s.native_desktop_preview {
                Err((4401, "Authentication required"))
            } else if !protocol {
                Err((4406, "Port tunnel protocol required"))
            } else if let Some(n) = port.parse::<u16>().ok().filter(|n| {
                *n >= 1024 && port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
            }) {
                bridge(&s, &id, n, &mut socket).await
            } else {
                Err((4400, "Invalid loopback port"))
            };
            if let Err((code, reason)) = result {
                let _ = timeout(
                    Duration::from_secs(2),
                    super::session_events::close(&mut socket, code, reason),
                )
                .await;
            }
        })
}
type Failure = (u16, &'static str);
const STOP: Failure = (4409, "Chat closed");
const LOST: Failure = (1011, "Tunnel disconnected");
async fn check(s: &ServiceState, id: &str) -> Result<(), Failure> {
    let _guard = s
        .turn_receipts
        .as_ref()
        .ok_or(STOP)?
        .lifecycle(id)
        .await
        .map_err(|_| STOP)?;
    if s.events.closed() || s.ownership.validate().is_err() {
        return Err(STOP);
    }
    let rows = s.sessions.snapshot().await.map_err(|_| STOP)?;
    let row = rows.records.get(id).ok_or((4404, "Chat not found"))?;
    if row["archived"] == true {
        return Err(STOP);
    }
    Ok(())
}
async fn bridge(s: &ServiceState, id: &str, port: u16, ws: &mut WebSocket) -> Result<(), Failure> {
    let slot = s
        .tunnels
        .reserve(id)
        .ok_or((4429, "Tunnel connection limit reached"))?;
    let forward = async {
        check(s, id).await?;
        let mut tcp = timeout(
            Duration::from_secs(5),
            TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or((4502, "Loopback service unavailable"))?;
        check(s, id).await?;
        let mut bytes = vec![0; 65536];
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                _=tick.tick()=>if s.events.closed()||s.ownership.validate().is_err(){return Err(STOP)},
                msg=ws.recv()=>match msg {
                    Some(Ok(Message::Binary(data)))=>{
                        if data.len()>FRAME{return Err((4400,"Tunnel frame too large"))}
                        timeout(IO,tcp.write_all(&data)).await.map_err(|_|LOST)?.map_err(|_|LOST)?;
                    }
                    Some(Ok(Message::Text(_)))=>return Err((4406,"Binary frames required")),
                    Some(Ok(Message::Ping(_)|Message::Pong(_)))=>(),
                    _=>return Ok(())
                },
                result=tcp.read(&mut bytes)=>{
                    let n=result.map_err(|_|LOST)?;
                    if n==0{return Err((1000,"Loopback service closed"))}
                    timeout(IO,ws.send(Message::Binary(bytes[..n].to_vec().into()))).await.map_err(|_|LOST)?.map_err(|_|LOST)?;
                }
            }
        }
    };
    tokio::select! {biased;_=slot.cancel.cancelled()=>Err(STOP),result=forward=>result}
}
#[test]
fn strict_auth_and_slot_lifecycle() {
    let p = [PROTOCOL, "agentsdock-token.YWJj"];
    let h = HeaderMap::new();
    assert!(authorized("abc", &h, "", &p));
    assert!(!authorized("abc", &h, "ToKeN=", &p));
    assert!(!authorized("abc", &h, "", &[p[1], p[1]]));
    assert!(!authorized("abc", &h, "", &["agentsdock-token.YWJj="]));
    let r = Registry::default();
    let slots = (0..SESSION)
        .map(|_| r.reserve("a").unwrap())
        .collect::<Vec<_>>();
    assert!(r.reserve("a").is_none());
    r.retire("a");
    assert!(slots.iter().all(|s| s.cancel.is_cancelled()));
    drop(slots);
    assert_eq!(r.capability()["active_sessions"], 0);
}
