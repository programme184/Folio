//! Desktop projections. Source instructions, internal lease keys and receipt
//! identifiers must never be copied from the private ledger into API output.
use super::*;
use agentsdock_cross_chat as ledger;
fn select(row: &Value, keys: &str) -> Value {
    Value::Object(
        keys.split_whitespace()
            .map(|key| (key.to_string(), row[key].clone()))
            .collect(),
    )
}
pub(super) fn envelope(row: &Value, rows: &Records, include_body: bool) -> Value {
    let mut out = select(
        row,
        "id kind source_session_id source_run_id target_session_id action authorization_kind authorization_route_id status queued_id queue_position target_run_id error created_at updated_at",
    );
    let body = row["body"].as_str().unwrap_or_default();
    if include_body {
        out["body"] = json!(body);
        out["body_chars"] = json!(body.chars().count());
        out["body_sha256"] = json!(format!("{:x}", Sha256::digest(body.as_bytes())));
    }
    if row["authorization_kind"] == "configured_route"
        && row["kind"] == "instruction"
        && row["authorization_pair_id"]
            .as_str()
            .is_some_and(|v| policy::valid(v, "pair_"))
    {
        out["conversation_mode"] = json!("async_route_v1");
        out["conversation_id"] = row["authorization_pair_id"].clone();
        out["message_id"] = row["id"].clone();
        for (field, owner) in [
            ("source_title", "source_session_id"),
            ("target_title", "target_session_id"),
        ] {
            out[field] = json!(
                rows.get(row[owner].as_str().unwrap_or(""))
                    .map(|v| title(v))
                    .unwrap_or_else(|| "Untitled chat".into())
            )
        }
        if row["delivery_mode"] == "mailbox" {
            out["delivery_mode"] = json!("mailbox");
            out["received_at"] = row["stored_at"]
                .as_str()
                .map_or_else(|| row["created_at"].clone(), |v| json!(v));
            out["read_at"] = row["read_at"].clone();
            out["reply_to_message_id"] = row["reply_to_message_id"].clone();
            out["inbox_state"] = json!(if row["excluded_reason"] == "deleted" {
                "deleted"
            } else if truth(&row["excluded_reason"]) || row["status"] == "cancelled" {
                "cancelled"
            } else if truth(&row["read_at"]) {
                "read"
            } else {
                "unread"
            });
        }
        if include_body {
            let edited =
                row["message_revision"].as_i64().unwrap_or(0) > 0 && row["target_body"].is_string();
            out["target_body"] = if edited {
                row["target_body"].clone()
            } else {
                json!(body)
            };
            out["message_revision"] = if edited {
                row["message_revision"].clone()
            } else {
                json!(0)
            };
            out["message_edited_by_user"] = json!(edited);
        }
    }
    out
}
fn exchange(row: &Value, legs: Vec<Value>) -> Value {
    let mut out = select(
        row,
        "id requester_session_id responder_session_id authorization_source_run_id authorization_kind authorization_route_id initial_action status max_legs used_legs active_leg_id expires_at error_code error created_at updated_at",
    );
    out["remaining_legs"] = json!(
        row["max_legs"]
            .as_u64()
            .unwrap_or(0)
            .saturating_sub(row["used_legs"].as_u64().unwrap_or(0))
    );
    out["legs"]=Value::Array(legs.iter().map(|leg|{
        let mut v=select(leg,"id exchange_id parent_leg_id ordinal source_session_id source_run_id target_session_id kind response_state status queued_id queue_position target_run_id error_code error created_at updated_at body body_chars body_sha256");
        if truth(&leg["source_owner_run_id"]){v["source_run_id"]=leg["source_owner_run_id"].clone()}
        v["expects_reply"]=json!(truth(&leg["expects_reply"]));
        v
    }).collect());
    out
}
async fn fetch(s: &Arc<ServiceState>, id: String) -> Result<Value> {
    let row = deletion::with_db(s, move |db| {
        ledger::handoff_snapshot(db, &id).map_err(unavailable)
    })
    .await;
    match row {
        Ok(Value::Null) | Err(Error { status: 404, .. }) => {
            Err(error(404, "cross-chat handoff was not found"))
        }
        r => r,
    }
}
pub(crate) async fn get(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(
        async {
            let row = fetch(&s, id).await?;
            let rows = s.sessions.snapshot().await?.records;
            Ok(json!({"handoff":envelope(&row,&rows,true)}))
        }
        .await,
    )
}
pub(crate) async fn get_exchange(
    State(s): State<Arc<ServiceState>>,
    Path(id): Path<String>,
) -> Response {
    response(read_exchange(&s, id).await)
}
pub(super) async fn read_exchange(s: &Arc<ServiceState>, id: String) -> Result<Value> {
    let found = deletion::with_db(s, move |db| {
        ledger::exchange_snapshot(db, &id).map_err(unavailable)
    })
    .await;
    match found {
        Ok(Some((row, legs))) => Ok(json!({"exchange":exchange(&row,legs)})),
        Ok(None) | Err(Error { status: 404, .. }) => {
            Err(error(404, "cross-chat exchange was not found"))
        }
        Err(e) => Err(e),
    }
}
pub(crate) async fn cancel(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(
        tokio::spawn(async move {
            let row = fetch(&s, id.clone()).await?;
            if row["delivery_mode"] != "mailbox" {
                let queued = row["queued_id"]
                    .as_str()
                    .filter(|_| row["status"] == "queued")
                    .ok_or_else(|| {
                        error(409, "Only queued cross-chat deliveries can be cancelled")
                    })?;
                cancellation::queued(
                    &s,
                    row["target_session_id"]
                        .as_str()
                        .ok_or_else(|| unavailable(()))?,
                    queued,
                    &json!({"cross_chat_envelope_id":id,"cancel":true}),
                )
                .await?;
            } else {
                let target = row["target_session_id"]
                    .as_str()
                    .ok_or_else(|| unavailable(()))?
                    .to_owned();
                deletion::apply(s.clone(), target, id.clone(), false, true).await?;
            }
            let row = fetch(&s, id).await?;
            let rows = s.sessions.snapshot().await?.records;
            Ok(json!({"handoff":envelope(&row,&rows,false)}))
        })
        .await
        .unwrap_or_else(|_| Err(unavailable(()))),
    )
}
