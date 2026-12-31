//! A committed exclusion is its own recovery record until both journals acknowledge it.
use super::*;
use crate::{native_turn_events, session_creation::timestamp, turn_queue};
use rusqlite::OptionalExtension;
const READ: &str = "chat_conversation_message_read";
const DELETED: &str = "chat_conversation_message_deleted";
const CANCELLED: &str = "chat_conversation_message_cancelled";
pub(crate) const FIELDS: &[&str] = &[
    "message",
    "handoff_id",
    "cross_chat_envelope_id",
    "handoff_status",
    "handoff_action",
    "action",
    "kind",
    "handoff_authorization_kind",
    "handoff_authorization_route_id",
    "source_session_id",
    "target_session_id",
    "source_title",
    "target_title",
    "handoff_preview",
    "handoff_body_chars",
    "handoff_body_sha256",
    "handoff_body_truncated",
    "conversation_mode",
    "conversation_id",
    "message_id",
    "delivery_mode",
    "created_at",
    "received_at",
    "read_at",
    "reply_to_message_id",
    "inbox_state",
    "message_revision",
    "message_edited_by_user",
];

fn missing() -> Error {
    error(404, "mailbox message was not found")
}
pub(super) async fn with_db<T: Send + 'static>(
    s: &Arc<ServiceState>,
    work: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
) -> Result<T> {
    let state = s.clone();
    tokio::task::spawn_blocking(move || {
        state.ownership.validate().map_err(unavailable)?;
        let path = state.state_directory.join("cross_chat.sqlite3");
        if !path.try_exists().map_err(unavailable)? {
            return Err(missing());
        }
        let mut db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(unavailable)?;
        work(&mut db)
    })
    .await
    .map_err(unavailable)?
}

fn load(db: &Connection, target: &str, message: &str) -> Result<Value> {
    db.query_row("SELECT e.id,e.source_session_id,e.target_session_id,e.authorization_pair_id,e.authorization_route_id,e.body,e.target_body,e.message_revision,e.created_at,m.stored_at,m.read_at,m.in_reply_to_message_id,m.excluded_reason,e.lifecycle_status FROM cross_chat_envelopes e JOIN chat_mailbox_messages m ON m.message_id=e.id AND m.target_session_id=e.target_session_id AND m.source_session_id=e.source_session_id AND m.pair_id=e.authorization_pair_id WHERE e.id=? AND e.target_session_id=? AND e.delivery_mode='mailbox' AND e.kind='instruction' AND e.authorization_kind='configured_route'",[message,target],|row|{
        let mut result=json!({});
        for name in row.as_ref().column_names(){
            result[name]=if name=="message_revision"{json!(row.get::<_,i64>(name)?)}else{json!(row.get::<_,Option<String>>(name)?)};
        }
        Ok(result)
    }).optional().map_err(unavailable)?.ok_or_else(missing)
}

fn event(row: &Value, rows: &Records, owner: &str, cancel: bool) -> Result<Value> {
    let source = row["source_session_id"].as_str().ok_or_else(missing)?;
    let target = row["target_session_id"].as_str().ok_or_else(missing)?;
    let label = |id: &str| {
        rows.get(id)
            .map(|v| title(v))
            .unwrap_or_else(|| "Untitled chat".into())
    };
    let edited = owner == target
        && row["message_revision"].as_i64().unwrap_or(0) > 0
        && row["target_body"].is_string();
    let body = row[if edited { "target_body" } else { "body" }]
        .as_str()
        .ok_or_else(missing)?;
    let len = body.chars().count();
    Ok(
        json!({"type":if cancel{CANCELLED}else{DELETED},"id":uuid::Uuid::new_v4().simple().to_string(),"backend":"codex","ts":timestamp()?,
        "message":if cancel{"Cancelled unread agent mail."}else{"Mailbox message deleted."},"handoff_status":if cancel{"cancelled"}else{"deleted"},"handoff_action":"instruction","action":"instruction","kind":"instruction",
        "handoff_id":row["id"],"cross_chat_envelope_id":row["id"],"message_id":row["id"],"conversation_id":row["authorization_pair_id"],
        "handoff_authorization_kind":"configured_route","handoff_authorization_route_id":row["authorization_route_id"],
        "source_session_id":source,"target_session_id":target,"source_title":label(source),"target_title":label(target),
        "handoff_preview":body.chars().take(4096).collect::<String>(),"handoff_body_chars":len,"handoff_body_sha256":format!("{:x}",Sha256::digest(body.as_bytes())),"handoff_body_truncated":len>4096,
        "delivery_mode":"mailbox","conversation_mode":"async_route_v1","inbox_state":if cancel{"cancelled"}else{"deleted"},"created_at":row["created_at"],"received_at":row["stored_at"],"read_at":row["read_at"],"reply_to_message_id":row["in_reply_to_message_id"],
        "message_revision":if edited{row["message_revision"].as_i64().unwrap()}else{0},"message_edited_by_user":edited}),
    )
}
pub(super) async fn apply(
    s: Arc<ServiceState>,
    target: String,
    message: String,
    replay: bool,
    cancel: bool,
) -> Result<Value> {
    let kind = if cancel { CANCELLED } else { DELETED };
    let ack = if cancel {
        "cancelled"
    } else {
        "mailbox_deleted"
    };
    let reason = if cancel { "cancelled" } else { "deleted" };
    let (t, m) = (target.clone(), message.clone());
    let first = with_db(&s, move |db| load(db, &t, &m)).await?;
    let source = first["source_session_id"].as_str().ok_or_else(missing)?;
    if source == target {
        return Err(missing());
    }
    let mut owners = [source, target.as_str()];
    owners.sort_unstable();
    let gates = s.turn_receipts.as_ref().ok_or_else(|| unavailable(()))?;
    let _a = gates.lifecycle(owners[0]).await?;
    let _b = gates.lifecycle(owners[1]).await?;
    let rows = s.sessions.snapshot().await?.records;
    if !replay && !rows.contains_key(&target) {
        return Err(missing());
    }
    for id in owners {
        if rows
            .get(id)
            .is_some_and(|row| !native_turn_events::enabled(&s, row))
        {
            return Err(error(409, "Chat journal requires migration"));
        }
    }
    let (t, m, src) = (target.clone(), message.clone(), source.to_owned());
    let row = with_db(&s, move |db| {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(unavailable)?;
        let row = load(&tx, &t, &m)?;
        if row["source_session_id"] != src {
            return Err(missing());
        }
        if cancel && !replay {
            Mailbox::new(&tx)
                .cancel_message(&m, &timestamp()?)
                .map_err(|e| match e {
                    agentsdock_mailbox::Error::Conflict(msg) => error(409, msg),
                    _ => unavailable(e),
                })?;
        } else if row["excluded_reason"].is_null() && !replay {
            if !Mailbox::new(&tx)
                .exclude_message(&m, &t, "deleted", &timestamp()?)
                .map_err(unavailable)?
            {
                return Err(missing());
            }
        } else if row["excluded_reason"] != reason {
            return Err(missing());
        }
        tx.commit().map_err(unavailable)?;
        Ok(row)
    })
    .await?;
    if row["lifecycle_status"] != ack {
        for id in owners {
            if !rows.contains_key(id) {
                continue;
            }
            let journal = native_turn_events::snapshot_under_gate(&s, id, 0)
                .await
                .ok_or_else(|| unavailable(()))?;
            if !journal
                .events
                .iter()
                .any(|e| e["type"] == kind && e["message_id"] == message)
            {
                turn_queue::publish(&s, id, event(&row, &rows, id, cancel)?).await?;
            }
        }
        let (t, m) = (target.clone(), message.clone());
        with_db(&s,move|db|{
            if db.execute("UPDATE cross_chat_envelopes SET lifecycle_status=? WHERE target_session_id=? AND id=? AND delivery_mode='mailbox'",[ack,&t,&m]).map_err(unavailable)?!=1{return Err(missing())}
            Ok(())
        }).await?;
    }
    Ok(json!({"ok":true,"session_id":target,"message_id":message,"state":reason}))
}
pub(crate) async fn delete(
    State(s): State<Arc<ServiceState>>,
    Path((target, message)): Path<(String, String)>,
) -> Response {
    response(
        tokio::spawn(apply(s, target, message, false, false))
            .await
            .unwrap_or_else(|_| Err(unavailable(()))),
    )
}
pub(super) async fn store(s: &Arc<ServiceState>, rows: &Records, args: Value) -> Result<Value> {
    store_authorized(s, rows, args, false).await
}
pub(super) async fn store_answer(s: &Arc<ServiceState>, rows: &Records, args: Value) -> Result<Value> {
    store_authorized(s, rows, args, true).await
}
async fn store_authorized(s: &Arc<ServiceState>, rows: &Records, args: Value, answer: bool) -> Result<Value> {
    let source = args["source_session_id"]
        .as_str()
        .ok_or_else(missing)?
        .to_owned();
    let target = args["target_session_id"]
        .as_str()
        .ok_or_else(missing)?
        .to_owned();
    let run = args["source_run_id"]
        .as_str()
        .ok_or_else(missing)?
        .to_owned();
    let state = s.clone();
    let ask = args["exchange"]["initial_action"] == "request_reply";
    let t = target.clone();
    let (row, created) = tokio::task::spawn_blocking(move || {
        state.ownership.validate().map_err(unavailable)?;
        let mut db = Connection::open_with_flags(
            state.state_directory.join("cross_chat.sqlite3"),
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(unavailable)?;
        if answer {
            if args["exchange"]["automatic"] != true || !super::wake::replies(&state) {
                return Err(super::mcp::denied());
            }
        } else if !state.turn_control.tool_active(
            args["source_session_id"].as_str().ok_or_else(missing)?,
            &run,
        ) {
            return Err(super::mcp::denied());
        }
        let result = agentsdock_cross_chat::store_mail(&mut db, &args, &timestamp()?).map_err(
            |e| match e {
                agentsdock_cross_chat::Error::Rule { status, detail, .. } => error(status, detail),
                _ => unavailable(()),
            },
        )?;
        let id = result[0]["id"].as_str().ok_or_else(missing)?;
        Ok((load(&db, &t, id)?, result[1] == true))
    })
    .await
    .map_err(unavailable)??;
    register(s, rows, &source, &target, &row).await?;
    let wake = super::wake::enabled(s) && (ask || !super::wake::replies(s));
    if wake && row["excluded_reason"].is_null() && row["read_at"].is_null() {
        turn_queue::wake(s.clone(), target.clone());
    }
    Ok(
        json!({"ok":true,"accepted":true,"route_id":row["authorization_route_id"],"action":if ask {"request_reply"} else {"instruction"},"mode":"async_route_v1",
        "message_id":row["id"],"created":created,"duplicate":!created,"execution_started":false,
        "state":if row["excluded_reason"].is_string(){row["excluded_reason"].as_str().unwrap_or("cancelled")}else if row["read_at"].is_string(){"read"}else{"unread"},
        "status":"stored","delivery_mode":"mailbox"}),
    )
}
async fn register(
    s: &Arc<ServiceState>,
    rows: &Records,
    source: &str,
    target: &str,
    row: &Value,
) -> Result<()> {
    if row["lifecycle_status"] != "mailbox_registration_pending"
        || !row["excluded_reason"].is_null()
    {
        return Ok(());
    }
    if row["source_session_id"] != source || row["target_session_id"] != target {
        return Err(missing());
    }
    for (id, kind, status, msg) in [
        (
            source,
            "chat_conversation_message_registered",
            "stored",
            "Agent mail stored.",
        ),
        (
            target,
            "chat_conversation_message_received",
            "unread",
            "Agent mail received.",
        ),
    ] {
        if !rows.contains_key(id) {
            continue;
        }
        let journal = native_turn_events::snapshot_under_gate(s, id, 0)
            .await
            .ok_or_else(|| unavailable(()))?;
        if !journal
            .events
            .iter()
            .any(|e| e["type"] == kind && e["message_id"] == row["id"])
        {
            let mut e = event(row, rows, id, false)?;
            e["type"] = json!(kind);
            e["message"] = json!(msg);
            e["handoff_status"] = json!(status);
            e["inbox_state"] = json!(if row["read_at"].is_string() {
                "read"
            } else {
                "unread"
            });
            turn_queue::publish(s, id, e).await?;
        }
    }
    let id = row["id"].as_str().ok_or_else(missing)?.to_owned();
    with_db(s,move|db|{
        db.execute("UPDATE cross_chat_envelopes SET lifecycle_status='mailbox_received' WHERE id=? AND lifecycle_status='mailbox_registration_pending'",[id]).map_err(unavailable)?;
        Ok(())
    }).await
}
async fn recover_registration(s: &Arc<ServiceState>) -> Result<()> {
    let pending=with_db(s,|db|{
        let mut q=db.prepare("SELECT source_session_id,target_session_id,id FROM cross_chat_envelopes WHERE lifecycle_status='mailbox_registration_pending' AND delivery_mode='mailbox'").map_err(unavailable)?;
        q.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).map_err(unavailable)?.collect::<rusqlite::Result<Vec<_>>>().map_err(unavailable)
    }).await?;
    for (src, tgt, id) in pending {
        if src == tgt {
            continue;
        }
        let mut owners = [&src, &tgt];
        owners.sort_unstable();
        let gates = s.turn_receipts.as_ref().ok_or_else(|| unavailable(()))?;
        let _a = gates.lifecycle(owners[0]).await?;
        let _b = gates.lifecycle(owners[1]).await?;
        let t = tgt.clone();
        let row = with_db(s, move |db| load(db, &t, &id)).await?;
        register(s, &s.sessions.snapshot().await?.records, &src, &tgt, &row).await?;
    }
    Ok(())
}
// Both participants' lifecycle guards must be held in sorted order.
// Keep SQLite pending until both journals have committed. Replays can
// recover one missing side without emitting a second receipt on the other.
pub(super) async fn publish_reads(
    s: &Arc<ServiceState>,
    source: &str,
    target: &str,
    messages: &[Value],
) -> Result<()> {
    if messages.is_empty() {
        return Ok(());
    }
    let rows = s.sessions.snapshot().await?.records;
    let allowed = peers(&rows, target);
    let ids = messages
        .iter()
        .map(|m| {
            m["message_id"]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(missing)
        })
        .collect::<Result<Vec<_>>>()?;
    let tgt = target.to_owned();
    let read = with_db(s, move |db| {
        ids.iter()
            .map(|id| load(db, &tgt, id))
            .collect::<Result<Vec<_>>>()
    })
    .await?;
    let mut ready = Vec::new();
    for row in read {
        if row["source_session_id"] != source || !row["read_at"].is_string() {
            return Err(missing());
        }
        if row["excluded_reason"].is_null()
            && allowed
                .get(row["authorization_pair_id"].as_str().unwrap_or(""))
                .is_some_and(|p| p == source)
        {
            register(s, &rows, source, target, &row).await?;
            ready.push(row)
        }
    }
    if ready.is_empty() {
        return Ok(());
    }
    for id in [source, target] {
        let snapshot = native_turn_events::snapshot_under_gate(s, id, 0)
            .await
            .ok_or_else(|| unavailable(()))?;
        let mut batch = Vec::new();
        for row in &ready {
            if snapshot
                .events
                .iter()
                .any(|e| e["type"] == READ && e["message_id"] == row["id"])
            {
                continue;
            }
            let mut e = event(row, &rows, id, false)?;
            e["type"] = json!(READ);
            e["message"] = json!("The receiving agent read this message.");
            e["handoff_status"] = json!("read");
            e["inbox_state"] = json!("read");
            e["ts"] = row["read_at"].clone();
            batch.push(e);
        }
        if !batch.is_empty() {
            turn_queue::publish_batch(s, id, batch).await?;
        }
    }
    with_db(s, move |db| {
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(unavailable)?;
        for row in ready {
            Mailbox::new(&tx)
                .mark_read_event_published(row["id"].as_str().ok_or_else(missing)?)
                .map_err(unavailable)?;
        }
        tx.commit().map_err(unavailable)
    })
    .await
}
async fn recover_reads(s: &Arc<ServiceState>) -> Result<()> {
    let gates = s.turn_receipts.as_ref().ok_or_else(missing)?;
    let mut after = 0i64;
    loop {
        let pending=with_db(s,move|db|{
 let mut stmt=db.prepare("SELECT mailbox_seq,source_session_id,target_session_id,message_id FROM chat_mailbox_messages WHERE mailbox_seq>? AND read_at IS NOT NULL AND read_event_published=0 AND excluded_at IS NULL ORDER BY mailbox_seq LIMIT 25").map_err(unavailable)?;
 stmt.query_map([after],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).map_err(unavailable)?.collect::<rusqlite::Result<Vec<_>>>().map_err(unavailable)
 }).await?;
        if pending.is_empty() {
            return Ok(());
        }
        let mut pairs: HashMap<(String, String), Vec<Value>> = HashMap::new();
        for (n, src, tgt, id) in pending {
            after = n;
            if src != tgt {
                pairs
                    .entry((src, tgt))
                    .or_default()
                    .push(json!({"message_id":id}));
            }
        }
        for ((src, tgt), messages) in pairs {
            let mut ids = [src.as_str(), tgt.as_str()];
            ids.sort_unstable();
            let _a = gates.lifecycle(ids[0]).await?;
            let _b = gates.lifecycle(ids[1]).await?;
            if publish_reads(s, &src, &tgt, &messages).await.is_err() {
                eprintln!("Mailbox read receipt recovery pending")
            }
        }
    }
}
pub async fn recover(s: &Arc<ServiceState>) {
    if !s.native_desktop_preview || !s.state_directory.join("cross_chat.sqlite3").exists() {
        return;
    }
    if super::policy::retire(s).await.is_err() {
        eprintln!("Route revocation recovery pending")
    }
    if recover_registration(s).await.is_err() {
        eprintln!("Mailbox registration pending")
    }
    if recover_reads(s).await.is_err() {
        eprintln!("Mailbox read recovery pending")
    }
    if super::cancellation::recover(s).await.is_err() {
        eprintln!("Cross-chat recovery pending")
    }
    let pending=with_db(s,|db|{
        let mut q=db.prepare("SELECT m.target_session_id,m.message_id,m.excluded_reason FROM chat_mailbox_messages m JOIN cross_chat_envelopes e ON m.message_id=e.id WHERE ((m.excluded_reason='deleted' AND e.lifecycle_status!='mailbox_deleted') OR (m.excluded_reason='cancelled' AND e.status='cancelled' AND e.lifecycle_status!='cancelled')) AND e.delivery_mode='mailbox' ORDER BY m.mailbox_seq").map_err(unavailable)?;
        q.query_map([],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,String>(2)?))).map_err(unavailable)?.collect::<rusqlite::Result<Vec<_>>>().map_err(unavailable)
    }).await;
    let Ok(pending) = pending else {
        eprintln!("Mailbox recovery unavailable");
        return;
    };
    for (target, message, reason) in pending {
        if apply(s.clone(), target, message, true, reason == "cancelled")
            .await
            .is_err()
        {
            eprintln!("Mailbox deletion pending recovery")
        }
    }
}
