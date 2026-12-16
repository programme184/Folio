//! Settings for registry-owned, never-started chats. Runtime-bound settings are
//! admitted only after their provider/lifecycle coordinator supplies evidence.
use super::{ServiceState, session_creation, session_facts};
use agentsdock_sessions::{
    Mutation, application_events, projection,
    registry::{Command, CommittedStep, Error},
    update,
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

pub async fn update(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(patch): Json<Value>,
) -> Response {
    match update_inner(state, id, patch).await {
        Ok(session) => Json(json!({"session":session})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":e.message})),
        )
            .into_response(),
    }
}

async fn update_inner(
    state: Arc<ServiceState>,
    id: String,
    mut patch: Value,
) -> Result<Value, Error> {
    state
        .ownership
        .validate()
        .map_err(|_| error(503, "state ownership changed"))?;
    let fields = patch
        .as_object()
        .ok_or_else(|| error(422, "request must be an object"))?;
    for key in fields.keys() {
        if ![
            "title",
            "folder",
            "cwd",
            "backend",
            "codex_provider",
            "provider_connection",
            "model",
            "effort",
            "ask_only",
            "auto_title_enabled",
            "pinned",
            "archived",
            "system_prompt",
            "subagent_limit",
            "codex_permission_profile",
        ]
        .contains(&key.as_str())
            && !agentsdock_sessions::policy::FIELDS.contains(&key.as_str())
        {
            return Err(error(422, "unsupported session setting"));
        }
    }
    if let Some(cwd) = patch["cwd"].as_str() {
        let cwd = std::path::Path::new(cwd)
            .canonicalize()
            .map_err(|_| error(400, "working directory does not exist"))?;
        if !cwd.is_dir() {
            return Err(error(400, "working directory must be a directory"));
        }
        patch["cwd"] = json!(cwd.to_string_lossy());
    }
    let directory = state.state_directory.clone();
    let events = state.events.clone();
    #[cfg(unix)]
    let connection = state.codex_connections.clone();
    #[cfg(unix)]
    let manager = state.codex_manager.clone();
    let default_backend = state.default_backend.clone();
    let now = session_creation::timestamp()?;
    #[cfg(unix)]
    let lifecycle = match &state.turn_receipts {
        Some(receipts) => Some(receipts.lifecycle(&id).await?),
        None => None,
    };
    let receipt = state.sessions.committed_workflow(Box::new(move |snapshot| Box::pin(async move {
        let store = application_events::Store::open(&directory)?;
        store.recover(&snapshot)?;
        let row = snapshot.records.get(&id).ok_or_else(|| error(404, "session not found"))?;
        let journal = store.read(row)?;
        let evidence = Some(!journal.is_empty());
        #[cfg(unix)]
        let facts=session_facts::for_row(connection.as_ref(),row,evidence,false).await;
        #[cfg(not(unix))]
        let facts=session_facts::pristine_summary(row,evidence);
        let facts=facts.ok_or_else(|| error(503, "native settings require runtime facts"))?;
        let backend = row["backend"].as_str().ok_or_else(|| error(503, "session backend unavailable"))?;
        session_creation::validate(&patch, backend)?;
        let prospective = patch["backend"].as_str().unwrap_or(backend).to_lowercase();
        let backend_changed = prospective != backend;
        if patch.get("ask_only").unwrap_or(&row["ask_only"]) == true && prospective != "codex" { return Err(error(409, "Ask mode is available for Codex chats only")); }
        let changed_model = patch.get("model").is_some_and(|model| *model != row["model"]);
        let mut runtime = json!({"backend":prospective, "codex_provider":"default", "provider_connection":"default",
            "model":patch.get("model").cloned().unwrap_or_else(|| if backend_changed {Value::Null} else {row["model"].clone()}),
            "effort":patch.get("effort").cloned().unwrap_or_else(|| if changed_model || backend_changed {Value::Null} else {row["effort"].clone()})});
        #[cfg(unix)]
        if let Some(connection)=&connection {runtime=connection.preview(row.as_ref().clone(),patch.clone()).await?;}
        let defaults = session_creation::defaults();
        let peers = snapshot.records.values().map(|row| row.as_ref().clone()).collect::<Vec<_>>();
        let plan = update::plan(row, &patch, &runtime, &peers, &update::Context {
            default_backend:&default_backend, defaults:&defaults, max_prompt_chars:100_000,
            subagent_control:&facts["subagent_control"], now:&now,
        }).map_err(Error::from)?;
        let mut next = row.as_ref().clone();
        plan.apply(&mut next).map_err(Error::from)?;
        let mut event_metadata = Mutation::default();
        let mut pending_event = None;
        if let Some(change) = &plan.backend_event {
            let seq = journal.last().and_then(|event| event["seq"].as_u64()).unwrap_or(0) + 1;
            next["latest_event_seq"] = json!(seq);
            next["latest_event_type"] = json!("backend_changed");
            next["latest_event_at"] = json!(now);
            for key in ["latest_event_seq", "latest_event_type", "latest_event_at"] {
                event_metadata.set.insert(key.into(), next[key].clone());
            }
            let event = json!({"seq":seq,"id":format!("evt_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),
                "session_id":id,"type":"backend_changed","ts":now,"old":change["old"],"new":change["new"]});
            pending_event = Some(event);
        }
        #[cfg(unix)]
        let facts=session_facts::for_row(connection.as_ref(),&next,evidence,false).await;
        #[cfg(not(unix))]
        let facts=session_facts::pristine_summary(&next,evidence);
        let facts=facts.ok_or_else(|| error(503, "native updated session facts unavailable"))?;
        let public = projection::public_session(&next, &facts, false).map_err(Error::from)?;
        let outgoing = match pending_event.as_ref() {
            Some(event) => Some(session_facts::public_event(event).ok_or_else(|| error(503,"backend event projection unavailable"))?),
            None => None,
        };
        if let Some(event) = pending_event { store.prepare(&snapshot,&next,&[event])?; }
        #[cfg(unix)]
        let schedule_id=id.clone();
        #[cfg(unix)]
        let schedule_time=now.clone();
        Ok(CommittedStep::Commit {
            command:Command::Batch(vec![Command::Settings { id:id.clone(), input:Box::new(update::Request {
                patch, runtime, defaults, max_prompt_chars:100_000,
                subagent_control:facts["subagent_control"].clone(), default_backend, now,
            }) }, Command::Patch { id, mutation:event_metadata }]),
            next:Box::new(move |snapshot| Box::pin(async move {
                #[cfg(unix)]
                let _lifecycle = lifecycle;
                store.recover(&snapshot)?;
                #[cfg(unix)]
                if let Some(manager)=manager && snapshot.records.get(&schedule_id).is_some_and(|row| row["_codex_provider_pending"].is_object()) {
                    manager.schedule_pending(&schedule_id,&schedule_time)?;
                }
                if let Some(event) = outgoing { events.publish(event); }
                Ok(CommittedStep::Done(public))
            })),
        })
    }))).await?;
    Ok(receipt.value)
}
