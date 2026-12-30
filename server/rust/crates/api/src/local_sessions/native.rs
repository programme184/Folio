use super::*;

pub(super) fn scan(home: &Path, codex: Option<PathBuf>) -> Vec<Candidate> {
    let codex = codex
        .or_else(|| env("CODEX_HOME"))
        .unwrap_or_else(|| home.join(".codex"));
    let sessions = env("CODEX_SESSIONS_ROOT").unwrap_or_else(|| codex.join("sessions"));
    let projects = env("CLAUDE_PROJECTS_ROOT").unwrap_or_else(|| {
        env("CLAUDE_CONFIG_DIR")
            .unwrap_or_else(|| home.join(".claude"))
            .join("projects")
    });
    let mut titles = HashMap::new();
    if let Ok(raw) = bytes(&codex, &codex.join("session_index.jsonl"), 16 * 1024 * 1024) {
        for v in events(&raw).take(100000) {
            if let Some(id) = v["id"].as_str().filter(|id| valid(id))
                && let Some(t) = title(&v["thread_name"])
            {
                titles.insert(id.to_owned(), t);
            }
        }
    }
    let mut rows = vec![];
    for (root, skip, is_codex) in [
        (&projects, "subagents", false),
        (&sessions, "archived_sessions", true),
    ] {
        let mut budget = 10000;
        let mut pending = vec![root.to_path_buf()];
        while let Some(dir) = pending.pop() {
            for path in entries(root, &dir, &mut budget) {
                if path.is_dir() {
                    if path.file_name().is_some_and(|s| s != skip) {
                        pending.push(path);
                    }
                    continue;
                }
                if !path.is_file() || path.extension().is_none_or(|s| s != "jsonl") {
                    continue;
                }
                let Some((modified, raw)) = sample(root, &path, !is_codex) else {
                    continue;
                };
                if let Some(row) = if is_codex {
                    rollout(root, &path, &raw, modified, &titles)
                } else {
                    claude(root, &path, &raw, modified)
                } {
                    rows.push(row)
                }
            }
        }
    }
    rows
}
pub(super) fn user(content: &Value) -> Option<String> {
    if let Some(s) = content.as_str() {
        return preview(s);
    }
    let parts = content.as_array()?;
    if parts.iter().any(|p| p["type"] == "tool_result") {
        return None;
    }
    parts
        .iter()
        .filter(|p| matches!(p["type"].as_str(), Some("input_text" | "text")))
        .find_map(|p| preview(p["text"].as_str()?))
}
fn claude(root: &Path, path: &Path, raw: &[u8], modified: SystemTime) -> Option<Candidate> {
    let id = path.file_stem()?.to_str()?;
    if !valid(id) {
        return None;
    }
    let (mut custom, mut ai, mut first, mut dir) = (None, None, None, None);
    for v in events(raw) {
        if !v["sessionId"].is_null() && v["sessionId"] != id {
            continue;
        }
        match v["type"].as_str() {
            Some("user" | "assistant") => {
                if v["isSidechain"] == true {
                    return None;
                }
                if dir.is_none() {
                    dir = cwd(&v["cwd"])
                }
                if first.is_none() && v["type"] == "user" && v["isMeta"] != true {
                    first = user(&v["message"]["content"])
                }
            }
            Some("custom-title") if v["sessionId"] == id => {
                custom = title(&v["customTitle"]).or(custom)
            }
            Some("ai-title") if v["sessionId"] == id => ai = title(&v["aiTitle"]).or(ai),
            _ => {}
        }
    }
    Some(Candidate {
        backend: "claude",
        root: root.into(),
        path: path.into(),
        source_modified: None,
        id: id.into(),
        modified,
        cwd: dir,
        label: custom.or(ai).or(first).unwrap_or_default(),
    })
}
fn rollout(
    root: &Path,
    path: &Path,
    raw: &[u8],
    modified: SystemTime,
    titles: &HashMap<String, String>,
) -> Option<Candidate> {
    let end = raw.iter().rposition(|b| *b == b'\n')?;
    let meta = events(&raw[..end])
        .take(200)
        .find(|v| v["type"] == "session_meta")?;
    let p = &meta["payload"];
    if ["parent_thread_id", "parentThreadId"]
        .iter()
        .any(|k| p[*k].as_str().is_some_and(|s| !s.trim().is_empty()))
        || ["source", "thread_source", "threadSource"].iter().any(|k| {
            let src = &p[*k];
            src.get("subagent").is_some()
                || src.get("subAgent").is_some()
                || src
                    .as_str()
                    .is_some_and(|s| s.replace('_', "").to_lowercase().starts_with("subagent"))
        })
    {
        return None;
    }
    let id = p["id"].as_str().or_else(|| p["session_id"].as_str())?;
    if !valid(id) {
        return None;
    }
    let label = titles
        .get(id)
        .cloned()
        .or_else(|| {
            events(raw).take(200).find_map(|v| {
                let msg = &v["payload"];
                if v["type"] == "response_item" && msg["type"] == "message" && msg["role"] == "user"
                {
                    user(&msg["content"])
                } else if v["type"] == "event_msg" && msg["type"] == "user_message" {
                    preview(msg["message"].as_str()?)
                } else {
                    None
                }
            })
        })
        .unwrap_or_default();
    Some(Candidate {
        backend: "codex",
        root: root.into(),
        path: path.into(),
        source_modified: None,
        id: id.into(),
        cwd: cwd(&p["cwd"]),
        label,
        modified,
    })
}
