//! Resolve installed native executables or the official npm entry point.
//! Never evaluate a project-local shell shim or construct a command line.
use std::{env, path::PathBuf};
use tokio::process::Command;
fn locate(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .find(|p| p.is_file())
}
pub(crate) fn command(claude: bool) -> Option<Command> {
    let (var, name) = if claude {
        ("CLAUDE_BIN", "claude")
    } else {
        ("GEMINI_BIN", "gemini")
    };
    let explicit = env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let native = format!("{name}{}", env::consts::EXE_SUFFIX);
    let exe = match explicit {
        Some(p) if p.is_absolute() => Some(p),
        Some(p) if p.components().count() == 1 => locate(p.to_str()?),
        Some(_) => None,
        None => locate(&native).or_else(|| {
            cfg!(windows)
                .then(|| locate(&format!("{name}.cmd")))
                .flatten()
        }),
    }?;
    if !exe.is_file() {
        return None;
    }
    let mut cmd = if cfg!(windows)
        && exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("cmd"))
    {
        let dir = exe.parent()?;
        let script = dir.join(if claude {
            "node_modules/@anthropic-ai/claude-code/cli.js"
        } else {
            "node_modules/@google/gemini-cli/dist/index.js"
        });
        if !script.is_file() {
            return None;
        }
        let node = dir.join("node.exe");
        let mut cmd = Command::new(if node.is_file() {
            node
        } else {
            locate("node.exe")?
        });
        cmd.arg(script);
        cmd
    } else {
        if cfg!(windows)
            && !exe
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return None;
        }
        Command::new(exe)
    };
    cmd.env_clear();
    for (key, value) in env::vars_os() {
        let k = key.to_string_lossy().to_ascii_uppercase();
        if matches!(
            k.as_str(),
            "HOME"
                | "USERPROFILE"
                | "SYSTEMROOT"
                | "WINDIR"
                | "APPDATA"
                | "LOCALAPPDATA"
                | "TEMP"
                | "TMP"
                | "TMPDIR"
                | "PATH"
                | "PATHEXT"
                | "COMSPEC"
                | "LANG"
                | "LC_ALL"
                | "HTTP_PROXY"
                | "HTTPS_PROXY"
                | "NO_PROXY"
                | "SSL_CERT_FILE"
                | "NODE_EXTRA_CA_CERTS"
                | "XDG_CONFIG_HOME"
                | "XDG_DATA_HOME"
                | "XDG_CACHE_HOME"
                | "SHELL"
                | "USERNAME"
                | "USER"
        ) || (claude
            && matches!(
                k.as_str(),
                "CLAUDE_CONFIG_DIR"
                    | "ANTHROPIC_API_KEY"
                    | "ANTHROPIC_AUTH_TOKEN"
                    | "CLAUDE_CODE_OAUTH_TOKEN"
            ))
            || (!claude
                && matches!(
                    k.as_str(),
                    "GEMINI_API_KEY"
                        | "GOOGLE_API_KEY"
                        | "GOOGLE_CLOUD_PROJECT"
                        | "GOOGLE_APPLICATION_CREDENTIALS"
                ))
        {
            cmd.env(key, value);
        }
    }
    Some(cmd)
}
