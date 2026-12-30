use super::*;
use sha2::{Digest, Sha256};

fn unique(rows: Vec<Candidate>, budget: usize) -> Option<Vec<Candidate>> {
    // A truncated scan cannot rule out a second workspace with the same ID.
    if budget == 0 {
        return None;
    }
    let mut result = HashMap::new();
    for row in rows {
        result
            .entry(row.id.clone())
            .and_modify(|v| *v = None)
            .or_insert(Some(row));
    }
    Some(result.into_values().flatten().collect())
}
fn workspace(s: &str) -> bool {
    let p = Path::new(s);
    p.is_absolute()
        && p.is_dir()
        && !s.chars().any(char::is_control)
        && !p
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        && p.components().collect::<PathBuf>().as_os_str() == p.as_os_str()
}
pub(super) fn cursor(home: &Path) -> Option<Vec<Candidate>> {
    let root = env("CURSOR_CONFIG_DIR")
        .or_else(|| env("XDG_CONFIG_HOME").map(|p| p.join("cursor")))
        .unwrap_or_else(|| home.join(".cursor"));
    let data = env("CURSOR_DATA_DIR").unwrap_or_else(|| home.join(".cursor"));
    let mut budget = 10000;
    let mut rows = vec![];
    for bucket in entries(&root, &root.join("chats"), &mut budget) {
        for dir in entries(&root, &bucket, &mut budget) {
            if let Some(item) = cursor_item(&root, &data, &dir) {
                rows.push(item)
            }
        }
    }
    unique(rows, budget)
}
fn cursor_item(root: &Path, data: &Path, dir: &Path) -> Option<Candidate> {
    let id = dir.file_name()?.to_str()?;
    if !valid(id) || cfg!(windows) && id.contains(':') {
        return None;
    }
    let side: Value =
        serde_json::from_slice(&bytes(root, &dir.join("meta.json"), 65536).ok()?).ok()?;
    if side["schemaVersion"] != 1 || side["hasConversation"] != true || side["isSubagent"] == true {
        return None;
    }
    let cwd = cwd(&side["cwd"])?;
    // Native Cursor uses the lowercase MD5 of the exact workspace string as a directory name.
    if !workspace(&cwd)
        || dir.parent()?.file_name()?.to_str()? != format!("{:x}", md5::compute(cwd.as_bytes()))
    {
        return None;
    }
    let path = dir.join("store.db");
    checked(root, &path).ok()?;
    if !path.is_file() {
        return None;
    }
    let mut db = readonly(&path)?;
    db.progress_handler(10000, Some(|| true)).ok()?;
    let hex: String = db
        .query_row(
            "SELECT substr(value,1,32769) FROM meta WHERE key='0' AND typeof(value)='text'",
            [],
            |r| r.get(0),
        )
        .ok()?;
    if hex.len() > 32768 || hex.len() % 2 != 0 || !hex.is_ascii() {
        return None;
    }
    let raw = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).ok())
        .collect::<Option<Vec<_>>>()?;
    let meta: Value = serde_json::from_slice(&raw).ok()?;
    if meta["agentId"] != id || !meta["subagentInfo"].is_null() {
        return None;
    }
    static SLUG: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^A-Za-z0-9]+").unwrap());
    let slug = SLUG.replace_all(&cwd, "-");
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        return None;
    }
    let path = data
        .join("projects")
        .join(slug)
        .join("agent-transcripts")
        .join(id)
        .join(format!("{id}.jsonl"));
    let (mtime, raw) = sample(data, &path, false)?;
    let modified = side["updatedAtMs"]
        .as_u64()
        .filter(|ms| (1..253402300800000).contains(ms))
        .and_then(|ms| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms)))
        .unwrap_or(mtime);
    let label=[&meta["name"],&side["title"]].into_iter().filter_map(Value::as_str).filter(|s|s.chars().count()<=4096).map(|s|clean(s,120)).find(|s|!s.is_empty()&&!s.eq_ignore_ascii_case("new agent")).or_else(||events(&raw).take(200).find_map(|v|{
 static QUERY:LazyLock<Regex>=LazyLock::new(||Regex::new(r"(?s)^(?:<timestamp>[^<>\r\n]{1,128}</timestamp>\s*)?<user_query>(.*)</user_query>\s*$").unwrap());
 if v["role"]!="user"{return None}
 v["message"]["content"].as_array()?.iter().filter(|p|p["type"]=="text").find_map(|p|preview(QUERY.captures(p["text"].as_str()?)?.get(1)?.as_str()))
 })).unwrap_or_default();
    Some(Candidate {
        backend: "cursor",
        root: data.into(),
        path,
        source_modified: Some(mtime),
        id: id.into(),
        cwd: Some(cwd),
        modified,
        label,
    })
}

pub(super) fn gemini(home: &Path) -> Option<Vec<Candidate>> {
    let root = env("GEMINI_CLI_HOME")
        .unwrap_or_else(|| home.into())
        .join(".gemini");
    let mut rows = vec![];
    let mut budget = 10000;
    for dir in entries(&root, &root.join("tmp"), &mut budget) {
        let Some(marker) = bytes(&root, &dir.join(".project_root"), 16384)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
        else {
            continue;
        };
        let cwd = marker.trim();
        if !workspace(cwd) {
            continue;
        }
        for path in entries(&root, &dir.join("chats"), &mut budget) {
            if path.file_name().and_then(|s| s.to_str()).is_some_and(|s| {
                s.starts_with("session-") && (s.ends_with(".json") || s.ends_with(".jsonl"))
            }) && let Some(row) = gemini_item(&root, &path, cwd)
            {
                rows.push(row)
            }
        }
    }
    unique(rows, budget)
}
fn gemini_item(root: &Path, path: &Path, cwd: &str) -> Option<Candidate> {
    let raw = bytes(root, path, 16 * 1024 * 1024).ok()?;
    let snapshot = if path.extension()? == "json" {
        serde_json::from_slice(&raw).ok()?
    } else {
        replay(&raw)?
    };
    let id = snapshot["sessionId"].as_str()?;
    if id.len() != 36
        || uuid::Uuid::parse_str(id).is_err()
        || snapshot.get("kind").is_some_and(|k| k != "main")
        || ["archived", "deleted", "parentSessionId"]
            .iter()
            .any(|k| !snapshot[*k].is_null() && snapshot[*k] != false && snapshot[*k] != "")
        || snapshot["projectHash"] != format!("{:x}", Sha256::digest(cwd.as_bytes()))
    {
        return None;
    }
    let rows = snapshot["messages"].as_array()?;
    if !rows.iter().any(|v| v["type"] == "gemini") {
        return None;
    }
    let mut first = None;
    for row in rows {
        if !matches!(row["type"].as_str(), Some("user" | "gemini")) {
            continue;
        }
        let content = &row["content"];
        let parts = content
            .as_array()
            .map_or(std::slice::from_ref(content), Vec::as_slice);
        if row["type"] == "user" && parts.iter().any(|p| p.get("functionResponse").is_some()) {
            continue;
        }
        let text = parts
            .iter()
            .filter(|p| p["thought"] != true)
            .filter_map(|p| p.as_str().or_else(|| p["text"].as_str()))
            .collect::<String>();
        if text.trim().is_empty()
            || row["type"] == "user" && text.trim_start().starts_with(['/', '?'])
        {
            continue;
        }
        let mid = row["id"].as_str()?;
        if mid.len() > 240 || !valid(mid) {
            return None;
        }
        if row["type"] == "user" && first.is_none() {
            first = preview(&text)
        }
    }
    let label = title(&snapshot["summary"]).unwrap_or(first?);
    Some(Candidate {
        backend: "gemini",
        root: root.into(),
        path: path.into(),
        source_modified: None,
        id: id.into(),
        cwd: Some(cwd.into()),
        modified: path.metadata().ok()?.modified().ok()?,
        label,
    })
}

// Keep the native message order across overwrites, rewinds and partial edits.
// Only content affects discovery. Tool results are never used as labels.
pub(super) fn replay(raw: &[u8]) -> Option<Value> {
    let mut meta = json!({});
    let mut rows = HashMap::<String, (usize, Value)>::new();
    let mut order = 0usize;
    fn array(v: &Value) -> Option<&[Value]> {
        if v.is_null() {
            Some(&[])
        } else {
            v.as_array().map(Vec::as_slice)
        }
    }
    for line in raw
        .split(|b| *b == b'\n')
        .filter(|s| !s.iter().all(u8::is_ascii_whitespace))
    {
        let mut v: Value = serde_json::from_slice(line).ok()?;
        v.as_object()?;
        if let Some(target) = v.get("$rewindTo") {
            let stop = rows.get(target.as_str()?).map_or(0, |r| r.0);
            rows.retain(|_, (i, _)| *i < stop);
        } else if let Some(p) = v.get("$patch") {
            if p.as_object()?.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "id" | "content" | "toolCalls" | "updates" | "removeIds" | "orderIds"
                )
            }) {
                return None;
            }
            for update in std::iter::once(p).chain(array(&p["updates"])?) {
                if let Some(id) = update["id"].as_str()
                    && let Some(row) = rows.get_mut(id)
                    && let Some(text) = update.get("content")
                {
                    row.1["content"] = text.clone();
                }
            }
            for key in array(&p["removeIds"])? {
                rows.remove(key.as_str()?);
            }
            for key in array(&p["orderIds"])? {
                if let Some(row) = rows.get_mut(key.as_str()?) {
                    order += 1;
                    row.0 = order;
                }
            }
        } else if let Some(id) = v.get("id") {
            order += 1;
            let key = id.as_str()?.to_owned();
            rows.entry(key).or_insert((order, Value::Null)).1 = v;
        } else {
            if v.get("$set").is_some() {
                v = v["$set"].take()
            }
            if v.get("messages").is_some() {
                rows.clear();
                for row in v["messages"].as_array_mut()?.drain(..) {
                    order += 1;
                    rows.insert(row["id"].as_str()?.to_owned(), (order, row));
                }
            }
            meta.as_object_mut()?.append(v.as_object_mut()?);
        }
    }
    let mut ordered = rows.into_values().collect::<Vec<_>>();
    ordered.sort_unstable_by_key(|r| r.0);
    meta["messages"] = Value::Array(ordered.into_iter().map(|r| r.1).collect());
    Some(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn replay_respects_reordering_deletion_and_rewind() {
        let value = replay(
            br#"{"$set":{"messages":[{"id":"a"},{"id":"b"},{"id":"c"},{"id":"d"}]}}
{"$patch":{"updates":[{"id":"b","content":"edited"}],"removeIds":["a"],"orderIds":["d","b","c"]}}
{"$rewindTo":"c"}"#,
        )
        .unwrap();
        assert_eq!(
            value["messages"],
            json!([{"id":"d"},{"id":"b","content":"edited"}])
        );
        assert!(replay(br#"{"$patch":{"unknown":true}}"#).is_none());
    }
}
