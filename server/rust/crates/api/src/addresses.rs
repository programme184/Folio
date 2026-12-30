//! Discover QR candidates only on explicit desktop requests.
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use axum::{extract::State, response::Response};
use serde_json::{Value, json};
use std::{
    net::{Ipv4Addr, SocketAddr},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
fn connected(status: &Value) -> Option<Ipv4Addr> {
    if status["BackendState"] != "Running" || status["Self"]["Online"] == false {
        return None;
    }
    status["TailscaleIPs"]
        .as_array()?
        .iter()
        .filter_map(|v| v.as_str()?.parse::<Ipv4Addr>().ok())
        .find(|a| {
            !a.is_unspecified() && !a.is_loopback() && !a.is_multicast() && !a.is_link_local()
        })
}
async fn tailscale() -> Option<Ipv4Addr> {
    let exe = [
        r"C:\Program Files\Tailscale\tailscale.exe",
        "/usr/bin/tailscale",
        "/usr/local/bin/tailscale",
        "/opt/homebrew/bin/tailscale",
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ]
    .into_iter()
    .find(|p| std::path::Path::new(p).is_absolute() && std::path::Path::new(p).is_file())?;
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(["status", "--json"])
        .kill_on_drop(true)
        .env_clear()
        .env("TAILSCALE_BE_CLI", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    for key in [
        "HOME",
        "PATH",
        "USER",
        "SystemRoot",
        "ProgramData",
        "LOCALAPPDATA",
    ] {
        if let Some(v) = std::env::var_os(key) {
            cmd.env(key, v);
        }
    }
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let out = tokio::time::timeout(Duration::from_secs(3), cmd.output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() || out.stdout.len() > 4 * 1024 * 1024 {
        return None;
    }
    connected(&serde_json::from_slice(&out.stdout).ok()?)
}
fn choices(addr: SocketAddr, tail: Option<Ipv4Addr>, ips: Vec<Ipv4Addr>) -> Vec<String> {
    let SocketAddr::V4(v4) = addr else {
        return vec![];
    };
    let mut urls = Vec::new();
    for ip in tail
        .into_iter()
        .chain(ips.into_iter().filter(Ipv4Addr::is_private))
    {
        if !v4.ip().is_unspecified() && v4.ip() != &ip {
            continue;
        }
        let url = format!("http://{ip}:{}", addr.port());
        if !urls.contains(&url) {
            urls.push(url)
        }
        if urls.len() == 6 {
            break;
        }
    }
    urls
}
pub async fn get(State(s): State<Arc<ServiceState>>) -> Response {
    let addr = s.listener;
    let result = tokio::task::spawn_blocking(move || {
        let server = super::search::identity(&s).ok()?;
        let mut ips = vec![];
        if addr.ip().is_unspecified() {
            for i in if_addrs::get_if_addrs().ok()? {
                if let std::net::IpAddr::V4(ip) = i.ip() {
                    ips.push(ip)
                }
            }
        } else if let std::net::IpAddr::V4(ip) = addr.ip() {
            ips.push(ip)
        }
        Some((server, ips))
    })
    .await
    .ok()
    .flatten();
    let Some((server, ips)) = result else {
        return response(Err(error(503, "Connection addresses unavailable")));
    };
    let tail = if addr.ip().is_loopback() {
        None
    } else {
        tailscale().await
    };
    response(Ok(
        json!({"version":1,"server_identity":server,"urls":choices(addr,tail,ips)}),
    ))
}
#[test]
fn respect_listener_and_verified_tail() {
    let mut status = json!({"BackendState":"Running","TailscaleIPs":["100.91.0.2"]});
    let ip = connected(&status).unwrap();
    let lan = Ipv4Addr::new(192, 168, 0, 2);
    let ips = vec![ip, lan, lan, Ipv4Addr::LOCALHOST];
    assert_eq!(
        choices("0.0.0.0:9".parse().unwrap(), Some(ip), ips.clone()),
        ["http://100.91.0.2:9", "http://192.168.0.2:9"]
    );
    status["Self"] = json!({"Online":false});
    assert_eq!(
        choices(
            "0.0.0.0:9".parse().unwrap(),
            connected(&status),
            ips.clone()
        ),
        ["http://192.168.0.2:9"]
    );
    assert!(choices("127.0.0.1:9".parse().unwrap(), Some(ip), ips).is_empty());
}
