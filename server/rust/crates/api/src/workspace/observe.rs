//! Capture bounded text changes in small local workspaces. A shell command
//! does not prove authorship, so these comparisons are always observations.
use super::*;
use agentsdock_storage::private_directory::Directory;
use std::{
    collections::{BTreeMap, BTreeSet},
    time::{Duration, Instant},
};
type Files = BTreeMap<String, Option<String>>;
pub(crate) struct Baseline {
    root: PathBuf,
    identity: (u64, u64),
    files: Files,
    _permit: tokio::sync::SemaphorePermit<'static>,
}
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
fn identity(dir: &OwnedFd) -> Option<(u64, u64)> {
    #[cfg(windows)]
    {
        dir.file_identity().ok()
    }
    #[cfg(unix)]
    {
        let stat = fs::fstat(dir).ok()?;
        Some((stat.st_dev as u64, stat.st_ino as u64))
    }
}
fn eligible(path: &str) -> bool {
    matches!(
        std::path::Path::new(path)
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or("")
            .to_ascii_lowercase()
            .as_str(),
        "c" | "cc"
            | "cpp"
            | "css"
            | "go"
            | "h"
            | "hpp"
            | "html"
            | "java"
            | "js"
            | "json"
            | "jsx"
            | "kt"
            | "md"
            | "mdx"
            | "py"
            | "rb"
            | "rs"
            | "sh"
            | "sql"
            | "swift"
            | "toml"
            | "ts"
            | "tsx"
            | "txt"
            | "vue"
            | "xml"
            | "yaml"
            | "yml"
    )
}
fn read_text(dir: &OwnedFd, name: &str) -> Option<String> {
    let f = open_file(dir, name).ok()?;
    let meta = f.metadata().ok()?;
    if !meta.is_file() || meta.len() > 262144 {
        return None;
    }
    #[cfg(unix)]
    if meta.nlink() != 1 {
        return None;
    }
    let mut bytes = Vec::new();
    f.take(262145).read_to_end(&mut bytes).ok()?;
    if bytes.len() > 262144
        || bytes.contains(&0)
        || bytes.iter().filter(|b| **b == b'\n').count() > 4096
    {
        return None;
    }
    String::from_utf8(bytes).ok()
}
fn capture(
    root: PathBuf,
    state: &std::path::Path,
    permit: tokio::sync::SemaphorePermit<'static>,
) -> Option<Baseline> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let home = std::env::home_dir()?.canonicalize().ok()?;
    let current = root.canonicalize().ok()?;
    let private = state.canonicalize().ok()?;
    if home.starts_with(&current) || current.starts_with(&private) || private.starts_with(&current)
    {
        return None;
    }
    let ws = Workspace {
        root: root.clone(),
        archived: true,
    };
    let key = identity(&ws.open().ok()?)?;
    let mut pending = vec![String::new()];
    let mut files = Files::new();
    let (mut count, mut bytes) = (0, 0);
    while let Some(folder) = pending.pop() {
        let dir = ws.directory(&parts(&folder).ok()?).ok()?;
        for item in directory_entries(&dir, &folder, true).ok()? {
            count += 1;
            if count > 10000 || Instant::now() > deadline {
                return None;
            }
            let name = item["name"].as_str()?;
            let path = item["path"].as_str()?;
            if item["hidden"] == true
                || path.contains(['\r', '\n', '\\'])
                || matches!(
                    name,
                    "node_modules"
                        | "__pycache__"
                        | "DerivedData"
                        | "venv"
                        | "dist"
                        | "build"
                        | "target"
                )
            {
                continue;
            }
            if item["kind"] == "directory" {
                pending.push(path.into())
            } else if eligible(path) {
                let text = if item["kind"] == "file" {
                    read_text(&dir, name)
                } else {
                    None
                };
                bytes += text.as_ref().map_or(0, String::len);
                if bytes > 16 * 1024 * 1024 {
                    return None;
                }
                files.insert(path.into(), text);
            }
        }
    }
    if identity(&ws.open().ok()?)? != key {
        return None;
    }
    Some(Baseline {
        root,
        identity: key,
        files,
        _permit: permit,
    })
}
pub(crate) async fn begin(s: &ServiceState, cwd: &str) -> Option<Baseline> {
    let permit = SLOTS.try_acquire().ok()?;
    let state = s.state_directory.clone();
    let root = PathBuf::from(cwd);
    tokio::task::spawn_blocking(move || capture(root, &state, permit))
        .await
        .ok()?
}
fn compare(before: &Files, after: &Files) -> Option<(Vec<Value>, Vec<u8>)> {
    let deadline = Instant::now() + Duration::from_secs(2);
    let mut map = serde_json::Map::new();
    let mut items = Vec::new();
    let mut total = 0;
    for path in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
        let (old, new) = (before.get(path), after.get(path));
        if old == new || matches!(old, Some(None)) || matches!(new, Some(None)) {
            continue;
        }
        let a = old.and_then(|v| v.as_deref()).unwrap_or("");
        let b = new.and_then(|v| v.as_deref()).unwrap_or("");
        total += a.len() + b.len();
        if total > 8 * 1024 * 1024 || items.len() >= 128 || Instant::now() > deadline {
            return None;
        }
        let diff = similar::TextDiff::configure()
            .deadline(deadline)
            .diff_lines(a, b);
        let (mut additions, mut deletions) = (0, 0);
        for change in diff.iter_all_changes() {
            match change.tag() {
                similar::ChangeTag::Insert => additions += 1,
                similar::ChangeTag::Delete => deletions += 1,
                _ => (),
            }
        }
        map.insert(path.clone(), json!({"before":a,"after":b}));
        items
            .push(json!({"path":path,"additions":additions,"deletions":deletions,"snapshot":true}));
    }
    let data = serde_json::to_vec(&map).ok()?;
    if items.is_empty() || data.len() > 8 * 1024 * 1024 {
        return None;
    }
    Some((items, data))
}
pub(crate) async fn finish(
    s: &ServiceState,
    id: &str,
    run: &str,
    baseline: Option<Baseline>,
) -> Option<()> {
    let before = baseline?;
    let _gate = s.turn_receipts.as_ref()?.lifecycle(id).await.ok()?;
    let snap = crate::native_turn_events::snapshot_under_gate(s, id, 0).await?;
    let mut events = snap
        .events
        .iter()
        .rev()
        .take_while(|e| e["type"] != "turn_started" || e["run_id"] == run);
    if !events.any(|e| {
        e["run_id"] == run
            && e["type"] == "tool_started"
            && matches!(e["tool"]["name"].as_str(), Some("Bash" | "apply_patch"))
    }) {
        return None;
    }
    let state = s.state_directory.clone();
    let owner = s.ownership.clone();
    let sid = id.to_owned();
    let name = format!("{run}.observed.json");
    let items = tokio::task::spawn_blocking(move || {
        let current = capture(before.root, &state, before._permit)?;
        if current.identity != before.identity {
            return None;
        }
        let (items, data) = compare(&before.files, &current.files)?;
        owner.validate().ok()?;
        Directory::open(&state, true)
            .ok()?
            .child("code_diffs", true)
            .ok()?
            .child(&sid, true)
            .ok()?
            .write(&name, &data, None, 8 * 1024 * 1024)
            .ok()?;
        Some(items)
    })
    .await
    .ok()??;
    crate::turn_queue::publish(s,id,json!({"id":uuid::Uuid::new_v4().simple().to_string(),"type":"workspace_changes_observed","backend":"codex","ts":crate::session_creation::timestamp().ok()?,"run_id":run,"diff_files":items})).await.ok()?;
    Some(())
}
#[test]
fn text_changes_skip_opaque_files() {
    let old = Files::from([("a".into(), Some("one\ntwo\n".into())), ("b".into(), None)]);
    let new = Files::from([
        ("a".into(), Some("one\nthree\nfour\n".into())),
        ("b".into(), Some("ignored".into())),
        ("c".into(), Some(String::new())),
    ]);
    let (rows, _) = compare(&old, &new).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["additions"], 2);
    assert_eq!(rows[0]["deletions"], 1);
}
#[test]
fn snapshots_are_local_bounded_and_filter_private_content() {
    let dir = std::env::temp_dir()
        .canonicalize()
        .unwrap()
        .join(uuid::Uuid::new_v4().to_string());
    let state = dir.join("state");
    let root = dir.join("workspace");
    std::fs::create_dir_all(&state).unwrap();
    std::fs::create_dir_all(&root).unwrap();
    let take = || capture(root.clone(), &state, SLOTS.try_acquire().unwrap()).unwrap();
    std::fs::write(root.join("sample.txt"), "one").unwrap();
    let before = take();
    for (name, bytes) in [
        ("sample.txt", "two"),
        (".private.txt", "hidden"),
        ("opaque.md", "zero\0"),
    ] {
        std::fs::write(root.join(name), bytes).unwrap()
    }
    let after = take();
    assert_eq!(before.identity, after.identity);
    let (rows, bytes) = compare(&before.files, &after.files).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).unwrap(),
        json!({"sample.txt":{"before":"one","after":"two"}})
    );
    for name in ["sample.txt", ".private.txt", "opaque.md"] {
        std::fs::remove_file(root.join(name)).unwrap()
    }
    for d in [root, state, dir] {
        std::fs::remove_dir(d).unwrap()
    }
}
