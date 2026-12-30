//! Verification for the maintained signed GitHub and coordinated npm formats.
//! No remote URL supplied by an API caller is fetched.
use super::admin_codex_provider::error;
use agentsdock_sessions::registry::{Error, Result};
use base64::{Engine, engine::general_purpose::STANDARD as B64};
use serde_json::{Value, json};
use sha2::{Digest, Sha256, Sha512};
use std::time::Duration;
pub(super) const BASE: &str = "https://github.com/ZhengyiLuo/AgentsServer/releases/download";
const INDEX: &str = "https://api.github.com/repos/ZhengyiLuo/AgentsServer/releases?per_page=100";
const MAX: usize = 200 * 1024 * 1024;
fn invalid() -> Error {
    error(422, "Invalid signed server release")
}
fn network() -> Error {
    error(502, "Server release download failed")
}
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Part {
    Number(u64),
    Word(String),
}
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub struct Version([u64; 3], bool, Vec<Part>);
pub fn version(s: &str) -> Result<Version> {
    if s.len() > 100
        || !s
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-+".contains(&c))
    {
        return Err(invalid());
    }
    let core = s.split('+').next().ok_or_else(invalid)?;
    let (base, pre) = core.split_once('-').unwrap_or((core, ""));
    let mut nums = base.split('.');
    let mut n = [0; 3];
    for v in &mut n {
        *v = nums
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or_else(invalid)?
    }
    if nums.next().is_some() || core.ends_with('-') {
        return Err(invalid());
    }
    let mut parts = vec![];
    if !pre.is_empty() {
        for v in pre.split('.') {
            if v.is_empty() {
                return Err(invalid());
            }
            parts.push(if v.bytes().all(|c| c.is_ascii_digit()) {
                Part::Number(v.parse().map_err(|_| invalid())?)
            } else {
                Part::Word(v.to_owned())
            })
        }
    }
    Ok(Version(n, pre.is_empty(), parts))
}
pub fn track(s: &str) -> &'static str {
    if s.split('+').next().unwrap_or("").contains('-') {
        "beta"
    } else {
        "stable"
    }
}
fn decode(v: &Value) -> Result<Vec<u8>> {
    let raw = v.as_str().ok_or_else(invalid)?;
    let bytes = B64.decode(raw).map_err(|_| invalid())?;
    if B64.encode(&bytes) != raw {
        return Err(invalid());
    }
    Ok(bytes)
}
pub fn verify(envelope: &Value, coordinated: bool) -> Result<Value> {
    let payload = decode(&envelope["manifest_base64"])?;
    let signature = decode(&envelope["signature_base64"])?;
    if payload.len() > if coordinated { 8192 } else { 1_000_000 } {
        return Err(invalid());
    }
    let pem = include_str!("../../../../release-public-key.pem");
    let der = B64
        .decode(
            pem.lines()
                .filter(|l| !l.starts_with('-'))
                .collect::<String>(),
        )
        .map_err(|_| invalid())?;
    if der.len() != 44 || der[..12] != [48, 42, 48, 5, 6, 3, 43, 101, 112, 3, 33, 0] {
        return Err(invalid());
    }
    ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &der[12..])
        .verify(&payload, &signature)
        .map_err(|_| invalid())?;
    let v: Value = serde_json::from_slice(&payload).map_err(|_| invalid())?;
    let tag = v["version"].as_str().ok_or_else(invalid)?;
    version(tag)?;
    let channel = track(tag);
    if (!v["track"].is_null() && v["track"] != channel)
        || (!v["prerelease"].is_null() && v["prerelease"] != (channel == "beta"))
    {
        return Err(invalid());
    }
    let archive = &v["archive"];
    if !archive["sha256"]
        .as_str()
        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(invalid());
    }
    let (prefix, name) = if coordinated {
        let npm = &v["npm"];
        if v["schema"] != 2
            || v["distribution"] != "npm"
            || v["track"] != channel
            || npm["name"] != "@agentsdock/server"
            || npm["version"] != tag
            || tag.contains('+')
            || !archive["size"]
                .as_u64()
                .is_some_and(|n| (1..=MAX as u64).contains(&n))
            || v["api_contract_version"].as_u64().unwrap_or_default() == 0
        {
            return Err(invalid());
        }
        let integrity = npm["integrity"]
            .as_str()
            .and_then(|v| v.strip_prefix("sha512-"))
            .ok_or_else(invalid)?;
        if decode(&json!(integrity))?.len() != 64 {
            return Err(invalid());
        }
        (
            "https://registry.npmjs.org/@agentsdock/server/-/".to_string(),
            format!("server-{tag}.tgz"),
        )
    } else {
        if v.get("schema").is_some_and(|v| v != 1) {
            return Err(invalid());
        }
        (
            format!("{BASE}/v{tag}/"),
            format!("agents-server-{tag}.tar.gz"),
        )
    };
    if archive["name"] != name || archive["url"] != format!("{prefix}{name}") {
        return Err(invalid());
    }
    Ok(v)
}
pub(super) async fn download(url: &str, limit: usize, npm: bool) -> Result<Vec<u8>> {
    let redirect = if npm {
        reqwest::redirect::Policy::none()
    } else {
        reqwest::redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() < 4
                && url.scheme() == "https"
                && matches!(
                    url.host_str(),
                    Some(
                        "github.com"
                            | "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                    )
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        })
    };
    let mut client = reqwest::Client::builder()
        .redirect(redirect)
        .https_only(true)
        .user_agent("AgentsServer-Updater/1")
        .timeout(Duration::from_secs(if limit > 1_000_000 {
            120
        } else {
            20
        }));
    if !npm && let Ok(proxy) = std::env::var("AGENTSDOCK_GITHUB_PROXY") {
        client = client.proxy(reqwest::Proxy::https(proxy).map_err(|_| network())?)
    }
    let mut response = client
        .build()
        .map_err(|_| network())?
        .get(url)
        .send()
        .await
        .map_err(|_| network())?;
    if response.status().as_u16() == 404 {
        return Err(error(404, "Release unavailable"));
    }
    if !response.status().is_success()
        || response.content_length().is_some_and(|n| n > limit as u64)
    {
        return Err(network());
    }
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| network())? {
        if chunk.len() > limit - out.len() {
            return Err(network());
        }
        out.extend_from_slice(&chunk)
    }
    Ok(out)
}
pub async fn latest(channel: &str) -> Result<(Value, Value)> {
    let rows: Vec<Value> =
        serde_json::from_slice(&download(INDEX, 1_000_000, false).await?).map_err(|_| network())?;
    let mut tags = rows
        .iter()
        .filter(|r| r["draft"] != true)
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?.strip_prefix('v')?;
            (track(tag) == channel).then_some((version(tag).ok()?, tag))
        })
        .collect::<Vec<_>>();
    tags.sort_unstable();
    for (_, tag) in tags.into_iter().rev().take(12) {
        let path = format!("{BASE}/v{tag}/agents-server-manifest");
        let doc_url = format!("{path}.json");
        let sig_url = format!("{path}.sig");
        let pair = tokio::try_join!(
            download(&doc_url, 1_000_000, false),
            download(&sig_url, 64, false)
        );
        let (doc, sig) = match pair {
            Ok(pair) => pair,
            Err(e) if e.status == 404 => continue,
            Err(e) => return Err(e),
        };
        let envelope =
            json!({"manifest_base64":B64.encode(doc),"signature_base64":B64.encode(sig)});
        let manifest = verify(&envelope, false)?;
        if manifest["version"] != tag {
            return Err(invalid());
        }
        return Ok((manifest, envelope));
    }
    Err(error(404, "No signed release found for this track"))
}
pub async fn archive(m: &Value) -> Result<Vec<u8>> {
    let npm = m["schema"] == 2;
    let a = &m["archive"];
    let bytes = download(a["url"].as_str().ok_or_else(invalid)?, MAX, npm).await?;
    if bytes.is_empty()
        || !a["sha256"]
            .as_str()
            .is_some_and(|v| v.eq_ignore_ascii_case(&format!("{:x}", Sha256::digest(&bytes))))
    {
        return Err(invalid());
    }
    if npm
        && (a["size"] != bytes.len()
            || m["npm"]["integrity"] != format!("sha512-{}", B64.encode(Sha512::digest(&bytes))))
    {
        return Err(invalid());
    }
    Ok(bytes)
}
