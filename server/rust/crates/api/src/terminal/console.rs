use super::*;
use portable_pty::{Child, CommandBuilder, MasterPty};
use std::io::{Read, Write};
use std::sync::{Mutex, mpsc};

const HISTORY: usize = 512 * 1024;
#[derive(Default)]
struct Output {
    bytes: std::collections::VecDeque<u8>,
    offset: u64,
    done: bool,
}
pub(super) struct Console {
    pub pane_id: String,
    child: Box<dyn Child + Send + Sync>,
    master: Box<dyn MasterPty + Send>,
    writer: mpsc::SyncSender<Vec<u8>>,
    output: Arc<Mutex<Output>>,
    pub size: PtySize,
    pub command: String,
}
impl Drop for Console {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
        }
        let _ = self.child.wait();
    }
}
fn command(host: Option<&str>) -> Result<(CommandBuilder, String)> {
    #[cfg(windows)]
    let path = std::path::PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(unavailable)?)
        .join("System32")
        .join(if host.is_some() {
            "OpenSSH/ssh.exe"
        } else {
            "WindowsPowerShell/v1.0/powershell.exe"
        });
    #[cfg(unix)]
    let path = std::path::PathBuf::from(if host.is_some() {
        "/usr/bin/ssh"
    } else {
        "/bin/sh"
    });
    if !path.is_file() {
        return Err(unavailable());
    }
    let mut cmd = CommandBuilder::new(&path);
    if let Some(host) = host {
        let (user, server) = host
            .split_once('@')
            .map_or((None, host), |(u, h)| (Some(u), h));
        let valid = |s: &str| {
            s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if host.starts_with('-')
            || user.is_some_and(|s| !(1..=64).contains(&s.len()) || !valid(s))
            || !server
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || server.len() > 254
            || !valid(server)
        {
            return Err(error(400, "Invalid SSH host"));
        }
        cmd.args(["-t", host]);
    } else {
        #[cfg(windows)]
        cmd.args(["-NoLogo", "-NoProfile"]);
        #[cfg(unix)]
        cmd.arg("-l");
    }
    cmd.env_clear();
    for (key, value) in std::env::vars_os() {
        let name = key.to_string_lossy().to_ascii_uppercase();
        // Windows PowerShell 5.1 should discover its own modules. Inheriting
        // a PowerShell 7 host's PSReadLine can block the first command.
        #[cfg(windows)]
        if host.is_none() && name == "PSMODULEPATH" {
            continue;
        }
        if !["AGENTSDOCK_", "ZENITHDOCK_", "ZENITHBOT_"]
            .iter()
            .any(|p| name.starts_with(p))
            && !name.ends_with("_TOKEN")
            && !name.ends_with("_API_KEY")
            && !name.ends_with("_SECRET")
        {
            cmd.env(key, value);
        }
    }
    cmd.env("TERM", "xterm-256color");
    Ok((
        cmd,
        path.file_name().unwrap().to_string_lossy().into_owned(),
    ))
}
impl Console {
    pub fn open(cwd: &str, host: Option<&str>, size: PtySize) -> Result<Self> {
        let (mut cmd, command) = command(host)?;
        cmd.cwd(cwd);
        let pair = portable_pty::native_pty_system()
            .openpty(size)
            .map_err(|_| unavailable())?;
        let mut reader = pair.master.try_clone_reader().map_err(|_| unavailable())?;
        let mut input = pair.master.take_writer().map_err(|_| unavailable())?;
        let child = pair.slave.spawn_command(cmd).map_err(|_| unavailable())?;
        drop(pair.slave);
        let (writer, rx) = mpsc::sync_channel::<Vec<u8>>(32);
        let output = Arc::new(Mutex::new(Output::default()));
        let console = Self {
            pane_id: format!("%{}", uuid::Uuid::new_v4().simple()),
            child,
            master: pair.master,
            writer,
            output: output.clone(),
            size,
            command,
        };
        // portable-pty creates ConPTY with INHERIT_CURSOR. No desktop is
        // attached yet, so consume the initial DSR and answer before allowing
        // user input. Do not replay that request into reconnecting terminals.
        #[cfg(windows)]
        let (start, ready) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .spawn(move || {
                #[cfg(windows)]
                {
                    let mut dsr = [0; 4];
                    if reader.read_exact(&mut dsr).is_err()
                        || &dsr != b"\x1b[6n"
                        || start.send(()).is_err()
                    {
                        output.lock().unwrap().done = true;
                        return;
                    }
                }
                let mut buf = [0; 16384];
                while let Ok(n) = reader.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut out = output.lock().unwrap();
                    out.bytes.extend(&buf[..n]);
                    out.offset += n as u64;
                    let excess = out.bytes.len().saturating_sub(HISTORY);
                    out.bytes.drain(..excess);
                }
                output.lock().unwrap().done = true;
            })
            .map_err(|_| unavailable())?;
        #[cfg(windows)]
        {
            ready
                .recv_timeout(std::time::Duration::from_secs(4))
                .map_err(|_| unavailable())?;
            input.write_all(b"\x1b[1;1R").map_err(|_| unavailable())?;
        }
        std::thread::Builder::new()
            .spawn(move || {
                for data in rx {
                    if input.write_all(&data).is_err() || input.flush().is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| unavailable())?;
        Ok(console)
    }
    pub fn pid(&self) -> Option<u32> {
        self.child.process_id()
    }
    pub fn done(&self) -> bool {
        self.output.lock().unwrap().done
    }
    pub fn text(&self, lines: usize) -> String {
        let bytes = self
            .output
            .lock()
            .unwrap()
            .bytes
            .iter()
            .copied()
            .collect::<Vec<_>>();
        let text = String::from_utf8_lossy(&bytes);
        let mut tail = text.lines().rev().take(lines).collect::<Vec<_>>();
        tail.reverse();
        tail.join("\n")
    }
    pub fn chunk(&self, cursor: &mut u64, limit: usize) -> Vec<u8> {
        let output = self.output.lock().unwrap();
        let first = output.offset - output.bytes.len() as u64;
        let start = cursor.saturating_sub(first) as usize;
        let data = output
            .bytes
            .iter()
            .skip(start)
            .take(limit)
            .copied()
            .collect::<Vec<_>>();
        *cursor = first + (start + data.len()) as u64;
        data
    }
    pub fn write(&self, data: Vec<u8>) -> Result<()> {
        if data.len() > 1024 * 1024 {
            return Err(error(413, "Terminal input too large"));
        }
        self.writer
            .try_send(data)
            .map_err(|_| error(503, "Terminal input blocked"))
    }
    pub fn resize(&mut self, size: PtySize) -> Result<()> {
        self.master.resize(size).map_err(|_| unavailable())?;
        self.size = size;
        Ok(())
    }
}
