//! Experimental public admission for ordinary, isolated Codex text chats.
use super::ServiceState;
use agentsdock_execution::{
    codex::runs::{Admission, Prepared, start_observed},
    receipts::Acceptance,
};
use agentsdock_sessions::registry::Error;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fmt::Write, sync::Arc, time::Duration};

pub async fn post(
    State(state): State<Arc<ServiceState>>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    match send(state, id, body).await {
        Ok((status, body)) => (status, Json(body)).into_response(),
        Err(failure) => (
            StatusCode::from_u16(failure.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":failure.message})),
        )
            .into_response(),
    }
}

fn error(status: u16, message: &str) -> Error {
    Error {
        status,
        message: message.into(),
    }
}

// Normalize supported requests to the maintained TurnRequest receipt format.
// Unimplemented controls cannot grant authority or be dropped silently.
fn normalize(body: Value) -> Result<Value, Error> {
    let fields = body
        .as_object()
        .ok_or_else(|| error(422, "turn request must be an object"))?;
    let mut request = json!({
        "prompt":null,"client_request_id":null,"shared_chat_id":null,"shared_chat_request_id":null,
        "file_ids":[],"backend":null,"model":null,"effort":null,"skill_selection":null,
        "display_prompt":null,"prompt_revision_reply":false,"purpose":null,"job_id":null,
        "job_title":null,"job_scheduled_run_at":null,"digest_job_id":null,"digest_detail":null,
        "source_session_id":null,"target_session_id":null,"steer_interrupted_run_id":null,
        "client_capabilities":[],"chat_references":[],"team_references":[],"cross_chat_envelope_id":null,
        "cross_chat_exchange_id":null,"cross_chat_exchange_leg_id":null,"cross_chat_exchange_status":false,
        "secure_peer_envelope_id":null
    });
    for (key, value) in fields {
        let Some(default) = request.get_mut(key) else {
            return Err(error(422, "unknown turn request field"));
        };
        let supported = match key.as_str() {
            "prompt" | "client_request_id" => value.is_string(),
            "backend" => value.is_null() || value == "codex",
            "model" | "effort" => {
                value.is_null()
                    || value
                        .as_str()
                        .is_some_and(|s| s.len() <= 256 && !s.chars().any(char::is_control))
            }
            "client_capabilities" => value.as_array().is_some_and(|values| {
                values.len() <= 16
                    && values
                        .iter()
                        .all(|v| v.as_str().is_some_and(|s| s.len() <= 128))
            }),
            _ => value == default,
        };
        if !supported {
            return Err(error(422, "native send supports ordinary Codex text only"));
        }
        *default = value.clone();
    }
    if !valid_prompt(&request["prompt"]) {
        return Err(error(422, "invalid native text prompt"));
    }
    if !request["client_request_id"].as_str().is_some_and(|id| {
        (8..=128).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
    }) {
        return Err(error(422, "native send requires a valid client request ID"));
    }
    Ok(request)
}

pub(crate) fn valid_prompt(value: &Value) -> bool {
    value
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && !s.contains('\0') && s.chars().count() <= 100_000)
}

fn fingerprint(request: &Value) -> String {
    // Normalized input has no nested objects or floats. Python's compact,
    // sorted JSON also escapes non-ASCII and DEL before hashing.
    let mut encoded = String::new();
    for ch in request.to_string().chars() {
        if ch < '\u{7f}' {
            encoded.push(ch);
        } else {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                write!(&mut encoded, "\\u{unit:04x}").expect("string write");
            }
        }
    }
    format!("{:x}", Sha256::digest(encoded.as_bytes()))
}

fn row_is_supported(row: &Value) -> bool {
    row["_native_text_send"] == 1
        && row["backend"] == "codex"
        && matches!(row["codex_provider"].as_str(), Some("default" | "custom"))
        && row["codex_sandbox_mode"] == "read-only"
        && row["codex_approval_policy"] == "never"
        && row["provider_jobs_access"] == "blocked"
        && [
            "archived",
            "ask_only",
            "codex_goal",
            "codex_permission_profile",
            "subagent_limit",
            "system_prompt",
            "_codex_provider_pending",
            "_codex_provider_removed",
            "_history_import_initializing",
            "_fork_initializing",
            "fork_from",
        ]
        .iter()
        .all(|key| !agentsdock_sessions::scalar::truth(&row[*key]))
}

fn validate_preferences(row: &Value, request: &Value) -> Result<(), Error> {
    if !row_is_supported(&row) {
        return Err(error(
            409,
            "native text send requires a supported read-only Codex chat",
        ));
    }
    for key in ["model", "effort"] {
        if let Some(requested) = request[key].as_str()
            && requested != row[key].as_str().unwrap_or_default()
        {
            return Err(error(
                409,
                "save native model and effort settings before sending",
            ));
        }
    }
    Ok(())
}

pub(crate) async fn launch(
    state: Arc<ServiceState>,
    id: &str,
    row: &Value,
    request: &Value,
    queued: Option<&str>,
) -> Result<(Acceptance, Value), Error> {
    let manager = state
        .codex_manager
        .clone()
        .ok_or_else(|| error(503, "native Codex manager unavailable"))?;
    let owner = state.ownership.clone();
    let session = id.to_owned();
    let events = state.events.clone();
    let controls = state.turn_control.clone();
    validate_preferences(row, request)?;
    let cwd = row["cwd"]
        .as_str()
        .ok_or_else(|| error(409, "working directory is unavailable"))?;
    let working_directory = std::path::PathBuf::from(cwd);
    let valid = tokio::task::spawn_blocking(move || {
        let path = working_directory.as_path();
        path.is_absolute() && path.canonicalize().ok().as_deref() == Some(path) && path.is_dir()
    })
    .await
    .map_err(|_| error(503, "working directory validation stopped"))?;
    if !valid {
        return Err(error(409, "working directory is unavailable"));
    }
    let prompt = &request["prompt"];
    let mut thread = json!({"cwd":cwd,"approvalPolicy":"never","sandbox":"read-only"});
    let mut overrides =
        json!({"cwd":cwd,"approvalPolicy":"never","sandboxPolicy":{"type":"readOnly"}});
    if let Some(model) = row["model"].as_str().filter(|s| !s.is_empty()) {
        thread["model"] = json!(model);
        overrides["model"] = json!(model);
    }
    if let Some(effort) = row["effort"].as_str().filter(|s| !s.is_empty()) {
        overrides["effort"] = json!(effort);
    }
    let run = uuid::Uuid::new_v4().simple().to_string();
    let prepared = Prepared {
        run: run.clone(),
        thread,
        input: vec![json!({"type":"text","text":prompt})],
        overrides,
    };
    let mut started =
        json!({"prompt":prompt,"file_ids":[],"model":row["model"],"effort":row["effort"]});
    if let Some(queued) = queued {
        started["queued_id"] = json!(queued);
    }
    let admission = Admission::new(
        request["client_request_id"]
            .as_str()
            .ok_or_else(|| error(503, "native request identity unavailable"))?
            .to_owned(),
        started,
        json!({}),
    )?;
    let watch_id = session.clone();
    let watched_run = run.clone();
    let control_registry = controls.clone();
    let (settled, outcome) = tokio::sync::watch::channel(None);
    let launch = start_observed(
        &manager,
        owner,
        &session,
        prepared,
        admission,
        move |journal, stop| {
            control_registry.insert(
                watch_id.clone(),
                watched_run,
                stop.clone(),
                outcome,
                journal.clone(),
            );
            super::native_turn_events::observe(events, watch_id, journal);
        },
    )
    .await;
    let launch = match launch {
        Ok(launch) => launch,
        Err(error) => {
            settled.send_replace(Some(Err(error.clone())));
            controls.finish(&session, &run);
            return Err(error);
        }
    };
    let monitor_state = state.clone();
    let reply_run = run.clone();
    tokio::spawn(async move {
        let result = launch
            .work
            .wait()
            .await
            .map(|value| value["terminal"]["stopped"] == true);
        let continue_queue = matches!(result, Ok(false));
        settled.send_replace(Some(result));
        controls.finish(&session, &run);
        super::native_turn_events::persist_agent_tip(&monitor_state, &session).await;
        if continue_queue {
            super::turn_queue::wake(monitor_state, session);
        }
    });
    Ok((
        launch.accepted.wait().await?,
        json!({"run_id":reply_run,"queued":false}),
    ))
}

async fn send(
    state: Arc<ServiceState>,
    id: String,
    body: Value,
) -> Result<(StatusCode, Value), Error> {
    let Some(receipts) = state.turn_receipts.as_ref() else {
        return Err(error(503, "native Codex text send is unavailable"));
    };
    let request = normalize(body)?;
    let request_id = request["client_request_id"]
        .as_str()
        .expect("validated request ID")
        .to_owned();
    let digest = fingerprint(&request);
    let session = id.clone();
    let work_state = state.clone();
    let waiter = receipts.submit(&id, &request_id, &digest, move || async move {
        let snap = super::native_turn_events::snapshot_under_gate(&work_state, &session, 0)
            .await
            .ok_or_else(|| error(409, "native chat journal is unavailable"))?;
        validate_preferences(&snap.row, &request)?;
        let queue = super::turn_queue::fold(&snap.events)?;
        if queue.busy || work_state.turn_control.is_active(&session) || !queue.pending.is_empty() {
            let acceptance =
                super::turn_queue::enqueue(&work_state, &session, &queue, &request, &snap.row)
                    .await?;
            super::turn_queue::wake(work_state, session);
            return Ok(acceptance);
        }
        launch(work_state, &session, &snap.row, &request, None)
            .await
            .map(|(acceptance, _)| acceptance)
    })?;
    let mut receipt = match tokio::time::timeout(Duration::from_secs(10), waiter.wait()).await {
        Ok(result) => result?,
        Err(_) => {
            return Ok((
                StatusCode::ACCEPTED,
                json!({
                    "request_id":request_id,"acceptance":"pending","retry_same_request":true
                }),
            ));
        }
    };
    let row = state
        .sessions
        .snapshot()
        .await?
        .records
        .get(&id)
        .cloned()
        .ok_or_else(|| error(404, "session not found"))?;
    receipt["session"] = super::native_turn_events::session(&state, &row, false, None)
        .await
        .ok_or_else(|| error(503, "native send session projection unavailable"))?;
    Ok((StatusCode::OK, receipt))
}
