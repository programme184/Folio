//! Bounded, read-only rollout metadata for the Codex runtime snapshot.
use super::*;
use std::io::BufRead;
use std::sync::Mutex;
use std::time::Instant;

#[derive(Default)]
pub(crate) struct Rollouts(Mutex<HashMap<String, (Instant, Option<PathBuf>)>>);
fn metadata(root: &Path, path: &Path, id: &str) -> Option<(SystemTime, u64)> {
    let file = ownership::open(root, path).ok()?;
    let meta = file.metadata().ok()?;
    let mut head = Vec::new();
    std::io::BufReader::new(file.take(256 * 1024))
        .read_until(b'\n', &mut head)
        .ok()?;
    let v: Value = serde_json::from_slice(&head).ok()?;
    let p = &v["payload"];
    if p["id"].as_str().or_else(|| p["session_id"].as_str()) != Some(id) {
        return None;
    }
    Some((meta.modified().ok()?, meta.len()))
}
impl Rollouts {
    fn find(&self, root: &Path, id: &str) -> Option<(PathBuf, SystemTime, u64)> {
        if !valid(id) {
            return None;
        }
        let cached = self.0.lock().ok()?.get(id).cloned();
        if let Some((stamp, path)) = cached {
            if let Some(path) = path {
                if let Some((at, n)) = metadata(root, &path, id) {
                    return Some((path, at, n));
                }
            } else if stamp.elapsed() < Duration::from_secs(5) {
                return None;
            }
        }
        let suffix = format!("-{id}.jsonl");
        let mut budget = 10000;
        let mut stack = vec![root.to_owned()];
        let mut hits = vec![];
        let mut other = vec![];
        while let Some(dir) = stack.pop() {
            for path in entries(root, &dir, &mut budget) {
                if path.is_dir() {
                    if !path.ends_with("archived_sessions") {
                        stack.push(path)
                    }
                } else if let Some(name) = path
                    .file_name()
                    .and_then(|v| v.to_str())
                    .filter(|n| n.ends_with(".jsonl"))
                {
                    if name.starts_with("rollout-") && name.ends_with(&suffix) {
                        hits.push(path)
                    } else {
                        other.push(path)
                    }
                }
            }
        }
        let best = [hits, other].into_iter().find_map(|files| {
            files
                .into_iter()
                .filter_map(|p| metadata(root, &p, id).map(|(at, n)| (p, at, n)))
                .max_by_key(|v| v.1)
        });
        let mut cache = self.0.lock().ok()?;
        if cache.len() >= 1024 {
            cache.clear()
        }
        cache.insert(
            id.into(),
            (Instant::now(), best.as_ref().map(|v| v.0.clone())),
        );
        best
    }
}
fn limit(key: &str, fallback: u64) -> u64 {
    std::env::var(key)
        .or_else(|_| std::env::var(format!("AGENTSDOCK_{key}")))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .filter(|v| *v > 0)
        .unwrap_or(fallback)
}
fn warning(n: u64, count: u64, warn: u64, max: u64, limit: u64) -> Option<&'static str> {
    if n >= max {
        Some("oversized")
    } else if n >= warn || count >= limit {
        Some("large")
    } else {
        None
    }
}
pub(crate) async fn snapshot(s: &ServiceState, row: &Value, thread: Option<&str>) -> Value {
    let root =
        env("CODEX_SESSIONS_ROOT").or_else(|| s.codex_home.as_ref().map(|p| p.join("sessions")));
    let metadata = if let (Some(root), Some(t)) = (root, thread) {
        let cache = s.codex_observations.rollouts.clone();
        let id = t.to_owned();
        tokio::task::spawn_blocking(move || cache.find(&root, &id))
            .await
            .ok()
            .flatten()
    } else {
        None
    };
    let warn = limit("CODEX_ROLLOUT_WARN_BYTES", 150 * 1024 * 1024);
    let max = limit("CODEX_ROLLOUT_OVERSIZED_BYTES", 400 * 1024 * 1024);
    let limit = limit("CODEX_COMPACTION_WARN_COUNT", 100);
    let count = row["codex_compaction_count"].as_u64().unwrap_or_default();
    let bytes = metadata.as_ref().map(|v| v.2);
    json!({"rollout_path":metadata.as_ref().map(|v|v.0.to_string_lossy()),"rollout_bytes":bytes,
 "rollout_mtime":metadata.as_ref().map(|v|DateTime::<Utc>::from(v.1).to_rfc3339_opts(SecondsFormat::Millis,true)),
 "thread_started_at":row["codex_thread_started_at"],"compaction_count":count,
 "warning":warning(bytes.unwrap_or_default(),count,warn,max,limit),
 "thresholds":{"rollout_warn_bytes":warn,"rollout_oversized_bytes":max,"compaction_warn_count":limit}})
}
#[test]
fn warning_boundaries() {
    assert_eq!(warning(0, 99, 150, 400, 100), None);
    assert_eq!(warning(150, 0, 150, 400, 100), Some("large"));
    assert_eq!(warning(0, 100, 150, 400, 100), Some("large"));
    assert_eq!(warning(400, 100, 150, 400, 100), Some("oversized"));
}
