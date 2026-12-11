use std::{
    error::Error,
    net::{IpAddr, Ipv4Addr, SocketAddr},
    path::PathBuf,
};
pub struct Options {
    pub state: PathBuf,
    pub default_backend: String,
    pub address: SocketAddr,
}
impl Options {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Option<Self>, Box<dyn Error>> {
        let mut args = args;
        let mut state = std::env::var_os("AGENTSDOCK_STATE_DIR").map(PathBuf::from);
        let mut bind = IpAddr::V4(Ipv4Addr::LOCALHOST);
        let mut port = 0;
        match args.next().as_deref() {
            Some("--help" | "-h") | None => {
                println!(
                    "agentsd serve --state-dir PATH [--bind IP] [--port PORT]\nExperimental native transport; legacy client API migration is incomplete.\nRequires AGENTSDOCK_AGENT_TOKEN. No release or installation changes."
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
                _ => return Err("unknown option".into()),
            }
        }
        let state = state
            .filter(|path| !path.as_os_str().is_empty())
            .ok_or("explicit state directory required")?;
        Ok(Some(Self {
            state,
            default_backend: default_backend(|name| std::env::var(name).ok()),
            address: SocketAddr::new(bind, port),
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
