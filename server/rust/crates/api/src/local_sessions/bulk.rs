//! Import under a per-user lock. Journal intent and registry commit share
//! the normal creation transaction, so no partly imported row is published.
use super::*;
use crate::{session_creation, session_facts};
use agentsdock_sessions::{
    application_events, creation,
    registry::{Command, CommittedStep, Error},
};
use axum::Json;
use std::{fs::File, io};
use uuid::Uuid;

pub(super) fn lock(home: &Path) -> io::Result<File> {
    use agentsdock_storage::private_directory::Directory;
    let directory = Directory::open(home, false)?
        .child(".config", false)?
        .child("agents-server-manager", false)?;
    #[cfg(windows)]
    let file = directory.lock_file("history-import.lock")?;
    #[cfg(unix)]
    let file = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        directory.validate()?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(home.join(".config/agents-server-manager/history-import.lock"))?;
        let m = file.metadata()?;
        if !m.is_file() || !ownership::safe(&m) || m.nlink() != 1 || m.mode() & 0o077 != 0 {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        directory.validate()?;
        file
    };
    file.try_lock().map_err(io::Error::from)?;
    Ok(file)
}
struct Request {
    backend: String,
    id: String,
    cwd: Option<String>,
    title: Option<String>,
    custom: bool,
}
impl Request {
    fn parse(v: &Value) -> Option<Self> {
        let backend = v["backend"].as_str()?;
        if !matches!(backend, "claude" | "codex" | "cursor" | "gemini") {
            return None;
        }
        let raw = v["provider_session_id"].as_str()?;
        let id = raw.trim();
        if raw.chars().count() > 256
            || !valid(id)
            || !v["provider_connection"].is_null() && v["provider_connection"] != "custom"
        {
            return None;
        }
        let field = |key: &str, max: usize| -> Option<Option<String>> {
            if v[key].is_null() {
                return Some(None);
            }
            let s = v[key].as_str()?;
            if s.chars().count() > max || s.contains('\0') {
                return None;
            }
            Some((!s.trim().is_empty()).then(|| s.trim().into()))
        };
        Some(Self {
            backend: backend.into(),
            id: id.into(),
            title: field("title", 240)?,
            cwd: field("cwd", 16384)?,
            custom: v["provider_connection"] == "custom",
        })
    }
    fn failed(&self, code: &str, message: &str) -> Value {
        json!({"backend":self.backend,"provider_session_id":self.id,"ok":false,"session_id":null,"imported":0,"code":code,"error":message})
    }
}
pub(crate) async fn import(
    State(s): State<Arc<ServiceState>>,
    Json(body): Json<Value>,
) -> Response {
    response(run(s, body).await)
}
async fn run(s: Arc<ServiceState>, body: Value) -> Result<Value, Error> {
    let requests = body["items"]
        .as_array()
        .filter(|v| v.len() <= 25)
        .and_then(|v| v.iter().map(Request::parse).collect::<Option<Vec<_>>>())
        .ok_or_else(|| error(422, "Invalid import items"))?;
    if requests.is_empty() {
        return Err(error(400, "items must not be empty"));
    }
    let unavailable = || error(503, "Local history import is busy or unavailable");
    s.ownership.validate().map_err(|_| unavailable())?;
    let cursor = requests.iter().any(|r| r.backend == "cursor");
    let gemini = requests.iter().any(|r| r.backend == "gemini");
    let state = s.clone();
    let (guard, mut known, candidates) = tokio::task::spawn_blocking(move || {
        let home =
            env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).or_else(std::env::home_dir)?;
        let guard = Arc::new(lock(&home).ok()?);
        let mut keys = Keys::new();
        ownership::extend(&mut keys, &home, &state.state_directory).ok()?;
        let mut rows = native::scan(&home, state.codex_home.clone());
        if cursor {
            rows.extend(optional::cursor(&home)?)
        }
        if gemini {
            rows.extend(optional::gemini(&home)?)
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.modified));
        let mut candidates = HashMap::new();
        for c in rows {
            let k = (c.backend.to_owned(), c.id.clone());
            if !keys.contains(&k) {
                candidates.entry(k).or_insert(c);
            }
            if candidates.len() == 500 {
                break;
            }
        }
        Some((guard, keys, candidates))
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(unavailable)?;
    for row in s.sessions.snapshot().await?.records.values() {
        ownership::claim(&mut known, row, &s.default_backend)
    }
    let mut requested = Keys::new();
    let mut results = vec![];
    for r in requests {
        let key = (r.backend.clone(), r.id.clone());
        let result = if r.custom && r.backend != "gemini" {
            r.failed(
                "invalid_connection",
                "API binding on import is only supported for Gemini.",
            )
        } else if !requested.insert(key.clone()) {
            r.failed(
                "duplicate_request",
                "This local session appears more than once in the import request.",
            )
        } else if known.contains(&key) {
            r.failed("already_imported", "This local session is already in use.")
        } else if let Some(c) = candidates.get(&key) {
            if r.cwd.is_some() && r.cwd != c.cwd {
                r.failed(
                    "candidate_changed",
                    "The transcript workspace changed. Refresh and try again.",
                )
            } else if r.custom {
                r.failed("import_failed", "Gemini API binding is unavailable.")
            } else {
                let candidate = c.clone();
                match tokio::task::spawn_blocking(move || history::read(&candidate, Value::Null, 0))
                    .await
                {
                    Ok(Some(items)) if items.rows.is_empty() => r.failed(
                        "no_messages",
                        "The transcript contains no importable chat messages.",
                    ),
                    Ok(Some(items)) => {
                        let count = items.rows.len();
                        match commit(&s, guard.clone(), c.clone(), r.title.clone(), items).await {
                            Ok(id) => {
                                json!({"backend":r.backend,"provider_session_id":r.id,"session_id":id,"ok":true,"imported":count})
                            }
                            Err(e) if e.status == 409 => r.failed(
                                "already_imported",
                                "This local session is already in use.",
                            ),
                            Err(e) => r.failed("import_failed", &e.message),
                        }
                    }
                    _ => r.failed("import_failed", "Transcript changed or could not be read."),
                }
            }
        } else {
            r.failed(
                "not_found",
                "The selected local transcript is no longer available.",
            )
        };
        results.push(result);
    }
    Ok(json!({"results":results}))
}
async fn commit(
    s: &Arc<ServiceState>,
    guard: Arc<File>,
    c: Candidate,
    title: Option<String>,
    items: history::Loaded,
) -> Result<Value, Error> {
    s.ownership
        .validate()
        .map_err(|_| error(503, "State ownership changed"))?;
    let now = session_creation::timestamp()?;
    let id = Uuid::new_v4().simple().to_string();
    let cwd = match c.cwd.as_ref() {
        Some(path) => PathBuf::from(path),
        None => std::env::current_dir().map_err(|_| error(500, "No default workspace"))?,
    };
    if !cwd.is_dir() {
        return Err(error(400, "Workspace does not exist"));
    }
    let title = title
        .map(Value::String)
        .unwrap_or_else(|| c.clone().public()["label"].clone());
    let request = json!({"backend":c.backend,"provider_session_id":c.id,"title":title,
 "provider_jobs_access":"blocked","codex_sandbox_mode":"read-only","codex_approval_policy":"never"});
    let input = creation::Request {
        request,
        id: id.clone(),
        now: now.clone(),
        cwd: cwd.to_string_lossy().into_owned(),
        default_backend: s.default_backend.clone(),
        runtime: json!({"codex_provider":"default","provider_connection":"default"}),
        defaults: session_creation::defaults(),
        parent_id: Value::Null,
        provider_title: Value::Null,
        fork: false,
        importing: true,
        agent_created: false,
        max_prompt_chars: 100000,
    };
    let directory = s.state_directory.clone();
    let native = c.backend == "codex" && s.turn_receipts.is_some();
    let events = s.events.clone();
    let receipt=s.sessions.committed_workflow(Box::new(move|snapshot|Box::pin(async move{
 let store=application_events::Store::open(&directory)?;
 store.recover(&snapshot)?;
 let mut current=Keys::new();
 for peer in snapshot.records.values(){ownership::claim(&mut current,peer,&input.default_backend)}
 if current.contains(&(c.backend.to_owned(),c.id.clone())){return Err(error(409,"Already imported"))}
 let peers=snapshot.records.values().map(|v|v.as_ref().clone()).collect::<Vec<_>>();
 let mut row=input.prepare(&peers).map_err(Error::from)?;
 for k in ["_history_import_initializing","_fork_initializing"]{row.as_object_mut().unwrap().remove(k);}
 row["_native_import"]=json!(1);
 if native{row["_native_text_send"]=json!(1)}
 row["latest_event_seq"]=json!(1);
 row["latest_event_type"]=json!("session_created");
 row["latest_event_at"]=json!(now);
 let created=json!({"seq":1,"type":"session_created","id":format!("evt_{}",&Uuid::new_v4().simple().to_string()[..16]),"ts":now,"session_id":id,"native_import":true,"session":row});
 let mut journal=history::journal(&c,&id,&now,1,items.rows);
 journal.insert(0,created);
 row["_native_history_cursor"]=items.checkpoint;
 row["_native_history_cursor"]["through"]=json!(journal.len());
 let outgoing=journal.iter().map(session_facts::public_event).collect::<Option<Vec<_>>>().ok_or_else(||error(503,"History projection unavailable"))?;
 let tip=journal.last().unwrap();
 row["latest_event_seq"]=tip["seq"].clone();
 row["latest_event_type"]=tip["type"].clone();
 row["latest_event_at"]=tip["ts"].clone();
 store.prepare(&snapshot,&row,&journal)?;
 Ok(CommittedStep::Commit{command:Command::InsertPrepared(row),next:Box::new(move|snapshot|Box::pin(async move{
 let _guard=guard;
 store.recover(&snapshot)?;
 for event in outgoing{events.publish(event)}
 Ok(CommittedStep::Done(json!(id)))
 }))})
 }))).await?;
    Ok(receipt.value)
}
