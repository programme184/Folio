//! Native creation application boundary. The creation journal is durable before
//! publishing the registry row, so a committed chat never lacks its first event.
use super::{ServiceState, session_facts};
use agentsdock_sessions::application_events;
use agentsdock_sessions::{
    creation, projection,
    registry::{Command, CommittedStep, Error},
};
use axum::{
    Json,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::sync::Arc;

fn error(status: u16, message: impl ToString) -> Error {
    Error {
        status,
        message: message.to_string(),
    }
}

pub(crate) fn validate(request: &Value, default: &str) -> Result<(), Error> {
    let fields = request
        .as_object()
        .ok_or_else(|| error(422, "request must be an object"))?;
    for (key, value) in fields {
        if value.is_null() {
            continue;
        }
        let boolean = matches!(
            key.as_str(),
            "ask_only" | "pinned" | "archived" | "auto_title_enabled" | "import_history"
        );
        if boolean && !value.is_boolean() {
            return Err(error(422, format!("{key} must be boolean")));
        }
        if key == "subagent_limit" {
            if value.as_u64().is_none_or(|n| n == 0) {
                return Err(error(422, "subagent_limit must be a positive integer"));
            }
            return Err(error(
                503,
                "native subagent settings admission is unavailable",
            ));
        }
        if !boolean && key != "subagent_limit" && !value.is_string() {
            return Err(error(422, format!("{key} must be text")));
        }
        if value.as_str().is_some_and(|text| text.contains('\0')) {
            return Err(error(422, "text contains NUL"));
        }
        if agentsdock_sessions::policy::FIELDS.contains(&key.as_str()) {
            agentsdock_sessions::policy::permission(key, value, "").map_err(Error::from)?;
        }
    }
    let backend = creation::backend(request, default).map_err(Error::from)?;
    if request["codex_provider"] == "custom" && backend != "codex" {
        return Err(error(
            400,
            "A custom Codex provider requires the Codex backend.",
        ));
    }
    for key in ["codex_provider", "provider_connection"] {
        if !request[key].is_null() && request[key] != "default" && request[key] != "custom" {
            return Err(error(400, "provider selection must be default or custom"));
        }
        if key == "provider_connection" && request[key] == "custom" {
            return Err(error(
                503,
                "native custom provider admission is unavailable",
            ));
        }
    }
    for key in [
        "provider_session_id",
        "session_id",
        "claude_session_id",
        "codex_thread_id",
        "cursor_session_id",
        "opencode_session_id",
    ] {
        if request[key].as_str().is_some_and(|v| !v.is_empty()) {
            return Err(error(503, "native provider import is unavailable"));
        }
    }
    if request["import_history"] == true {
        return Err(error(503, "native history import is unavailable"));
    }
    agentsdock_sessions::policy::profile(&request["codex_permission_profile"])
        .map_err(Error::from)?;
    agentsdock_sessions::policy::system_prompt(&request["system_prompt"], 100_000)
        .map_err(Error::from)?;
    Ok(())
}

pub async fn create(
    State(state): State<Arc<ServiceState>>,
    Json(request): Json<Value>,
) -> Response {
    let result = create_inner(state, request).await;
    match result {
        Ok(session) => Json(json!({"session":session})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":e.message})),
        )
            .into_response(),
    }
}

async fn create_inner(state: Arc<ServiceState>, mut request: Value) -> Result<Value, Error> {
    state
        .ownership
        .validate()
        .map_err(|_| error(503, "state ownership changed"))?;
    if state.native_desktop_preview {
        let fields = request
            .as_object_mut()
            .ok_or_else(|| error(422, "session must be an object"))?;
        for (key, value) in [
            ("backend", "codex"),
            ("codex_sandbox_mode", "read-only"),
            ("codex_approval_policy", "never"),
            ("provider_jobs_access", "blocked"),
        ] {
            if fields
                .get(key)
                .is_some_and(|actual| !actual.is_null() && actual != value)
            {
                return Err(error(
                    422,
                    "native desktop preview supports read-only Codex chats only",
                ));
            }
            fields.insert(key.into(), json!(value));
        }
    }
    validate(&request, &state.default_backend)?;
    let cwd = match request["cwd"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(path) => std::path::PathBuf::from(path),
        None => std::env::current_dir()
            .map_err(|_| error(500, "default working directory unavailable"))?,
    };
    let cwd = cwd
        .canonicalize()
        .map_err(|_| error(400, "working directory does not exist"))?;
    // Keep conventional drive paths in chat metadata when they resolve
    // identically. Never strip device prefixes from arbitrary paths.
    #[cfg(windows)]
    let cwd = cwd
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute() && p.canonicalize().is_ok_and(|resolved| resolved == cwd))
        .unwrap_or(cwd);
    if !cwd.is_dir() {
        return Err(error(400, "working directory must be a directory"));
    }
    let now = timestamp()?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let mut input = creation::Request {
        request: request.clone(),
        id: id.clone(),
        now: now.clone(),
        default_backend: state.default_backend.clone(),
        cwd: cwd.to_string_lossy().into_owned(),
        runtime: json!({"codex_provider":"default", "provider_connection":"default", "model":request["model"], "effort":request["effort"]}),
        defaults: defaults(),
        parent_id: Value::Null,
        provider_title: Value::Null,
        fork: false,
        importing: false,
        agent_created: false,
        max_prompt_chars: 100_000,
    };
    let directory = state.state_directory.clone();
    let events = state.events.clone();
    #[cfg(unix)]
    let connection = state.codex_connections.clone();
    #[cfg(unix)]
    let native_send = state.turn_receipts.is_some();
    let receipt = state.sessions.committed_workflow(Box::new(move |snapshot| Box::pin(async move {
        let store = application_events::Store::open(&directory)?;
        store.recover(&snapshot)?;
        if snapshot.records.contains_key(&id) { return Err(error(409, "session already exists")); }
        #[cfg(unix)]
        if let Some(connection)=&connection {
            let backend=creation::backend(&input.request,&input.default_backend).map_err(Error::from)?;
            input.runtime=connection.preview(json!({"backend":backend}),input.request.clone()).await?;
        }
        let peers = snapshot.records.values().map(|v| v.as_ref().clone()).collect::<Vec<_>>();
        let mut row = input.prepare(&peers).map_err(Error::from)?;
        #[cfg(unix)]
        if native_send && row["backend"] == "codex" {
            row["_native_text_send"] = json!(1);
        }
        row["latest_event_seq"] = json!(1);
        row["latest_event_type"] = json!("session_created");
        row["latest_event_at"] = json!(now);
        #[cfg(unix)]
        let facts=session_facts::for_row(connection.as_ref(),&row,Some(true),false).await;
        #[cfg(not(unix))]
        let facts=session_facts::pristine_summary(&row,Some(true));
        let facts=facts.ok_or_else(|| error(503, "native creation facts unavailable"))?;
        let public = projection::public_session(&row, &facts, false).map_err(Error::from)?;
        let event = json!({"seq":1,"id":format!("evt_{}", &uuid::Uuid::new_v4().simple().to_string()[..16]),"session_id":id,"type":"session_created","ts":now,"session":public});
        let outgoing = session_facts::public_event(&event).ok_or_else(|| error(503,"creation event projection unavailable"))?;
        store.prepare(&snapshot, &row, &[event])?;
        Ok(CommittedStep::Commit { command: Command::InsertPrepared(row), next: Box::new(move |snapshot| Box::pin(async move {
            store.recover(&snapshot)?;
            events.publish(outgoing);
            Ok(CommittedStep::Done(public))
        })) })
    }))).await?;
    Ok(receipt.value)
}

pub(crate) fn defaults() -> Value {
    json!({"provider_jobs_access":"full", "claude_permission_mode":"default",
        "cursor_permission_mode":"default", "opencode_permission_mode":"default",
        "codex_approval_policy":"never", "codex_sandbox_mode":"danger-full-access",
        "codex_approvals_reviewer":"user", "codex_permission_profile":null})
}

pub(crate) fn timestamp() -> Result<String, Error> {
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| error(500, "clock unavailable"))?
        .as_secs() as libc::time_t;
    let mut utc = std::mem::MaybeUninit::<libc::tm>::uninit();
    // SAFETY: both pointers refer to valid, properly aligned stack storage.
    let utc = unsafe {
        #[cfg(unix)]
        let failed = libc::gmtime_r(&seconds, utc.as_mut_ptr()).is_null();
        #[cfg(windows)]
        let failed = libc::gmtime_s(utc.as_mut_ptr(), &seconds) != 0;
        if failed {
            return Err(error(500, "clock conversion failed"));
        }
        utc.assume_init()
    };
    Ok(format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+00:00",
        utc.tm_year + 1900,
        utc.tm_mon + 1,
        utc.tm_mday,
        utc.tm_hour,
        utc.tm_min,
        utc.tm_sec
    ))
}
