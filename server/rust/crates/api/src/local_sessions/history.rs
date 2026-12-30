//! Project user-visible text from native transcripts. No raw event or tool data
//! is ever copied into the session event log.
use super::*;
use std::collections::VecDeque;

fn content(value: &Value, backend: &str, user: bool) -> Option<String> {
    static QUERY: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?s)^(?:<timestamp>[^<>\r\n]{1,128}</timestamp>\s*)?<user_query>(.*)</user_query>\s*$").unwrap()
    });
    let parts = value
        .as_array()
        .map_or(std::slice::from_ref(value), Vec::as_slice);
    if user
        && parts
            .iter()
            .any(|v| v["type"] == "tool_result" || v.get("functionResponse").is_some())
    {
        return None;
    }
    let mut texts = vec![];
    for p in parts {
        if p["thought"] == true {
            continue;
        }
        let text = match backend {
            "cursor" if p["type"] == "text" => p["text"].as_str().and_then(|s| {
                if user {
                    Some(QUERY.captures(s)?.get(1)?.as_str())
                } else {
                    Some(s)
                }
            }),
            "cursor" => None,
            "gemini" => p.as_str().or_else(|| p["text"].as_str()),
            _ if matches!(
                p["type"].as_str(),
                Some("text" | "input_text" | "output_text")
            ) =>
            {
                p["text"].as_str()
            }
            _ => p.as_str(),
        };
        if let Some(text) = text {
            texts.push(text)
        }
    }
    let text = texts.join(if backend == "gemini" { "" } else { "\n" });
    let text = if user {
        human_text(text.trim()).trim()
    } else {
        text.trim()
    };
    if text.is_empty()
        || user && (preview(text).is_none() || backend == "gemini" && text.starts_with(['/', '?']))
    {
        return None;
    }
    Some(text.into())
}
fn item(v: &Value, backend: &str) -> Option<Value> {
    let p = &v["payload"];
    let (role, body) = match backend {
        "claude"
            if v["isMeta"] != true && v["isCompactSummary"] != true && v["isSidechain"] != true =>
        {
            (v["type"].as_str()?, &v["message"]["content"])
        }
        "codex" if v["type"] == "response_item" && p["type"] == "message" => {
            (p["role"].as_str()?, &p["content"])
        }
        "codex" if v["type"] == "event_msg" => (
            match p["type"].as_str()? {
                "user_message" => "user",
                "agent_message" => "assistant",
                _ => return None,
            },
            &p["message"],
        ),
        "cursor" => (v["role"].as_str()?, &v["message"]["content"]),
        "gemini" => (
            match v["type"].as_str()? {
                "gemini" => "assistant",
                "user" => "user",
                _ => return None,
            },
            &v["content"],
        ),
        _ => return None,
    };
    if !matches!(role, "assistant" | "user") {
        return None;
    }
    let text = content(body, backend, role == "user")?;
    let mut out = if role == "user" {
        json!({"type":"turn_started","prompt":text,"provider_history_sanitized":true})
    } else {
        json!({"type":"assistant_text","text":text})
    };
    if backend == "codex" && role == "assistant" {
        if let Some(phase @ ("commentary" | "final_answer")) = p["phase"].as_str() {
            out["phase"] = json!(phase);
            if phase == "commentary" {
                out["type"] = json!("reasoning_summary")
            }
        }
        if let Some(id) = p["id"].as_str().filter(|id| valid(id)) {
            out["item_id"] = json!(id)
        }
    }
    if let Some(ts) = v["timestamp"]
        .as_str()
        .filter(|s| DateTime::parse_from_rfc3339(s).is_ok())
    {
        out["ts"] = json!(ts)
    }
    Some(out)
}
fn merge(last: &mut Value, row: &Value) -> bool {
    if last["prompt"] != row["prompt"] || last["text"] != row["text"] {
        return false;
    }
    for key in ["phase", "item_id"] {
        if !last[key].is_null() && !row[key].is_null() && last[key] != row[key] {
            return false;
        }
    }
    for k in ["phase", "ts", "item_id"] {
        if last[k].is_null() && !row[k].is_null() {
            last[k] = row[k].clone()
        }
    }
    if last["phase"] == "commentary" {
        last["type"] = json!("reasoning_summary")
    }
    true
}
pub(super) struct Loaded {
    pub rows: Vec<Value>,
    pub checkpoint: Value,
    pub continued: bool,
    pub pending: bool,
}
/// Retain only the bounded tail on first import. On subsequent reads verify
/// the projected prefix, then consume the earliest unseen records in order.
/// An edited source invalidates its position and requires timeline alignment.
struct Window {
    limit: usize,
    tail: VecDeque<Value>,
    hash: sha2::Sha256,
    count: usize,
    prior: Value,
    next: Vec<Value>,
    saved: Option<Value>,
}
impl Window {
    fn new(requested: usize, prior: Value) -> Self {
        use sha2::Digest;
        let max = std::env::var("AGENTSDOCK_HISTORY_IMPORT_LIMIT")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|v| *v > 0)
            .unwrap_or(400)
            .min(2000);
        Self {
            limit: if requested == 0 {
                max
            } else {
                requested.min(max)
            },
            prior,
            tail: VecDeque::new(),
            hash: sha2::Sha256::new(),
            count: 0,
            next: vec![],
            saved: None,
        }
    }
    fn point(&self) -> Value {
        use sha2::Digest;
        json!({"count":self.count,"digest":format!("{:x}",self.hash.clone().finalize())})
    }
    fn accept(&mut self, v: Value) {
        use sha2::Digest;
        self.hash
            .update(serde_json::to_vec(&v).expect("history projection is JSON"));
        self.hash.update(b"\n");
        self.count += 1;
        if self.saved.is_some() {
            if self.next.len() < self.limit {
                self.next.push(v);
                if self.next.len() == self.limit {
                    self.saved = Some(self.point())
                }
            }
        } else if self.prior["count"] == self.count
            && self.prior["digest"] == self.point()["digest"]
        {
            self.saved = Some(self.point());
            self.tail.clear()
        } else {
            if self.tail.len() == self.limit {
                self.tail.pop_front();
            }
            self.tail.push_back(v);
        }
    }
    fn finish(self) -> Loaded {
        let continued = self.saved.is_some();
        let checkpoint = if continued && self.next.len() == self.limit {
            self.saved.clone().unwrap()
        } else {
            self.point()
        };
        Loaded {
            pending: continued
                && checkpoint["count"]
                    .as_u64()
                    .is_some_and(|n| n < self.count as u64),
            rows: if continued {
                self.next
            } else {
                self.tail.into()
            },
            checkpoint,
            continued,
        }
    }
}
pub(super) fn read(c: &Candidate, prior: Value, limit: usize) -> Option<Loaded> {
    let mut window = Window::new(limit, prior);
    let mut pending = None;
    let mut push = |v: &Value| {
        if let Some(row) = item(v, c.backend) {
            if c.backend == "codex" && pending.as_mut().is_some_and(|prev| merge(prev, &row)) {
                return;
            }
            if let Some(previous) = pending.replace(row) {
                window.accept(previous)
            }
        }
    };
    if c.backend == "gemini" {
        let raw = bytes(&c.root, &c.path, 16 * 1024 * 1024).ok()?;
        let snapshot = if c.path.extension()? == "json" {
            serde_json::from_slice(&raw).ok()?
        } else {
            optional::replay(&raw)?
        };
        if snapshot["sessionId"] != c.id {
            return None;
        }
        for v in snapshot["messages"].as_array()? {
            push(v)
        }
    } else {
        use std::io::BufRead;
        let file = ownership::open(&c.root, &c.path).ok()?;
        let before = file.metadata().ok()?;
        let mut reader = std::io::BufReader::new(file.take(before.len()));
        let mut line = Vec::new();
        let mut meta = false;
        loop {
            line.clear();
            if (&mut reader)
                .take(32 * 1024 * 1024 + 1)
                .read_until(b'\n', &mut line)
                .ok()?
                == 0
            {
                break;
            }
            if line.len() > 32 * 1024 * 1024 {
                return None;
            }
            let Ok(v) = serde_json::from_slice::<Value>(&line) else {
                continue;
            };
            if c.backend == "claude" && !v["sessionId"].is_null() && v["sessionId"] != c.id {
                continue;
            }
            if c.backend == "codex" && v["type"] == "session_meta" && !meta {
                let p = &v["payload"];
                if p["id"].as_str().or_else(|| p["session_id"].as_str()) != Some(c.id.as_str()) {
                    return None;
                }
                meta = true;
            }
            push(&v)
        }
        if c.backend == "codex" && !meta
            || reader.get_ref().limit() != 0
            || reader.get_ref().get_ref().metadata().ok()?.len() != before.len()
        {
            return None;
        }
    }
    let after = c.path.symlink_metadata().ok()?;
    if !ownership::safe(&after) || after.modified().ok()? != c.source_modified.unwrap_or(c.modified)
    {
        return None;
    }
    if let Some(last) = pending {
        window.accept(last)
    }
    let mut loaded = window.finish();
    if !loaded.pending && matches!(c.backend, "codex" | "claude") {
        let stamp = maintenance::stamp(&c.root, &c.path)?;
        if c.path.symlink_metadata().ok()?.modified().ok()? != c.modified {
            return None;
        }
        loaded.checkpoint["source"] = stamp;
    }
    Some(loaded)
}

pub(super) fn journal(
    c: &Candidate,
    id: &str,
    now: &str,
    through: usize,
    items: Vec<Value>,
) -> Vec<Value> {
    let run = format!(
        "import_{}",
        &uuid::Uuid::new_v4().simple().to_string()[..12]
    );
    let mut events = vec![
        json!({"type":"history_imported","provider_session_id":c.id,"message":format!("Imported {} rough messages from {} history.",items.len(),c.backend)}),
    ];
    events.extend(items);
    let mut last = now.to_string();
    events.push(json!({"type":"turn_finished","result_text":"","message":"Imported history replay finished."}));
    for (i, event) in events.iter_mut().enumerate() {
        if let Some(ts) = event["ts"].as_str() {
            last = ts.to_owned()
        } else {
            event["ts"] = json!(if event["type"] == "turn_finished" {
                last.as_str()
            } else {
                now
            })
        }
        event["seq"] = json!(through + i + 1);
        event["session_id"] = json!(id);
        event["run_id"] = json!(run);
        event["backend"] = json!(c.backend);
        event["id"] = json!(format!(
            "evt_{}",
            &uuid::Uuid::new_v4().simple().to_string()[..16]
        ));
        event["imported"] = json!(true);
    }
    events
}
