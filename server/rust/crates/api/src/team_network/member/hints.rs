//! Authenticated member notifications carry cursor metadata only.
use super::*;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
const V1: &str = "agentsdock.team-mail-hints.v1";
const V2: &str = "agentsdock.team-mail-hints.v2";
const MAX: u64 = (1 << 53) - 1;
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(8);
fn tagged(v: &Value, p: &str) -> bool {
    crate::inbox::policy::valid(v.as_str().unwrap_or_default(), p)
}
fn cursor<'a>(v: &'a Value, version: u64, team: &str, kind: &str) -> Result<&'a str> {
    let object = |v: &Value, n: usize| v.as_object().is_some_and(|o| o.len() == n);
    let base = |item: &Value| {
        item["version"].as_u64() == Some(1)
            && item["team_id"] == team
            && item["through_sequence"].as_u64().is_some_and(|n| n <= MAX)
            && (if kind == "hint" {
                item["reset"] == false
            } else {
                item["reset"].is_boolean()
            })
    };
    let mail = if version == 2 {
        let b = &v["bulletin"];
        if !object(v, 3) || v["version"].as_u64() != Some(2) || !object(b, 8) || !base(b) {
            return Err(denied());
        }
        if b["through_sequence"] == 0 {
            if !["change_id", "change_kind", "message_id", "message_version"]
                .iter()
                .all(|k| b.get(*k) == Some(&Value::Null))
            {
                return Err(denied());
            }
        } else if !tagged(&b["change_id"], "bchg_")
            || !tagged(&b["message_id"], "tmsg_")
            || !matches!(
                b["change_kind"].as_str(),
                Some("created" | "revised" | "deleted")
            )
            || !b["message_version"]
                .as_u64()
                .is_some_and(|n| (1..=MAX).contains(&n))
        {
            return Err(denied());
        }
        &v["mail"]
    } else {
        v
    };
    if !object(mail, 6)
        || !base(mail)
        || !(if mail["through_sequence"] == 0 {
            mail.get("arrival_id") == Some(&Value::Null)
        } else {
            tagged(&mail["arrival_id"], "tmsg_")
        })
    {
        return Err(denied());
    }
    mail["recipient_server_id"]
        .as_str()
        .filter(|k| valid(k) && k.len() <= 128)
        .ok_or_else(denied)
}
fn active(s: &ServiceState, team: &str) -> Result<String> {
    let db = database(s, false)?.ok_or_else(denied)?;
    let (id,scopes):(String,String)=db.query_row("SELECT c.connection_id,c.scopes_json FROM client_connections c JOIN client_meta m ON m.key='active_connection_id' AND m.value=c.connection_id WHERE team_id=? AND status='connected'",[team],|r|Ok((r.get(0)?,r.get(1)?))).map_err(invalid)?;
    if !serde_json::from_str::<Vec<String>>(&scopes)
        .map_err(invalid)?
        .iter()
        .any(|k| k == "teamspace.read")
    {
        return Err(denied());
    }
    Ok(id)
}
async fn pump(s: &ServiceState, ws: &mut WebSocket, version: u64) -> Result<()> {
    let Some(Ok(Message::Text(raw))) = tokio::time::timeout(Duration::from_secs(5), ws.recv())
        .await
        .map_err(remote)?
    else {
        return Err(denied());
    };
    let mut input: Value = serde_json::from_str(&raw).map_err(invalid)?;
    let team = input["team_id"]
        .as_str()
        .filter(|k| valid(k) && k.len() <= 128)
        .ok_or_else(denied)?
        .to_owned();
    if input["version"].as_u64() != Some(version)
        || input.as_object().is_none_or(|o| o.len() != 3)
        || input.get("previous_cursor").is_none()
    {
        return Err(denied());
    }
    let previous = &mut input["previous_cursor"];
    if !previous.is_null() {
        if version == 1 && previous.is_object() && previous.get("reset").is_none() {
            previous["reset"] = json!(false)
        }
        cursor(previous, version, &team, "snapshot")?;
    }
    let id = active(s, &team)?;
    let peer = member(s, &id)?;
    let identity = crate::search::identity(s).map_err(invalid)?;
    let health = peer.check().await?;
    if health[if version == 2 {
        "mail_hints_v2_available"
    } else {
        "mail_hints_available"
    }] != true
    {
        return Err(denied());
    }
    let mut upstream = peer
        .client
        .post(format!("{}/v1/mail-hints/stream", peer.base))
        .timeout(Duration::from_secs(300))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::ACCEPT, "application/x-ndjson")
        .header(header::CONNECTION, "close")
        .body(input.to_string())
        .send()
        .await
        .map_err(remote)?;
    if upstream.status() != 200
        || upstream
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            != Some("application/x-ndjson")
        || upstream.headers().contains_key(header::TRANSFER_ENCODING)
        || upstream.headers().contains_key(header::CONTENT_LENGTH)
    {
        return Err(denied());
    }
    let stream = uuid::Uuid::new_v4().simple().to_string();
    let mut recipient = None;
    let mut line = Vec::new();
    loop {
        let chunk = tokio::select! {
            msg=ws.recv()=>match msg{Some(Ok(Message::Ping(_)|Message::Pong(_)))=>continue,_=>return Ok(())},
            part=upstream.chunk()=>part.map_err(remote)?.ok_or_else(denied)?
        };
        for c in chunk {
            if line.len() >= 4096 {
                return Err(denied());
            }
            if c != b'\n' {
                line.push(c);
                continue;
            }
            let frame: Value = serde_json::from_slice(&line).map_err(invalid)?;
            line.clear();
            let kind = if recipient.is_none() {
                "snapshot"
            } else {
                "hint"
            };
            if frame["type"] != kind
                || frame["hub_id"] != peer.expected["hub_id"]
                || frame.as_object().is_none_or(|o| o.len() != 3)
            {
                return Err(denied());
            }
            let current = cursor(&frame["cursor"], version, &team, kind)?;
            if recipient.as_deref().is_some_and(|r: &str| r != current) {
                return Err(denied());
            }
            recipient = Some(current.to_owned());
            let _guard = super::super::MEMBER_LOCK.lock().await;
            if s.events.closed() || active(s, &team)? != id {
                return Err(denied());
            }
            let live = member(s, &id)?;
            if live.base != peer.base || live.expected != peer.expected {
                return Err(denied());
            }
            let output=json!({"type":kind,"server_identity":identity,"hub_id":peer.expected["hub_id"],"stream_id":stream,"cursor":frame["cursor"]}).to_string();
            if output.len() > 4096 {
                return Err(denied());
            }
            tokio::time::timeout(
                Duration::from_secs(5),
                ws.send(Message::Text(output.into())),
            )
            .await
            .map_err(remote)?
            .map_err(remote)?;
        }
    }
}
pub(crate) async fn upgrade(
    State(s): S,
    h: HeaderMap,
    q: RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    use crate::session_events::{authenticate, close};
    let protocols = h
        .get_all(header::SEC_WEBSOCKET_PROTOCOL)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(',').map(str::trim))
        .collect::<Vec<_>>();
    let version = if protocols.contains(&V2) {
        2
    } else if protocols.contains(&V1) {
        1
    } else {
        0
    };
    let no_query = q.0.is_none();
    let (ok, ws, _) = authenticate(&s.token, &h, q, ws, if version == 2 { V2 } else { V1 });
    ws.max_message_size(4096)
        .on_upgrade(move |mut socket| async move {
            if !no_query || !ok || s.token.is_empty() {
                return close(&mut socket, 4401, "unauthorized").await;
            }
            if version == 0 {
                return close(&mut socket, 4406, "unsupported").await;
            }
            let Ok(_permit) = SLOTS.try_acquire() else {
                return close(&mut socket, 1013, "busy").await;
            };
            if pump(&s, &mut socket, version).await.is_err() {
                close(&mut socket, 1011, "stream unavailable").await
            }
        })
}
