//! Destructive history maintenance is explicit and serialized with both
//! provider admission and background import. Dry runs never publish a rewrite.
use super::*;
use crate::{native_turn_events, session_creation, turn_queue};
use agentsdock_sessions::{
    application_events::Store,
    registry::{Command, CommittedStep, Result},
};
use axum::{Json, extract::Path as Session};

pub(crate) async fn prune(
    State(s): State<Arc<ServiceState>>,
    Session(id): Session<String>,
    Json(body): Json<Value>,
) -> Response {
    let Some(fields) = body.as_object() else {
        return response(Err(error(422, "Expected prune options")));
    };
    if fields
        .iter()
        .any(|(k, v)| k != "dry_run" || !v.is_boolean())
    {
        return response(Err(error(422, "Only a boolean dry_run is supported")));
    }
    response(inner(s, id, body["dry_run"] != false).await)
}
async fn inner(s: Arc<ServiceState>, id: String, dry: bool) -> Result<Value> {
    let busy = || {
        error(
            409,
            "Wait for the active turn to finish before pruning history",
        )
    };
    let unavailable = || error(503, "History maintenance unavailable");
    s.ownership.validate().map_err(|_| unavailable())?;
    let _lock = s.maintenance.serial.lock().await;
    let gate = if let Some(receipts) = &s.turn_receipts {
        Some(receipts.lifecycle(&id).await?)
    } else {
        None
    };
    let row = s
        .sessions
        .snapshot()
        .await?
        .records
        .get(&id)
        .cloned()
        .ok_or_else(|| error(404, "session not found"))?;
    if s.turn_control.is_active(&id)
        || row["_fork_initializing"] == true
        || row["_history_import_initializing"] == true
    {
        return Err(busy());
    }
    let seen = if native_turn_events::enabled(&s, &row) {
        let view = native_turn_events::snapshot_under_gate(&s, &id, 0)
            .await
            .ok_or_else(unavailable)?;
        let queue = turn_queue::fold(&view.events)?;
        if queue.busy || !queue.pending.is_empty() {
            return Err(busy());
        }
        view.events
    } else {
        Store::open(&s.state_directory)?.read(&row)?
    };
    let now = session_creation::timestamp()?;
    let event_id = format!("evt_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]);
    let dir = s.state_directory.clone();
    let hub = s.events.clone();
    let ownership = s.ownership.clone();
    let receipt = s
        .sessions
        .committed_workflow(Box::new(move |snapshot| {
            Box::pin(async move {
                if snapshot.records.get(&id) != Some(&row) || hub.closed() {
                    return Err(busy());
                }
                ownership.validate().map_err(|_| unavailable())?;
                let store = Store::open(&dir)?;
                store.recover(&snapshot)?;
                let plan = store.prepare_prune(&row, &seen, dry, &event_id, &now)?;
                let Some((mutation, event)) = plan.publication else {
                    return Ok(CommittedStep::Done(plan.summary));
                };
                Ok(CommittedStep::Commit {
                    command: Command::Patch { id, mutation },
                    next: Box::new(move |snapshot| {
                        Box::pin(async move {
                            let _gate = gate;
                            store.recover(&snapshot)?;
                            hub.publish(event);
                            Ok(CommittedStep::Done(plan.summary))
                        })
                    }),
                })
            })
        }))
        .await?;
    Ok(receipt.value)
}
