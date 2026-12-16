//! Read/unread/sidebar metadata uses the same admitted registry transaction as
//! settings. No provider work, periodic refresh or timeline event is required.
use super::{ServiceState, session_creation, session_facts};
use agentsdock_sessions::{
    application_events, projection,
    registry::{Command, CommittedStep, Error},
};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::Arc;

fn error(status: u16, message: &str) -> Error {
    Error {
        status,
        message: message.into(),
    }
}
fn response(result: Result<Value, Error>) -> Response {
    match result {
        Ok(value) => Json(value).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":e.message})),
        )
            .into_response(),
    }
}

pub async fn read(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    response(mutate(state, id, body, Action::Read).await)
}
pub async fn unread(State(state): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    response(mutate(state, id, json!({}), Action::Unread).await)
}
pub async fn order(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    response(mutate(state, id, body, Action::Order).await)
}
enum Action {
    Read,
    Unread,
    Order,
}
async fn mutate(
    state: Arc<ServiceState>,
    id: String,
    body: Value,
    action: Action,
) -> Result<Value, Error> {
    state
        .ownership
        .validate()
        .map_err(|_| error(503, "state ownership changed"))?;
    let fields = body
        .as_object()
        .ok_or_else(|| error(422, "request must be an object"))?;
    let requested = body
        .get("last_read_agent_event_seq")
        .filter(|value| !value.is_null())
        .cloned();
    if matches!(action, Action::Read)
        && (fields.keys().any(|key| key != "last_read_agent_event_seq")
            || requested
                .as_ref()
                .is_some_and(|value| value.as_u64().is_none()))
    {
        return Err(error(422, "read cursor must be a nonnegative integer"));
    }
    if matches!(action, Action::Order) {
        for (key, value) in fields {
            if !["direction", "target_id", "placement", "target_folder"].contains(&key.as_str())
                || !value.is_null() && !value.is_string()
            {
                return Err(error(422, "invalid order request"));
            }
        }
    }
    #[cfg(unix)]
    if !matches!(action, Action::Order)
        && state
            .sessions
            .snapshot()
            .await?
            .records
            .get(&id)
            .is_some_and(|row| super::native_turn_events::enabled(&state, row))
    {
        return native_read(state, id, requested, matches!(action, Action::Unread)).await;
    }
    let directory = state.state_directory.clone();
    let projection_state = state.clone();
    let now = session_creation::timestamp()?;
    Ok(state.sessions.committed_workflow(Box::new(move |snapshot| Box::pin(async move {
        let store=application_events::Store::open(&directory)?;
        store.recover(&snapshot)?;
        let row=snapshot.records.get(&id).ok_or_else(|| error(404,"session not found"))?;
        let journal=store.read(row)?;
        if session_facts::for_state(&projection_state,row,Some(!journal.is_empty()),false).await.is_none() { return Err(error(503,"native metadata requires runtime facts")); }
        let is_order=matches!(action,Action::Order);
        if is_order {
            // Do not persist a reorder that cannot return its complete list.
            for row in snapshot.records.values() {
                let journal=store.read(row)?;
                if session_facts::for_state(&projection_state,row,Some(!journal.is_empty()),false).await.is_none() { return Err(error(503,"native order requires runtime facts")); }
            }
        }
        let command=match action {
            Action::Read=> {
                if requested.as_ref().and_then(Value::as_u64).unwrap_or(0)>row["latest_event_seq"].as_u64().unwrap_or(0) { return Err(error(409,"read cursor exceeds persisted native journal")); }
                Command::MarkRead {id:id.clone(),requested,now}
            }
            Action::Unread=>Command::MarkUnread {id:id.clone(),now},
            Action::Order=>Command::Reorder {id:id.clone(),direction:body["direction"].as_str().map(str::to_owned),
                target:body["target_id"].as_str().map(str::to_owned),placement:body["placement"].as_str().map(str::to_owned),
                folder:body["target_folder"].as_str().map(str::to_owned),now},
        };
        Ok(CommittedStep::Commit {command,next:Box::new(move |snapshot| Box::pin(async move {
            let value=if is_order {
                let rows=agentsdock_sessions::ordering::sorted(snapshot.records.values().map(|row| row.as_ref()));
                let mut result=Vec::with_capacity(rows.len());
                for row in rows {result.push(public(&projection_state,&store,row).await?);}
                json!({"sessions":result})
            } else {
                json!({"session":public(&projection_state,&store,snapshot.records.get(&id).ok_or_else(|| error(404,"session not found"))?).await?})
            };
            Ok(CommittedStep::Done(value))
        }))})
    }))).await?.value)
}

#[cfg(unix)]
async fn native_read(
    state: Arc<ServiceState>,
    id: String,
    requested: Option<Value>,
    unread: bool,
) -> Result<Value, Error> {
    use super::native_turn_events;
    use agentsdock_sessions::Mutation;
    let receipts = state
        .turn_receipts
        .as_ref()
        .ok_or_else(|| error(503, "native read unavailable"))?;
    let _gate = receipts.lifecycle(&id).await?;
    let snapshot = native_turn_events::snapshot_under_gate(&state, &id, 0)
        .await
        .ok_or_else(|| error(503, "native journal unavailable"))?;
    let latest = native_turn_events::latest_agent(&snapshot.events)
        .and_then(|event| event["seq"].as_u64())
        .unwrap_or(0);
    let through = snapshot
        .events
        .last()
        .and_then(|event| event["seq"].as_u64())
        .unwrap_or(0);
    let requested = match requested.as_ref().and_then(Value::as_u64) {
        Some(seq) if seq > through => {
            return Err(error(409, "read cursor exceeds persisted native journal"));
        }
        Some(seq) => Some(json!(seq.min(latest))),
        None => None,
    };
    let mut observed = Mutation::default();
    observed
        .set
        .insert("latest_agent_event_seq".into(), json!(latest));
    let now = session_creation::timestamp()?;
    let command = if unread {
        Command::MarkUnread {
            id: id.clone(),
            now,
        }
    } else {
        Command::MarkRead {
            id: id.clone(),
            requested,
            now,
        }
    };
    state
        .sessions
        .transact(
            Command::Batch(vec![
                Command::Patch {
                    id: id.clone(),
                    mutation: observed,
                },
                command,
            ]),
            None,
        )
        .await?;
    let registry = state.sessions.snapshot().await?;
    let row = registry
        .records
        .get(&id)
        .ok_or_else(|| error(404, "session not found"))?;
    let mut public = native_turn_events::session(&state, row, false, snapshot.events.last())
        .await
        .ok_or_else(|| error(503, "native read projection unavailable"))?;
    native_turn_events::apply_agent_tip(&mut public, &snapshot.events);
    Ok(json!({"session":public}))
}
async fn public(
    state: &ServiceState,
    store: &application_events::Store,
    row: &Value,
) -> Result<Value, Error> {
    let journal = store.read(row)?;
    let facts = session_facts::for_state(state, row, Some(!journal.is_empty()), false)
        .await
        .ok_or_else(|| error(503, "native metadata projection unavailable"))?;
    projection::public_session(row, &facts, false).map_err(Error::from)
}
