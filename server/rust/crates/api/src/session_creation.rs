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
            if super::subagents::positive(value).is_none() {
                return Err(error(422, "subagent_limit must be a positive integer"));
            }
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
    if !request["subagent_limit"].is_null() && backend != "codex" {
        return Err(error(409, "Codex subagent limit requires Codex"));
    }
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
    let result = create_inner(state, request, None).await;
    match result {
        Ok(session) => Json(json!({"session":session})).into_response(),
        Err(e) => (
            StatusCode::from_u16(e.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            Json(json!({"detail":e.message})),
        )
            .into_response(),
    }
}

pub(crate) async fn from_agent(
    state: Arc<ServiceState>,
    scope: crate::inbox::mcp::Scope,
    mut request: Value,
) -> Result<Value, Error> {
    use sha2::{Digest, Sha256};
    let _guard = state
        .turn_receipts
        .as_ref()
        .ok_or_else(crate::inbox::mcp::denied)?
        .lifecycle(&scope.id)
        .await?;
    let rows = state.sessions.snapshot().await?.records;
    scope.creation(&state, &rows)?;
    let source = &rows[&scope.id];
    let fields = request
        .as_object_mut()
        .ok_or_else(|| error(422, "Expected chat settings"))?;
    fields.retain(|_, v| !v.is_null());
    if fields.iter().any(|(k, v)| {
        !matches!(
            k.as_str(),
            "idempotency_key"
                | "title"
                | "folder"
                | "cwd"
                | "backend"
                | "model"
                | "effort"
                | "provider_connection"
        ) || !v.is_string()
    }) {
        return Err(error(422, "Invalid chat settings"));
    }
    let key = fields
        .remove("idempotency_key")
        .ok_or_else(|| error(422, "Missing idempotency key"))?;
    crate::inbox::mcp::stable_key(key.as_str().unwrap_or(""))?;
    if !request["title"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.chars().count() <= 256)
        || request["cwd"].is_string() && request["cwd"] != source["cwd"]
        || request["backend"].is_string() && request["backend"] != "codex"
    {
        return Err(error(422, "Choose a title and the current workspace"));
    }
    let hash = format!("{:x}", Sha256::digest(request.to_string()));
    let existing = rows.values().find(|r| {
        r["_agent_chat_creation"]["source_session_id"] == scope.id
            && r["_agent_chat_creation"]["idempotency_key"] == key
    });
    let row = if let Some(r) = existing {
        if r["_agent_chat_creation"]["request_hash"] != hash {
            return Err(error(409, "Chat settings differ from previous request"));
        }
        r.as_ref().clone()
    } else {
        request["cwd"] = source["cwd"].clone();
        request["backend"] = json!("codex");
        request["provider_jobs_access"] = json!("blocked");
        request["codex_sandbox_mode"] = json!("read-only");
        let meta = json!({"source_session_id":scope.id,"source_run_id":scope.run,"idempotency_key":key,"request_hash":hash,"admission_id":format!("grant_admission_{}",uuid::Uuid::new_v4().simple())});
        create_inner(state.clone(), request, Some((scope, meta))).await?
    };
    let mut summary = json!({});
    for k in [
        "id",
        "title",
        "folder",
        "cwd",
        "backend",
        "model",
        "effort",
        "codex_provider",
        "provider_connection",
    ] {
        summary[k] = row[k].clone()
    }
    Ok(
        json!({"ok":true,"session":summary,"created":existing.is_none(),"duplicate":existing.is_some()}),
    )
}
async fn create_inner(
    state: Arc<ServiceState>,
    mut request: Value,
    agent: Option<(crate::inbox::mcp::Scope, Value)>,
) -> Result<Value, Error> {
    state
        .ownership
        .validate()
        .map_err(|_| error(503, "state ownership changed"))?;
    if state.native_desktop_preview {
        let fields = request
            .as_object_mut()
            .ok_or_else(|| error(422, "session must be an object"))?;
        let backend = match fields.get("backend").and_then(Value::as_str) {
            Some("claude") => "claude",
            Some("gemini") => "gemini",
            _ => "codex",
        };
        if backend != "codex"
            && ["claude_permission_mode", "gemini_permission_mode"]
                .iter()
                .any(|k| {
                    fields
                        .get(*k)
                        .is_some_and(|v| !v.is_null() && v != "default")
                })
        {
            return Err(error(422, "Only default approval mode is supported"));
        }
        for (key, value) in [("backend", backend), ("codex_approval_policy", "never")] {
            if fields
                .get(key)
                .is_some_and(|actual| !actual.is_null() && actual != value)
            {
                return Err(error(
                    422,
                    "Choose Codex, Claude or Gemini with default provider controls",
                ));
            }
            fields.insert(key.into(), json!(value));
        }
        match fields.get("codex_sandbox_mode") {
            None | Some(Value::Null) => {
                fields.insert("codex_sandbox_mode".into(), json!("read-only"));
            }
            Some(mode) if mode == "read-only" => {}
            Some(mode)
                if mode == "workspace-write"
                    && fields.get("cwd").and_then(Value::as_str).is_some_and(|p| {
                        std::path::Path::new(p).is_absolute()
                            && std::path::Path::new(p).parent().is_some()
                    }) => {}
            _ => {
                return Err(error(
                    422,
                    "Choose read-only or workspace-write with an explicit project directory",
                ));
            }
        }
        if fields
            .get("provider_jobs_access")
            .is_none_or(Value::is_null)
        {
            fields.insert("provider_jobs_access".into(), json!("blocked"));
        } else if !matches!(
            fields["provider_jobs_access"].as_str(),
            Some("blocked" | "read_only" | "full")
        ) {
            return Err(error(422, "Invalid jobs access"));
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
    let cwd = session_path(cwd);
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
        agent_created: agent.is_some(),
        max_prompt_chars: 100_000,
    };
    let directory = state.state_directory.clone();
    let events = state.events.clone();
    let connection = state.codex_connections.clone();
    let native_send = state.turn_receipts.is_some();
    let owner = state.clone();
    let receipt = state.sessions.committed_workflow(Box::new(move |snapshot| Box::pin(async move {
        let store = application_events::Store::open(&directory)?;
        store.recover(&snapshot)?;
        if snapshot.records.contains_key(&id) { return Err(error(409, "session already exists")); }
        if let Some(connection)=&connection {
            let backend=creation::backend(&input.request,&input.default_backend).map_err(Error::from)?;
            input.runtime=connection.preview(json!({"backend":backend}),input.request.clone()).await?;
        }
        let peers = snapshot.records.values().map(|v| v.as_ref().clone()).collect::<Vec<_>>();
        let mut row = input.prepare(&peers).map_err(Error::from)?;
        if let Some((scope,meta))=agent{scope.creation(&owner,&snapshot.records)?;row["_agent_chat_creation"]=meta;}
        if native_send && matches!(row["backend"].as_str(),Some("codex"|"claude"|"gemini")) {
            row["_native_text_send"] = json!(1);
        }
        row["latest_event_seq"] = json!(1);
        row["latest_event_type"] = json!("session_created");
        row["latest_event_at"] = json!(now);
        let facts=session_facts::for_row(connection.as_ref(),&row,Some(true),false).await;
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

// Only shorten a canonical path if the ordinary drive path round-trips.
pub(crate) fn session_path(cwd: std::path::PathBuf) -> std::path::PathBuf {
    #[cfg(windows)]
    if let Some(path) = cwd
        .to_str()
        .and_then(|s| s.strip_prefix(r"\\?\"))
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_absolute() && p.canonicalize().is_ok_and(|resolved| resolved == cwd))
    {
        return path;
    }
    cwd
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
