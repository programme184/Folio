//! The CLI owns the browser exchange. Never return raw CLI output.
use super::{
    ServiceState,
    admin_codex_provider::{error, response},
};
use agentsdock_sessions::registry::Result;
use axum::{Router, body::Bytes, extract::State, response::Response, routing::post};
use serde_json::{Value, json};
use std::{process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Child,
    sync::{Mutex, mpsc},
    time::{Instant, timeout},
};
#[derive(Default)]
pub(crate) struct Login(Mutex<Option<Pending>>);
impl Login {
    pub(crate) fn busy(&self) -> bool {
        self.0.try_lock().map_or(true, |p| p.is_some())
    }
}
struct Pending {
    id: String,
    child: Child,
    #[cfg(windows)]
    _job: Option<std::os::windows::io::OwnedHandle>,
    deadline: Instant,
}
type S = State<Arc<ServiceState>>;
pub(super) fn routes() -> Router<Arc<ServiceState>> {
    Router::new()
        .route("/api/admin/claude/auth/login", post(start).delete(cancel))
        .route("/api/admin/claude/auth/login/complete", post(complete))
}
async fn terminate(mut p: Pending) {
    let _ = p.child.start_kill();
    let _ = timeout(Duration::from_secs(3), p.child.wait()).await;
}
async fn cancel(State(s): S) -> Response {
    let mut guard = s.provider_settings.1.0.lock().await;
    if let Some(p) = guard.take() {
        terminate(p).await
    }
    response(Ok(json!({"cancelled":true})))
}
fn url(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    (u.scheme() == "https"
        && matches!(
            u.host_str(),
            Some("claude.com" | "claude.ai" | "platform.claude.com")
        )
        && u.path().ends_with("/authorize")
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none())
    .then(|| u.to_string())
}
async fn pump(mut stream: impl AsyncRead + Unpin, tx: mpsc::Sender<String>) {
    let mut buf = [0u8; 1024];
    let mut word = Vec::new();
    let mut total = 0usize;
    let mut sent = false;
    while let Ok(n) = stream.read(&mut buf).await {
        if n == 0 {
            break;
        }
        if sent || total >= 65536 {
            continue;
        }
        total += n;
        for &b in &buf[..n] {
            if b.is_ascii_whitespace() || matches!(b, b'"' | b'\'' | b'<' | b'>' | 27) {
                if let Some(link) = std::str::from_utf8(&word).ok().and_then(url) {
                    let _ = tx.send(link).await;
                    sent = true;
                    break;
                }
                word.clear()
            } else {
                word.push(b)
            }
        }
    }
}
async fn start(State(s): S) -> Response {
    response(begin(s).await)
}
async fn begin(s: Arc<ServiceState>) -> Result<Value> {
    let unavailable = || error(503, "Claude Code is unavailable");
    s.ownership.validate().map_err(|_| unavailable())?;
    let mut guard = s.provider_settings.1.0.lock().await;
    if let Some(p) = guard.take() {
        terminate(p).await
    }
    let mut cmd = crate::provider_runtime::program::command(true).ok_or_else(unavailable)?;
    cmd.current_dir(std::env::home_dir().ok_or_else(unavailable)?)
        .args(["auth", "login", "--claudeai"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for key in [
        "AGENTSDOCK_AGENT_TOKEN",
        "ZENITHDOCK_AGENT_TOKEN",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
    ] {
        cmd.env_remove(key);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    #[cfg(windows)]
    let (mut child, _job) =
        agentsdock_providers::spawn_owned(&mut cmd).map_err(|_| unavailable())?;
    #[cfg(not(windows))]
    let mut child = cmd.spawn().map_err(|_| unavailable())?;
    let (tx, mut rx) = mpsc::channel(2);
    tokio::spawn(pump(
        child.stdout.take().ok_or_else(unavailable)?,
        tx.clone(),
    ));
    tokio::spawn(pump(child.stderr.take().ok_or_else(unavailable)?, tx));
    let link = timeout(Duration::from_secs(20), rx.recv())
        .await
        .ok()
        .flatten()
        .ok_or_else(|| error(502, "Claude Code did not offer a sign-in link"))?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let deadline = Instant::now() + Duration::from_secs(600);
    *guard = Some(Pending {
        id: id.clone(),
        child,
        #[cfg(windows)]
        _job,
        deadline,
    });
    let weak = Arc::downgrade(&s);
    tokio::spawn(async move {
        tokio::time::sleep_until(deadline).await;
        if let Some(s) = weak.upgrade() {
            let mut guard = s.provider_settings.1.0.lock().await;
            if let Some(p) = guard.take_if(|v| v.deadline == deadline) {
                terminate(p).await
            }
        }
    });
    Ok(json!({"login_id":id,"url":link}))
}
async fn complete(State(s): S, body: Bytes) -> Response {
    response(
        async {
            let invalid = || error(400, "Paste the code from the Claude page");
            let stale = || error(409, "Sign-in expired. Start again.");
            if body.len() > 4096 {
                return Err(error(413, "Code too large"));
            }
            let v: Value = serde_json::from_slice(&body).map_err(|_| invalid())?;
            let id = v["login_id"]
                .as_str()
                .filter(|t| t.len() == 32 && t.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or_else(invalid)?;
            let code = v["code"]
                .as_str()
                .map(str::trim)
                .filter(|t| {
                    (8..=512).contains(&t.len())
                        && t.bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"._~+/#=-".contains(&b))
                })
                .ok_or_else(invalid)?;
            let mut guard = s.provider_settings.1.0.lock().await;
            let mut p = guard.take_if(|v| v.id == id).ok_or_else(stale)?;
            if Instant::now() >= p.deadline {
                return Err(stale());
            }
            let result = timeout(Duration::from_secs(60), async {
                let mut input = p.child.stdin.take().ok_or_else(stale)?;
                input
                    .write_all(format!("{code}\n").as_bytes())
                    .await
                    .map_err(|_| stale())?;
                drop(input);
                p.child.wait().await.map_err(|_| stale())
            })
            .await
            .map_err(|_| error(504, "Claude Code sign-in timed out"))??;
            if !result.success() {
                return Err(error(422, "Claude Code rejected the code"));
            }
            Ok(json!({"signed_in":true}))
        }
        .await,
    )
}
