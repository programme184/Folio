//! Per-chat pseudoconsoles survive a desktop disconnect until explicitly closed.
mod console;
mod panes;
mod stream;
use super::{
    ServiceState,
    session_creation::timestamp,
    session_metadata::{error, response},
};
use agentsdock_sessions::registry::Error;
use axum::{
    Json, Router,
    extract::{Path, RawQuery, State},
    response::Response,
    routing::{get, post},
};
use console::Console;
use portable_pty::PtySize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};
type Result<T> = std::result::Result<T, Error>;
type Slot = Arc<Mutex<Option<Session>>>;
#[derive(Default)]
pub struct Store(Mutex<HashMap<String, Slot>>);
impl Store {
    // Caller holds the session lifecycle gate. WebSockets can keep their
    // own slot references, so removing the map entry alone leaks the PTYs.
    pub(crate) async fn retire(&self, id: &str) -> Result<()> {
        let slot = self.0.lock().map_err(|_| unavailable())?.remove(id);
        if let Some(slot) = slot {
            tokio::task::spawn_blocking(move || {
                let session = slot.lock().unwrap_or_else(|e| e.into_inner()).take();
                drop(session);
            })
            .await
            .map_err(|_| unavailable())?;
        }
        Ok(())
    }
    pub(crate) fn exists(&self, id: &str) -> bool {
        self.0.lock().unwrap().get(id).is_some_and(|slot| {
            slot.try_lock().map_or(true, |guard| {
                guard
                    .as_ref()
                    .is_some_and(|s| s.windows.values().any(|w| !w.done()))
            })
        })
    }
}
struct Session {
    cwd: String,
    host: Option<String>,
    windows: BTreeMap<u64, Console>,
    active: u64,
    next: u64,
    clients: Arc<AtomicUsize>,
}
fn unavailable() -> Error {
    error(503, "Terminal unavailable")
}
fn name(id: &str) -> String {
    format!(
        "zd_{}",
        id.replace('-', "_")
            .trim_matches('_')
            .chars()
            .take(80)
            .collect::<String>()
    )
}
fn size(cols: i64, rows: i64) -> PtySize {
    PtySize {
        cols: if cols == 0 {
            120
        } else {
            cols.clamp(2, 500) as u16
        },
        rows: if rows == 0 {
            36
        } else {
            rows.clamp(1, 200) as u16
        },
        ..Default::default()
    }
}
impl Session {
    fn new_window(&mut self, size: PtySize) -> Result<()> {
        if self.windows.len() >= 16 {
            return Err(error(409, "Close a terminal window before opening another"));
        }
        let console = Console::open(&self.cwd, self.host.as_deref(), size)?;
        self.windows.insert(self.next, console);
        self.active = self.next;
        self.next += 1;
        Ok(())
    }
    fn current(&self) -> &Console {
        &self.windows[&self.active]
    }
    fn resize(&mut self, size: PtySize) -> Result<()> {
        self.windows.get_mut(&self.active).unwrap().resize(size)
    }
    fn action(&mut self, body: &Value) -> Result<()> {
        let ids = self.windows.keys().copied().collect::<Vec<_>>();
        let at = ids.iter().position(|i| *i == self.active).unwrap();
        match body["action"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_lowercase()
            .as_str()
        {
            "new-window" => self.new_window(self.current().size)?,
            "next-window" => self.active = ids[(at + 1) % ids.len()],
            "previous-window" => self.active = ids[(at + ids.len() - 1) % ids.len()],
            action @ ("kill-window" | "select-window") => {
                let index = body["target"]
                    .as_str()
                    .and_then(|s| s.trim_start_matches('@').parse::<u64>().ok())
                    .filter(|i| ids.contains(i))
                    .ok_or_else(|| error(404, "Unknown terminal window"))?;
                if action == "select-window" {
                    self.active = index
                } else {
                    if ids.len() == 1 {
                        return Err(error(409, "Close the session to remove the last window"));
                    }
                    self.windows.remove(&index);
                    if self.active == index {
                        self.active = *self.windows.keys().next().unwrap()
                    }
                }
            }
            _ => return Err(error(400, "Unsupported terminal action")),
        }
        Ok(())
    }
}
fn windows(id: &str, s: Option<&Session>) -> Value {
    let mut windows = vec![];
    let mut panes = vec![];
    if let Some(s) = s {
        for (i, w) in &s.windows {
            windows.push(json!({"id":format!("@{i}"),"index":i,"name":w.command,"active":*i==s.active,"panes":1}));
        }
        let size = s.current().size;
        panes.push(json!({"id":format!("%{}",s.active),"active":true,"left":0,"top":0,"width":size.cols,"height":size.rows}));
    }
    json!({"session_id":id,"name":name(id),"exists":s.is_some(),"mouse_enabled":false,"pane_zoomed":false,"windows":windows,"panes":panes})
}
fn snapshot(id: &str, s: Option<&Session>, lines: usize, created: bool) -> Result<Value> {
    let w = s.map(Session::current);
    Ok(
        json!({"session_id":id,"name":name(id),"exists":s.is_some(),"created":created,
        "cwd":s.map(|s|&s.cwd),"command":w.map(|w|&w.command),"pane_pid":w.and_then(Console::pid),
        "attached":s.map_or(0,|s|s.clients.load(Ordering::Relaxed)),"columns":w.map(|w|w.size.cols),
        "rows":w.map(|w|w.size.rows),"lines":lines,"text":w.map_or_else(String::new,|w|w.text(lines)),"updated_at":timestamp()?}),
    )
}
fn input(body: &Value) -> Result<Vec<u8>> {
    let mut data = match body["key"].as_str().unwrap_or("") {
        "" => vec![],
        "Enter" => vec![13],
        "Escape" => vec![27],
        "Tab" => vec![9],
        "BSpace" => vec![127],
        "Up" => b"\x1b[A".to_vec(),
        "Down" => b"\x1b[B".to_vec(),
        "Right" => b"\x1b[C".to_vec(),
        "Left" => b"\x1b[D".to_vec(),
        key if key.starts_with("C-")
            && key.len() == 3
            && key.as_bytes()[2].is_ascii_alphabetic() =>
        {
            vec![key.as_bytes()[2].to_ascii_uppercase() - 64]
        }
        _ => return Err(error(400, "Unsupported key")),
    };
    data.extend_from_slice(body["text"].as_str().unwrap_or("").as_bytes());
    if body["enter"] != false {
        data.push(13)
    }
    Ok(data)
}

enum Action {
    Snapshot(usize),
    Open(Value, PtySize, Option<String>),
    Input(Value),
    Resize(PtySize),
    Windows,
    Change(Value),
    Kill,
}
async fn execute(state: Arc<ServiceState>, id: String, action: Action) -> Result<Value> {
    if !state.native_desktop_preview || state.ownership.validate().is_err() {
        return Err(unavailable());
    }
    let gate = state
        .turn_receipts
        .as_ref()
        .ok_or_else(unavailable)?
        .lifecycle(&id)
        .await?;
    let rows = state.sessions.snapshot().await?;
    let row = rows
        .records
        .get(&id)
        .ok_or_else(|| error(404, "session not found"))?;
    if agentsdock_sessions::scalar::truth(&row["archived"])
        && !matches!(action, Action::Snapshot(_) | Action::Windows | Action::Kill)
    {
        return Err(error(
            409,
            "Unarchive this chat before opening its terminal",
        ));
    }
    let cwd = row["cwd"].as_str().unwrap_or("").to_owned();
    let slot = state
        .terminals
        .0
        .lock()
        .unwrap()
        .entry(id.clone())
        .or_default()
        .clone();
    tokio::task::spawn_blocking(move||{
        let _gate=gate;
        let mut guard=slot.lock().map_err(|_|unavailable())?;
        if let Some(s)=guard.as_mut(){
            s.windows.retain(|_,w|!w.done());
            if s.windows.is_empty(){*guard=None}
            else if !s.windows.contains_key(&s.active){s.active=*s.windows.keys().next().unwrap()}
        }
        match action{
            Action::Snapshot(lines)=>snapshot(&id,guard.as_ref(),lines,false),
            Action::Windows=>Ok(windows(&id,guard.as_ref())),
            Action::Kill=>{
                let killed=guard.take().is_some();
                Ok(json!({"session_id":id,"name":name(&id),"exists":false,"killed":killed,"text":"","updated_at":timestamp()?}))
            }
            Action::Open(body,size,host)=>{
                let created=guard.is_none();
                if let Some(s)=guard.as_mut(){
                    if s.host!=host{return Err(error(409,"Close the current terminal before changing SSH host"))}
                    s.resize(size)?;
                }else{
                    let cwd=body["cwd"].as_str().filter(|s|!s.is_empty()).unwrap_or(&cwd);
                    let path=std::path::Path::new(cwd);
                    if !path.is_absolute()||!path.is_dir(){return Err(error(400,"Terminal directory unavailable"))}
                    let mut session=Session{cwd:cwd.into(),host,windows:Default::default(),active:0,next:0,clients:Default::default()};
                    session.new_window(size)?;
                    *guard=Some(session)
                }
                snapshot(&id,guard.as_ref(),240,created)
            }
            other=>{
                let s=guard.as_mut().ok_or_else(||error(404,"Terminal not open"))?;
                let mut lines=240;
                match other{
                    Action::Input(body)=>s.current().write(input(&body)?)?,
                    Action::Resize(size)=>{s.resize(size)?;lines=size.rows as usize}
                    Action::Change(body)=>{s.action(&body)?;return Ok(windows(&id,Some(s)))}
                    _=>unreachable!()
                }
                snapshot(&id,Some(s),lines,false)
            }
        }
    }).await.map_err(|_|unavailable())?
}
pub fn routes() -> Router<Arc<ServiceState>> {
    type S = State<Arc<ServiceState>>;
    type P = Path<String>;
    Router::new()
        .route("/api/sessions/{id}/tmux", get(panes::list))
        .route("/api/sessions/{id}/tmux/capture", get(panes::capture))
        .route(
            "/api/sessions/{id}/terminal",
            get(
                |State(s): S, Path(id): P, RawQuery(q): RawQuery| async move {
                    let lines = form_urlencoded::parse(q.as_deref().unwrap_or("").as_bytes())
                        .find(|(k, _)| k == "lines")
                        .and_then(|(_, v)| v.parse::<i64>().ok())
                        .filter(|i| *i != 0)
                        .unwrap_or(240)
                        .clamp(20, 2000);
                    response(execute(s, id, Action::Snapshot(lines as usize)).await)
                },
            )
            .delete(|State(s): S, Path(id): P| async move {
                response(execute(s, id, Action::Kill).await)
            }),
        )
        .route(
            "/api/sessions/{id}/terminal/windows",
            get(|State(s): S, Path(id): P| async move {
                response(execute(s, id, Action::Windows).await)
            }),
        )
        .route(
            "/api/sessions/{id}/terminal/open",
            post(
                |State(s): S, Path(id): P, Json(v): Json<Value>| async move {
                    response(execute(s, id, Action::Open(v, size(0, 0), None)).await)
                },
            ),
        )
        .route(
            "/api/sessions/{id}/terminal/input",
            post(
                |State(s): S, Path(id): P, Json(v): Json<Value>| async move {
                    response(execute(s, id, Action::Input(v)).await)
                },
            ),
        )
        .route(
            "/api/sessions/{id}/terminal/action",
            post(
                |State(s): S, Path(id): P, Json(v): Json<Value>| async move {
                    response(execute(s, id, Action::Change(v)).await)
                },
            ),
        )
        .route(
            "/api/sessions/{id}/terminal/resize",
            post(
                |State(s): S, Path(id): P, Json(v): Json<Value>| async move {
                    let (Some(cols), Some(rows)) = (v["columns"].as_i64(), v["rows"].as_i64())
                    else {
                        return response(Err(error(422, "Missing dimensions")));
                    };
                    response(execute(s, id, Action::Resize(size(cols, rows))).await)
                },
            ),
        )
}
pub use stream::routes as websocket;

#[test]
fn geometry_and_keys() {
    assert_eq!(size(-1, 999).cols, 2);
    assert_eq!(size(0, 0).rows, 36);
    assert_eq!(size(5000, 999).rows, 200);
    assert_eq!(input(&json!({"key":"C-c","enter":false})).unwrap(), vec![3]);
    assert_eq!(
        input(&json!({"key":"Up","text":"a"})).unwrap(),
        b"\x1b[Aa\r"
    );
    assert!(input(&json!({"key":"C-0"})).is_err());
}
