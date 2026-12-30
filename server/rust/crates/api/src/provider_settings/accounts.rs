//! Read-only local account projections and isolated Cursor catalog checks.
use super::*;
use agentsdock_providers::command::{Runner, Spec};
use regex::Regex;
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    path::{Path as FsPath, PathBuf},
};

fn field(v: &str, email: bool) -> Option<&str> {
    if v.is_empty()
        || v.chars().count() > if email { 254 } else { 80 }
        || v.chars().any(|c| c.is_ascii_control())
    {
        return None;
    }
    if email
        && !Regex::new(r"^[^\s@]+@[^\s@]+\.[^\s@]+$")
            .unwrap()
            .is_match(v)
    {
        return None;
    }
    Some(v)
}
fn configured(k: &str) -> Option<OsString> {
    env::var_os(k).filter(|v| !v.is_empty())
}
fn document(path: &FsPath, limit: usize) -> Option<Value> {
    use std::io::Read;
    if !path.is_absolute() {
        return None;
    }
    #[cfg(unix)]
    let f = {
        use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
        let f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let m = f.metadata().ok()?;
        // SAFETY: getuid takes no pointers and has no preconditions.
        if !m.is_file()
            || m.nlink() != 1
            || m.uid() != unsafe { libc::getuid() }
            || m.mode() & 0o022 != 0
        {
            return None;
        }
        f
    };
    #[cfg(windows)]
    let f = agentsdock_storage::private_directory::Directory::open(path.parent()?, false)
        .ok()?
        .open_read(path.file_name()?.to_str()?)
        .ok()?;
    let mut data = vec![];
    f.take(limit as u64 + 1).read_to_end(&mut data).ok()?;
    if data.len() > limit {
        return None;
    }
    serde_json::from_slice(&data).ok()
}
fn claude(v: &mut Value) {
    if [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ]
    .iter()
    .any(|k| configured(k).is_some())
    {
        return;
    }
    let (root, profile) = if let Some(dir) = configured("CLAUDE_CONFIG_DIR") {
        let root = PathBuf::from(dir);
        (root.clone(), root.join(".claude.json"))
    } else if let Some(home) = std::env::home_dir() {
        (home.join(".claude"), home.join(".claude.json"))
    } else {
        return;
    };
    if let Some(data) = document(&profile, 2 * 1024 * 1024) {
        v["email"] = json!(
            data["oauthAccount"]["emailAddress"]
                .as_str()
                .and_then(|s| field(s, true))
        )
    }
    if let Some(data) = document(&root.join(".credentials.json"), 65536) {
        let oauth = &data["claudeAiOauth"];
        if oauth["accessToken"].as_str().is_some_and(|s| !s.is_empty()) {
            v["plan_type"] = json!(
                oauth["subscriptionType"]
                    .as_str()
                    .and_then(|s| field(s, false))
            )
        }
    }
    if !v["email"].is_null() || !v["plan_type"].is_null() {
        v["source"] = json!("local_profile")
    }
}
async fn run(exe: &FsPath, arg: &str, key: Option<&str>) -> Option<String> {
    let mut env = BTreeMap::<OsString, OsString>::new();
    for k in [
        "HOME",
        "USERPROFILE",
        "PATH",
        "SystemRoot",
        "APPDATA",
        "LOCALAPPDATA",
        "TMP",
        "TEMP",
        "TMPDIR",
        "LANG",
        "WINDIR",
    ] {
        if let Some(v) = configured(k) {
            env.insert(k.into(), v);
        }
    }
    env.insert("DIRENV_DISABLE".into(), "1".into());
    if let Some(key) = key {
        for (k, v) in [
            ("CURSOR_API_KEY", key),
            ("CURSOR_AUTH_TOKEN", ""),
            ("AGENT_CLI_CREDENTIAL_STORE", "memory"),
            ("CURSOR_API_ENDPOINT", "https://api2.cursor.sh"),
            ("CURSOR_AGENT_CLI_LOCAL_MODE", "false"),
            ("NO_PROXY", "api2.cursor.sh"),
        ] {
            env.insert(k.into(), v.into());
        }
    }
    let dir = tempfile::Builder::new()
        .prefix("folio-cursor-")
        .tempdir()
        .ok()?;
    let runner = Runner::new(1).ok()?;
    let result = runner
        .start(Spec {
            executable: exe.to_owned(),
            arguments: vec![arg.into()],
            cwd: dir.path().to_owned(),
            environment: env,
            input: vec![],
            timeout: Duration::from_secs(if arg == "--list-models" { 20 } else { 5 }),
            exit_grace: Duration::from_secs(1),
            stream_limit: 2 * 1024 * 1024,
            private_outputs: true,
        })
        .ok()?
        .wait()
        .await
        .ok()?;
    let mut output = String::from_utf8(result.stdout).ok()?;
    if arg != "--list-models" {
        output.push('\n');
        output.push_str(&String::from_utf8_lossy(&result.stderr));
    }
    Some(
        Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]")
            .unwrap()
            .replace_all(&output, "")
            .into_owned(),
    )
}
async fn cursor() -> Option<(PathBuf, String)> {
    let names = configured("CURSOR_BIN")
        .map(|v| vec![v])
        .unwrap_or_else(|| vec!["cursor-agent".into(), "agent".into()]);
    for name in names {
        let mut name = PathBuf::from(name);
        if cfg!(windows) && name.extension().is_none() {
            name.set_extension("exe");
        }
        let path = if name.is_absolute() {
            Some(name)
        } else {
            env::split_paths(&env::var_os("PATH")?)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(&name))
                .find(|p| p.is_file())
        };
        let Some(exe) = path.and_then(|p| p.canonicalize().ok()) else {
            continue;
        };
        let Some(help) = run(&exe, "--help", Some("")).await else {
            continue;
        };
        if !(help.contains("--print") || help.contains("-p "))
            || ![
                "--output-format",
                "--resume",
                "--model",
                "--trust",
                "--force",
                "--mode",
                "--list-models",
                "stream-json",
                "plan",
            ]
            .iter()
            .all(|flag| help.contains(flag))
        {
            continue;
        }
        if let Some(about) = run(&exe, "about", Some("")).await
            && about.to_lowercase().contains("about cursor cli")
        {
            return Some((exe, about));
        }
    }
    None
}
async fn cursor_profile(v: &mut Value) {
    if configured("CURSOR_API_KEY").is_some() {
        return;
    }
    let Some((exe, _)) = cursor().await else {
        return;
    };
    let Some(status) = run(&exe, "status", None).await else {
        return;
    };
    if Regex::new(r#"(?i)not logged in|not authenticated|authentication required|login required|authenticated\s*[":=]*\s*false\b"#).unwrap().is_match(&status){return}
    if let Some(c) = Regex::new(r"(?im)^\s*(?:✓\s*)?logged in as\s+([^\r\n]+)")
        .unwrap()
        .captures(&status)
    {
        v["email"] = json!(field(c[1].trim(), true))
    } else if !Regex::new(r#"(?im)authenticated\s*[":=]*\s*true\b|^\s*authenticated\s*$"#)
        .unwrap()
        .is_match(&status)
    {
        return;
    }
    v["source"] = json!("cli");
    if let Some(about) = run(&exe, "about", None).await
        && let Some(t) = Regex::new(r"(?im)^\s*subscription\s+tier[ \t:]+([^\r\n]+)")
            .unwrap()
            .captures(&about)
    {
        v["plan_type"] = json!(field(t[1].trim(), false))
    }
}
pub(super) async fn account(Path(b): Path<String>) -> Response {
    let mut v = json!({"backend":b,"email":null,"plan_type":null,"source":"unavailable"});
    match b.as_str() {
        "claude" => claude(&mut v),
        "cursor" => {
            let _ = tokio::time::timeout(Duration::from_secs(12), cursor_profile(&mut v)).await;
        }
        "opencode" => {}
        _ => return response(Err(error(400, "Unsupported CLI account."))),
    }
    response(Ok(v))
}
fn parse_list(output: &str, key: &str) -> Vec<Value> {
    let default = Regex::new(r"(?i)\([^)]*\bdefault\b[^)]*\)\s*$").unwrap();
    let mut list = vec![];
    for line in output.lines().map(str::trim) {
        if line.starts_with("Tip:") || line.starts_with("Available models") || line.contains(key) {
            continue;
        }
        let Some((id, label)) = line.split_once(" - ") else {
            continue;
        };
        let id = id.trim();
        let label = default.replace(label, "");
        let label = label.trim();
        if id.is_empty()
            || id.len() > 256
            || !id.bytes().all(|b| b.is_ascii_graphic())
            || label.is_empty()
            || label.chars().count() > 256
            || label.chars().any(char::is_control)
        {
            continue;
        }
        list.push(json!({"value":id,"label":label}));
    }
    if !list.is_empty() {
        let mut i = list
            .iter()
            .position(|m| m["value"] == "auto")
            .map_or(0, |i| i + 1);
        for (id, label) in [
            ("grok-4.7-high-fast", "Grok 4.7 High Fast"),
            ("grok-4.6-high-fast", "Grok 4.6 High Fast"),
            ("composer-2.5-fast", "Composer 2.5 Fast"),
            ("composer-2.5", "Composer 2.5"),
        ] {
            if !list.iter().any(|m| m["value"] == id) && !id.contains(key) && !label.contains(key) {
                list.insert(i, json!({"value":id,"label":label}));
                i += 1
            }
        }
    }
    list
}
pub(super) async fn cursor_catalog(key: &str) -> Value {
    let update = json!({"models":[],"discovery_status":"unavailable","cli_update_required":true});
    let Some((exe, _)) = cursor().await else {
        return update;
    };
    let Some(version) = run(&exe, "--version", Some("")).await else {
        return update;
    };
    let Some(date) = Regex::new(r"\b20[0-9]{2}\.[0-9]{2}\.[0-9]{2}\b")
        .unwrap()
        .find(&version)
    else {
        return update;
    };
    if date.as_str() < "2026.09.26" {
        return update;
    }
    let mut list = run(&exe, "--list-models", Some(key))
        .await
        .map(|v| parse_list(&v, key))
        .unwrap_or_default();
    let status = if list.len() > 512 {
        "partial"
    } else if list.is_empty() {
        "unavailable"
    } else {
        "ready"
    };
    list.truncate(512);
    json!({"models":list,"discovery_status":status})
}
