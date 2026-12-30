//! Each native editor connection owns one stdio language server.
use super::{
    Result as WorkspaceResult, ServiceState, Workspace, preview_enabled, std_io_error,
    with_workspace,
};
use crate::session_events::close;
use axum::{
    extract::{
        Path, RawQuery, State,
        ws::{Message, WebSocket, WebSocketUpgrade},
    },
    http::HeaderMap,
    response::Response,
};
use serde_json::{Value, json};
use std::{
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::Command,
    time::timeout,
};
const PROTOCOL: &str = "agentsdock-intelligence-v1";
const MAX: usize = 32 * 1024 * 1024;
const LANGS: [(&str, &str, &str); 2] = [
    (
        "python",
        "pyright-langserver",
        "Install Pyright in this project's environment or make pyright-langserver available on the server PATH.",
    ),
    (
        "typescript",
        "typescript-language-server",
        "Install typescript-language-server and TypeScript in this project or on the server PATH.",
    ),
];
fn executable(p: &FsPath) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(windows)]
    {
        p.is_file()
    }
}
fn locate(root: &FsPath, name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|p| root.join(p).join(name))
        .find(|p| executable(p))
}
fn command(root: &FsPath, lang: &str, binary: &str) -> Option<Command> {
    #[cfg(windows)]
    {
        // Avoid npm's command wrappers. Launch Node with an absolute JS entry.
        let mut modules = vec![root.join("node_modules")];
        if let Ok(exe) = std::env::current_exe() {
            for dir in exe.ancestors().skip(1).take(3) {
                modules.push(dir.join("runtime/language-tools/node_modules"));
            }
        }
        if let Some(base) = std::env::var_os("LOCALAPPDATA") {
            modules.push(
                PathBuf::from(base).join(
                    "Programs/Folio/resources/folio-server/runtime/language-tools/node_modules",
                ),
            );
        }
        let node = modules
            .iter()
            .skip(1)
            .map(|d| d.join("node-win-x64/bin/node.exe"))
            .find(|p| executable(p))
            .or_else(|| locate(root, "node.exe"));
        let entry = if lang == "python" {
            "pyright/langserver.index.js"
        } else {
            "typescript-language-server/lib/cli.mjs"
        };
        if let (Some(node), Some(js)) = (
            node,
            modules.iter().map(|d| d.join(entry)).find(|p| p.is_file()),
        ) {
            let mut c = Command::new(node);
            c.arg(js);
            return Some(c);
        }
        let name = format!("{binary}.exe");
        let local = root.join(".venv/Scripts").join(&name);
        Some(Command::new(if executable(&local) {
            local
        } else {
            locate(root, &name)?
        }))
    }
    #[cfg(unix)]
    {
        let mut local = vec![root.join("node_modules/.bin").join(binary)];
        if lang == "python" {
            local.insert(0, root.join(".venv/bin").join(binary));
            if let Ok(exe) = std::env::current_exe() {
                if let Some(dir) = exe.parent() {
                    local.push(dir.join(".venv/bin").join(binary))
                }
            }
        }
        Some(Command::new(
            local
                .into_iter()
                .find(|p| executable(p))
                .or_else(|| locate(root, binary))?,
        ))
    }
}
fn identity(ws: &Workspace) -> WorkspaceResult<(u64, u64)> {
    let fd = ws.open()?;
    #[cfg(windows)]
    {
        fd.file_identity().map_err(std_io_error)
    }
    #[cfg(unix)]
    {
        let st = rustix::fs::fstat(fd).map_err(super::io_error)?;
        Ok((st.st_dev as u64, st.st_ino as u64))
    }
}
fn uri(root: &FsPath) -> WorkspaceResult<String> {
    url::Url::from_file_path(root)
        .map(|v| v.to_string())
        .map_err(|_| super::invalid_path())
}
pub(crate) async fn status(State(s): State<Arc<ServiceState>>, Path(id): Path<String>) -> Response {
    with_workspace(s,id,|ws|{
        let before=identity(&ws)?;
        let languages=LANGS.map(|(id,bin,hint)|if command(&ws.root,id,bin).is_some(){json!({"id":id,"available":true})}
            else{json!({"id":id,"available":false,"message":format!("{bin} is not installed for this workspace."),"install_hint":hint})});
        if before!=identity(&ws)?{return Err(super::conflict())}
        Ok(json!({"root":ws.root,"root_uri":uri(&ws.root)?,"languages":languages}))
    }).await
}
type Failure = (u16, &'static str);
type Result<T> = std::result::Result<T, Failure>;
const CHANGED: Failure = (4409, "Workspace changed. Reopen the editor.");
const IO: Failure = (1011, "Language server connection failed.");
const INVALID: Failure = (1011, "Invalid language server message.");
struct Root {
    path: PathBuf,
    identity: (u64, u64),
    uri: String,
}
impl Root {
    async fn select(s: &ServiceState, id: &str) -> Result<Self> {
        if !preview_enabled(s) || s.ownership.validate().is_err() {
            return Err(CHANGED);
        }
        let rows = s.sessions.snapshot().await.map_err(|_| CHANGED)?;
        let row = rows.records.get(id).ok_or((4404, "Chat not found."))?;
        let path = PathBuf::from(row["cwd"].as_str().ok_or(CHANGED)?);
        if !path.is_absolute()
            || path.components().any(|c| {
                matches!(
                    c,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
        {
            return Err(CHANGED);
        }
        let ws = Workspace {
            root: path,
            archived: false,
        };
        let identity = identity(&ws).map_err(|_| CHANGED)?;
        Ok(Self {
            identity,
            uri: uri(&ws.root).map_err(|_| CHANGED)?,
            path: ws.root,
        })
    }
    async fn check(&self, s: &ServiceState, id: &str) -> Result<()> {
        let next = Self::select(s, id).await?;
        if next.path != self.path || next.identity != self.identity {
            return Err(CHANGED);
        }
        Ok(())
    }
    fn initialize(&self, msg: &mut Value, lang: &str) -> Result<()> {
        if msg["method"] != "initialize" {
            return Ok(());
        }
        let p = msg["params"].as_object_mut().ok_or(INVALID)?;
        if lang == "typescript"
            && p.remove("initializationOptions")
                .is_some_and(|v| v["tsserver"]["useSyntaxServer"] == "never")
        {
            p.insert(
                "initializationOptions".into(),
                json!({"tsserver":{"useSyntaxServer":"never"}}),
            );
        } else {
            p.remove("initializationOptions");
        }
        p.insert("processId".into(), Value::Null);
        p.insert("rootUri".into(), json!(self.uri));
        p.insert("rootPath".into(), json!(self.path));
        p.insert("workspaceFolders".into(),json!([{"uri":self.uri,"name":self.path.file_name().unwrap_or_default().to_string_lossy()}]));
        Ok(())
    }
}
fn rpc(data: &[u8]) -> Result<Value> {
    let v: Value = serde_json::from_slice(data).map_err(|_| INVALID)?;
    if v["jsonrpc"] != "2.0" || (!v["method"].is_string() && v.get("id").is_none()) {
        return Err(INVALID);
    }
    Ok(v)
}
async fn frame(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Result<Option<Value>> {
    let mut length = None;
    let mut left = 65536;
    loop {
        let mut line = vec![];
        let n = (&mut *reader)
            .take(left)
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| IO)?;
        if n == 0 && left == 65536 {
            return Ok(None);
        }
        left -= n as u64;
        let line = std::str::from_utf8(&line)
            .map_err(|_| INVALID)?
            .strip_suffix("\r\n")
            .ok_or(INVALID)?;
        if line.is_empty() {
            break;
        }
        let (k, v) = line.split_once(':').ok_or(INVALID)?;
        if k.eq_ignore_ascii_case("content-length") {
            let v = v.trim();
            if length.is_some() || !v.bytes().all(|b| b.is_ascii_digit()) {
                return Err(INVALID);
            }
            length = Some(v.parse::<usize>().map_err(|_| INVALID)?)
        }
    }
    let mut body = vec![0; length.filter(|&n| n <= MAX).ok_or(INVALID)?];
    reader.read_exact(&mut body).await.map_err(|_| INVALID)?;
    rpc(&body).map(Some)
}
#[cfg(windows)]
struct Group {
    _job: std::os::windows::io::OwnedHandle,
}
#[cfg(windows)]
impl Group {
    fn attach(child: &tokio::process::Child) -> Result<Self> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;
        let process = child.raw_handle().ok_or(IO)?;
        // SAFETY: a successful CreateJobObjectW returns a new owned kernel handle.
        // The child and job handles stay alive through assignment.
        unsafe {
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(IO);
            }
            let owner = OwnedHandle::from_raw_handle(handle);
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                handle,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            ) == 0
                || AssignProcessToJobObject(handle, process) == 0
            {
                return Err(IO);
            }
            Ok(Self { _job: owner })
        }
    }
}
#[cfg(unix)]
struct Group(i32);
#[cfg(unix)]
impl Group {
    fn attach(child: &tokio::process::Child) -> Result<Self> {
        Ok(Self(child.id().ok_or(IO)? as i32))
    }
}
#[cfg(unix)]
impl Drop for Group {
    fn drop(&mut self) {
        // SAFETY: the child leads its own process group and has not been reaped.
        unsafe {
            libc::kill(-self.0, libc::SIGKILL);
        }
    }
}
async fn serve(socket: &mut WebSocket, s: &ServiceState, id: &str, lang: &str) -> Result<()> {
    let (_, bin, hint) = LANGS
        .iter()
        .find(|v| v.0 == lang)
        .ok_or((4404, "Unsupported intelligence language."))?;
    let root = Root::select(s, id).await?;
    let mut cmd = command(&root.path, lang, bin).ok_or((1011, *hint))?;
    cmd.arg("--stdio")
        .current_dir(&root.path)
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .env_clear();
    for k in [
        "PATH",
        "HOME",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
        "SystemRoot",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "TMPDIR",
        "LANG",
        "LC_ALL",
        "USER",
        "USERNAME",
    ] {
        if let Some(v) = std::env::var_os(k) {
            cmd.env(k, v);
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    #[cfg(unix)]
    cmd.process_group(0);
    root.check(s, id).await?;
    let mut child = cmd.spawn().map_err(|_| IO)?;
    let group = Group::attach(&child)?;
    let mut input = child.stdin.take().ok_or(IO)?;
    let mut reader = BufReader::new(child.stdout.take().ok_or(IO)?);
    // Keep a partially read LSP frame alive while the editor writes to stdin.
    let result=async{
        root.check(s,id).await?;
        let mut read=Box::pin(frame(&mut reader));
        loop{
            tokio::select!{
                event=socket.recv()=>{
                    let Some(message)=event else{return Ok(())};
                    let text=match message.map_err(|_|IO)?{
                        Message::Text(t)=>t,Message::Close(_)=>return Ok(()),
                        Message::Ping(_)|Message::Pong(_)=>continue,_=>return Err(INVALID)
                    };
                    root.check(s,id).await?;
                    let mut msg=rpc(text.as_bytes())?;
                    root.initialize(&mut msg,lang)?;
                    let json=msg.to_string();
                    let wire=format!("Content-Length: {}\r\n\r\n{}",json.len(),json);
                    timeout(Duration::from_secs(30),input.write_all(wire.as_bytes())).await.map_err(|_|IO)?.map_err(|_|IO)?;
                }
                message=&mut read=>{
                    let Some(msg)=message? else{return Ok(())};
                    root.check(s,id).await?;
                    timeout(Duration::from_secs(30),socket.send(Message::Text(msg.to_string().into()))).await.map_err(|_|IO)?.map_err(|_|IO)?;
                    drop(read);
                    read=Box::pin(frame(&mut reader));
                }
            }
        }
    }.await;
    drop(input);
    drop(group);
    let _ = child.kill().await;
    result
}
#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    #[tokio::test]
    async fn dropping_editor_job_terminates_its_running_child() {
        let mut child = Command::new("node.exe")
            .args(["-e", "console.log('ready');setInterval(()=>{},1000)"])
            .creation_flags(0x08000000)
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let group = Group::attach(&child).unwrap();
        let mut reader = BufReader::new(child.stdout.take().unwrap()).lines();
        assert_eq!(
            timeout(Duration::from_secs(5), reader.next_line())
                .await
                .unwrap()
                .unwrap()
                .as_deref(),
            Some("ready")
        );
        assert!(child.try_wait().unwrap().is_none());
        drop(group);
        timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
    }
    #[tokio::test]
    async fn exact_utf8_frame_and_bounded_headers() {
        let msg = json!({"jsonrpc":"2.0","method":"测试"});
        let wire = format!("Content-Length: {}\r\n\r\n{}", msg.to_string().len(), msg);
        let mut reader = BufReader::with_capacity(1, wire.as_bytes());
        assert_eq!(frame(&mut reader).await.unwrap(), Some(msg));
        assert!(frame(&mut reader).await.unwrap().is_none());
        for bad in [
            "Content-Length: 100\r\n\r\n{}",
            "Content-Length: 50000000\r\n\r\n",
            "Content-Length: 1\r\nContent-Length: 1\r\n\r\n1",
            "broken\r\n\r\n",
        ] {
            assert!(frame(&mut bad.as_bytes()).await.is_err())
        }
    }
    #[test]
    fn initialize_binds_directory_and_strips_programs() {
        let root = Root {
            path: PathBuf::from("actual"),
            identity: (1, 2),
            uri: "file:///actual".into(),
        };
        for lang in ["typescript", "python"] {
            let mut message = json!({"method":"initialize","params":{"processId":10,"rootPath":"wrong","rootUri":"wrong","workspaceFolders":[],"initializationOptions":{"tsserver":{"path":"wrong","useSyntaxServer":"never"}}}});
            root.initialize(&mut message, lang).unwrap();
            assert!(!message.to_string().contains("wrong"));
            assert_eq!(message["params"]["workspaceFolders"][0]["uri"], root.uri);
            assert!(message["params"]["processId"].is_null());
            assert_eq!(
                message["params"]["initializationOptions"].is_object(),
                lang == "typescript"
            );
        }
    }
}
pub(crate) async fn upgrade(
    State(s): State<Arc<ServiceState>>,
    Path((id, lang)): Path<(String, String)>,
    headers: HeaderMap,
    q: RawQuery,
    ws: WebSocketUpgrade,
) -> Response {
    let protocols = headers
        .get_all("sec-websocket-protocol")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(',').map(str::trim))
        .collect::<Vec<_>>();
    let offered = protocols.contains(&PROTOCOL);
    let authorized = agentsdock_identity::websocket_token_subprotocol(&s.token, &protocols)
        .is_some()
        && protocols
            .iter()
            .filter(|v| v.starts_with("agentsdock-token."))
            .count()
            == 1
        && !headers.keys().any(|k| {
            matches!(
                k.as_str(),
                "origin" | "cookie" | "authorization" | "x-agentsdock-token" | "x-zenithdock-token"
            ) || k.as_str().starts_with("sec-fetch-")
        });
    ws.max_message_size(MAX)
        .protocols([PROTOCOL])
        .on_upgrade(move |mut socket| async move {
            if !authorized {
                return close(&mut socket, 4401, "unauthorized").await;
            }
            if !offered {
                return close(&mut socket, 4406, "protocol required").await;
            }
            if q.0.is_some() {
                return close(&mut socket, 4400, "unexpected query").await;
            }
            match serve(&mut socket, &s, &id, &lang).await {
                Ok(()) => close(&mut socket, 1000, "closed").await,
                Err((code, message)) => {
                    let _ = socket
                        .send(Message::Text(
                            json!({"type":"intelligence_error","message":message})
                                .to_string()
                                .into(),
                        ))
                        .await;
                    close(&mut socket, code, "intelligence unavailable").await
                }
            }
        })
}
