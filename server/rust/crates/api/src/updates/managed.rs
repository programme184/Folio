//! Optional supervisor for signed, side-by-side native releases. Only a child
//! that reaches the listener after recovery can promote the active pointer.
use super::*;
use sha2::{Digest, Sha256};
use std::{
    path::{Path, PathBuf},
    process::Command,
};
const ACTIVE: &str = "native-active.json";
const MAX: usize = 200 * 1024 * 1024;
pub fn managed() -> bool {
    std::env::var("AGENTSDOCK_NATIVE_SUPERVISED").as_deref() == Ok("1")
}
fn name(tag: &str) -> String {
    format!(
        "agentsd-{tag}-{}-{}{}",
        std::env::consts::OS,
        std::env::consts::ARCH,
        std::env::consts::EXE_SUFFIX
    )
}
pub(super) fn asset(m: &Value) -> Result<&Value> {
    let tag = m["version"].as_str().ok_or_else(invalid)?;
    let a = &m["native_assets"][format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)];
    if a["name"] != name(tag)
        || !a["size"]
            .as_u64()
            .is_some_and(|n| (1..=MAX as u64).contains(&n))
        || !a["sha256"]
            .as_str()
            .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return Err(error(409, "Release has no signed binary for this platform"));
    }
    Ok(a)
}
fn verify_bytes(a: &Value, bytes: &[u8]) -> Result<()> {
    if a["size"] != bytes.len() || a["sha256"] != format!("{:x}", Sha256::digest(bytes)) {
        return Err(invalid());
    }
    Ok(())
}
pub(super) async fn stage(s: &ServiceState, m: &Value) -> Result<()> {
    let a = asset(m)?;
    let tag = m["version"].as_str().ok_or_else(invalid)?;
    if release::version(tag)? <= release::version(VERSION.trim())? {
        return Err(invalid());
    }
    let file = name(tag);
    let url = format!("{}/v{tag}/{file}", release::BASE);
    let bytes = release::download(&url, MAX, false).await?;
    verify_bytes(a, &bytes)?;
    let d = root(s)?;
    tokio::task::spawn_blocking(move || match d.read(&file, MAX)? {
        Some(old) if old == bytes => Ok(()),
        Some(_) => Err(std::io::Error::other("Conflicting staged executable")),
        None => d.write(&file, &bytes, None, MAX),
    })
    .await
    .map_err(|_| unavailable())?
    .map_err(|_| unavailable())
}
fn selected(d: &Directory, dir: &Path, v: &Value) -> Result<PathBuf> {
    let m = release::verify(&v["_signed"], v["_coordinated"] == true)?;
    let tag = m["version"].as_str().ok_or_else(invalid)?;
    if v["target_version"] != tag || release::version(tag)? <= release::version(VERSION.trim())? {
        return Err(invalid());
    }
    let file = name(tag);
    let data = d
        .read(&file, MAX)
        .map_err(|_| unavailable())?
        .ok_or_else(invalid)?;
    verify_bytes(asset(&m)?, &data)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        d.open_read(&file)
            .and_then(|f| f.set_permissions(std::fs::Permissions::from_mode(0o700)))
            .map_err(|_| unavailable())?;
    }
    d.validate().map_err(|_| unavailable())?;
    Ok(dir.join(file))
}
pub fn confirm(s: &ServiceState) -> Result<()> {
    if !managed() {
        return Ok(());
    }
    let d = root(s)?;
    let (raw, mut v) = read(&d)?;
    if v["phase"] != "activating" {
        return Ok(());
    }
    if v["target_version"] != VERSION.trim() {
        return Err(invalid());
    }
    let old = d.read(ACTIVE, LIMIT).map_err(|_| unavailable())?;
    d.write(ACTIVE, v.to_string().as_bytes(), old.as_deref(), LIMIT)
        .map_err(|_| unavailable())?;
    v["phase"] = json!("complete");
    v["finished_at"] = json!(timestamp()?);
    v["message"] = json!("Native update active.");
    put(&d, raw.as_deref(), &mut v)
}
pub fn supervise(state: &Path, args: &[String]) -> Result<()> {
    let original = std::env::current_exe().map_err(|_| unavailable())?;
    let state = state.canonicalize().map_err(|_| unavailable())?;
    let dir = state.join("admin");
    let d = Directory::open(&state, true)
        .and_then(|r| r.child("admin", true))
        .map_err(|_| unavailable())?;
    let mut activating = read(&d)?.1["phase"] == "activating";
    loop {
        let active = d.read(ACTIVE, LIMIT).map_err(|_| unavailable())?;
        let (old, mut pending) = read(&d)?;
        let pick = if activating && pending["phase"] == "activating" {
            selected(&d, &dir, &pending)
        } else if let Some(bytes) = &active {
            let current: Value = serde_json::from_slice(bytes).map_err(|_| invalid())?;
            selected(&d, &dir, &current)
        } else {
            Ok(original.clone())
        };
        let outcome = pick.and_then(|exe| {
            Command::new(exe)
                .args(args)
                .env("AGENTSDOCK_NATIVE_SUPERVISED", "1")
                .status()
                .map_err(|_| unavailable())
        });
        let (after, v) = read(&d)?;
        if activating && after == old && pending["phase"] == "activating" {
            let current = d.read(ACTIVE, LIMIT).map_err(|_| unavailable())?;
            if current != active {
                if let Some(previous) = &active {
                    d.write(ACTIVE, previous, current.as_deref(), LIMIT)
                        .map_err(|_| unavailable())?;
                } else {
                    d.remove(ACTIVE, current.as_deref(), LIMIT)
                        .map_err(|_| unavailable())?;
                }
            }
            pending["phase"] = json!("failed");
            pending["message"] =
                json!("Candidate failed before startup. Restoring previous release.");
            put(&d, old.as_deref(), &mut pending)?;
            activating = false;
            continue;
        }
        let exit = outcome?;
        if exit.code() == Some(75) && v["phase"] == "activating" {
            activating = true;
            continue;
        }
        return if exit.success() {
            Ok(())
        } else {
            Err(unavailable())
        };
    }
}
