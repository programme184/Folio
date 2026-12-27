use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
};
pub struct Options {
    pub state: PathBuf,
    pub default_backend: String,
    pub address: SocketAddr,
    pub codex: Option<(PathBuf, PathBuf)>,
}
impl Options {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Option<Self>, Box<dyn Error>> {
        let mut args = args;
        let mut state = std::env::var_os("AGENTSDOCK_STATE_DIR").map(PathBuf::from);
        let mut bind = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let mut port = 0;
        let mut codex_bin = None;
        let mut codex_home = None;
        match args.next().as_deref() {
            Some("--help" | "-h") | None => {
                println!(
                    "agentsd serve --state-dir PATH [--bind IP] [--port PORT] [--codex-bin PATH --codex-home PATH]\nExperimental native transport; legacy client API migration is incomplete.\nRequires AGENTSDOCK_AGENT_TOKEN. No release or installation changes."
                );
                return Ok(None);
            }
            Some("serve") => (),
            _ => return Err("expected serve or --help".into()),
        }
        while let Some(name) = args.next() {
            let value = args.next().ok_or("missing option value")?;
            match name.as_str() {
                "--state-dir" => state = Some(PathBuf::from(value)),
                "--bind" => bind = value.parse()?,
                "--port" => port = value.parse()?,
                "--codex-bin" => codex_bin = Some(PathBuf::from(value)),
                "--codex-home" => codex_home = Some(PathBuf::from(value)),
                _ => return Err("unknown option".into()),
            }
        }
        let state = state
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or("explicit state directory required")?;
        let codex = match (codex_bin, codex_home) {
            (None, None) => None,
            (Some(bin), Some(home)) if bin.is_absolute() && home.is_absolute() => Some((bin, home)),
            _ => return Err("Codex manager requires absolute --codex-bin and --codex-home".into()),
        };
        Ok(Some(Self {
            state,
            default_backend: default_backend(|name| std::env::var(name).ok()),
            address: SocketAddr::new(bind, port),
            codex,
        }))
    }
}

fn default_backend(get: impl Fn(&str) -> Option<String>) -> String {
    let value = get("AGENTSDOCK_BACKEND")
        .or_else(|| get("ZENITHBOT_BACKEND"))
        .unwrap_or_else(|| "claude".into())
        .to_lowercase();
    if ["claude", "codex", "cursor", "opencode", "gemini"].contains(&value.as_str()) {
        value
    } else {
        "claude".into()
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn codex_manager_requires_both_absolute_paths() {
        let parse = |parts: &[&str]| Options::parse(parts.iter().map(|part| part.to_string()));
        assert!(
            parse(&[
                "serve",
                "--state-dir",
                "/tmp/native",
                "--codex-bin",
                "/usr/bin/codex"
            ])
            .is_err()
        );
        assert!(
            parse(&[
                "serve",
                "--state-dir",
                "/tmp/native",
                "--codex-bin",
                "codex",
                "--codex-home",
                "/tmp/codex"
            ])
            .is_err()
        );
        let root = std::env::temp_dir();
        let bin = root.join("codex-bin");
        let home = root.join("codex-home");
        let options = parse(&[
            "serve",
            "--state-dir",
            "/tmp/native",
            "--codex-bin",
            bin.to_str().unwrap(),
            "--codex-home",
            home.to_str().unwrap(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(options.codex.unwrap().1, home);
    }
    #[test]
    fn backend_default_matches_legacy_names_precedence_and_invalid_fallback() {
        assert_eq!(default_backend(|_| None), "claude");
        assert_eq!(
            default_backend(|name| (name == "ZENITHBOT_BACKEND").then(|| "CoDeX".into())),
            "codex"
        );
        assert_eq!(
            default_backend(|name| Some(
                if name == "AGENTSDOCK_BACKEND" {
                    ""
                } else {
                    "codex"
                }
                .into()
            )),
            "claude"
        );
        assert_eq!(default_backend(|_| Some(" codex ".into())), "claude");
    }
}
