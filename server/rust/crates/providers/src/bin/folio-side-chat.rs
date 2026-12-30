//! Windows worker boundary. Neither native messages nor credentials belong in
//! argv, logs, or the synced side chat. Only fixed result codes leave here.
use agentsdock_providers::codex::catalog;
use serde_json::Value;
use std::{
    env,
    fs::File,
    io::{self, Read},
    path::Path,
    thread,
    time::Duration,
};

fn supported(path: &Path, isolated: bool) -> io::Result<bool> {
    const LIMIT: u64 = 20 * 1024 * 1024;
    let mut bytes = Vec::new();
    File::open(path)?.take(LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > LIMIT {
        return Ok(false);
    }
    let schema: Value = serde_json::from_slice(&bytes)?;
    Ok(catalog::supports_native_side_chat(&schema)
        && (!isolated || catalog::supports_empty_turn_environments(&schema)))
}

fn protocol(path: &Path, isolated: bool) -> &'static str {
    for attempt in 0..4 {
        match supported(path, isolated) {
            Ok(true) => return "ok",
            // Sharing/lock violations while a freshly generated file is scanned.
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) && attempt < 3 => {
                thread::sleep(Duration::from_millis(50 << attempt))
            }
            _ => break,
        }
    }
    "protocol"
}

fn failure(error: &Value) -> &'static str {
    let info = &error["codexErrorInfo"];
    let message = error["message"]
        .as_str()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match info.as_str() {
        Some("unauthorized") => "auth",
        Some("usageLimitExceeded") => "quota",
        Some("contextWindowExceeded") => "context",
        _ if message.starts_with("error running remote compact task:")
            || message.contains("remote compaction v2 expected") =>
        {
            "context"
        }
        _ if message.contains("model")
            && (message.contains("not supported")
                || message.contains("does not exist")
                || message.contains("unsupported model")) =>
        {
            "model"
        }
        _ => "unknown",
    }
}

fn main() {
    let mut args = env::args_os().skip(1);
    let code = match args.next().as_deref().and_then(|v| v.to_str()) {
        Some("failure") => serde_json::from_reader(io::stdin().take(65536))
            .map(|error| failure(&error))
            .unwrap_or("unknown"),
        Some(mode @ ("fork" | "isolated")) => args
            .next()
            .map(|p| protocol(Path::new(&p), mode == "isolated"))
            .unwrap_or("protocol"),
        _ => "unknown",
    };
    println!("{code}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[cfg(windows)]
    #[test]
    fn retries_locked_utf8_schema_without_relaxing_isolation() {
        use std::{fs, io::Write, os::windows::fs::OpenOptionsExt};
        let path = env::temp_dir().join(format!("侧聊-{}.json", uuid::Uuid::new_v4()));
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(&path)
            .unwrap();
        let fork = json!({
            "ephemeral":{"type":"boolean"}, "excludeTurns":{}, "runtimeWorkspaceRoots":{},
            "cwd":{}, "developerInstructions":{}, "config":{}, "sandbox":{},
            "approvalPolicy":{}, "permissions":{}, "approvalsReviewer":{}
        });
        write!(
            file,
            "{}",
            json!({"description":"测试", "definitions":{"ThreadForkParams":{"properties":fork}}})
        )
        .unwrap();
        assert_eq!(File::open(&path).unwrap_err().raw_os_error(), Some(32));
        let unlock = thread::spawn(move || {
            thread::sleep(Duration::from_millis(75));
            drop(file);
        });
        let result = protocol(&path, false);
        unlock.join().unwrap();
        assert_eq!(protocol(&path, true), "protocol");
        fs::remove_file(path).unwrap();
        assert_eq!(result, "ok");
    }

    #[test]
    fn reports_compaction_without_disclosing_details() {
        assert_eq!(
            failure(&json!({"message":"Error running remote compact task: private"})),
            "context"
        );
        assert_eq!(failure(&json!({"message":"private"})), "unknown");
        assert_eq!(failure(&Value::Null), "unknown");
    }

    #[test]
    fn structured_provider_errors_take_precedence() {
        for (info, code) in [
            ("unauthorized", "auth"),
            ("usageLimitExceeded", "quota"),
            ("contextWindowExceeded", "context"),
        ] {
            assert_eq!(
                failure(&json!({"codexErrorInfo":info, "message":"unsupported model"})),
                code
            );
        }
        assert_eq!(
            failure(&json!({"message":"This model is not supported"})),
            "model"
        );
    }
}
