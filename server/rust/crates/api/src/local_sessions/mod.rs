//! Discovery and synchronization of local provider transcripts.
mod bulk;
mod history;
pub(crate) mod hygiene;
pub(crate) mod maintenance;
mod native;
mod optional;
mod ownership;
pub(crate) mod prune;
mod sync;
use super::{
    ServiceState,
    session_metadata::{error, response},
};
use axum::{
    extract::{RawQuery, State},
    response::Response,
};
pub(super) use bulk::import;
use chrono::{DateTime, SecondsFormat, Utc};
use ownership::{Keys, bytes, checked};
use regex::Regex;
use serde_json::{Value, json};
use std::io::{Read, Seek, SeekFrom};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, SystemTime},
};
pub(super) use sync::sync;

fn readonly(path: &Path) -> Option<rusqlite::Connection> {
    use rusqlite::{Connection, OpenFlags as F};
    let db = Connection::open_with_flags(path, F::SQLITE_OPEN_READ_ONLY | F::SQLITE_OPEN_NOFOLLOW)
        .ok()?;
    db.busy_timeout(Duration::from_millis(50)).ok()?;
    db.execute_batch("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF;")
        .ok()?;
    Some(db)
}
fn env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}
fn valid(id: &str) -> bool {
    id.len() <= 256
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}
fn clean(s: &str, n: usize) -> String {
    use unicode_general_category::{GeneralCategory::*, get_general_category as category};
    s.chars()
        .filter(|&c| {
            c.is_whitespace()
                || matches!(c, '\u{200c}' | '\u{200d}')
                || !matches!(category(c), Control | Format | Surrogate)
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(n)
        .collect()
}
fn title(value: &Value) -> Option<String> {
    static AUTO: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(New|Child) session - \d{4}-\d{2}-\d{2}").unwrap());
    let s = value.as_str()?;
    if s.chars().count() > 4096 {
        return None;
    }
    let t = clean(s, 120);
    (!matches!(
        t.to_lowercase().as_str(),
        "" | "new chat" | "new session" | "untitled"
    ) && !AUTO.is_match(&t))
    .then_some(t)
}
/// Remove only provider framing at a transcript boundary. Lengths emitted
/// by Python are Unicode code points, not UTF-8 bytes.
pub(super) fn human_text(mut s: &str) -> &str {
    if s.starts_with("[AgentsDock context]\nPaired chat question. Your final answer goes to the sender.")
        && s.ends_with("\n[End AgentsDock context]") {
        return "";
    }
    if s.starts_with("[AgentsDock context]\n") {
        if let Some((_,rest))=s.split_once("\n[End AgentsDock context]\n\n"){s=rest}
 else if s.starts_with("[AgentsDock context]\nYou are responding through AgentsDock, backed by AgentsServer.\n")
 &&let Some((_,rest))=s.split_once("User prompt follows.\n]\n\n"){
 s=rest;
 if s.starts_with("Scheduled jobs:")&&let Some((_,jobs))=s.split_once("Current jobs for this chat (turn-start snapshot; prompts omitted):")&&let Some((_,rest))=jobs.split_once("\n\n"){s=rest}
 if s.trim_start_matches('\n').starts_with("[Per-chat system instructions]\n")&&let Some((_,rest))=s.split_once("\n[End per-chat system instructions]\n\n"){s=rest}
 }
    }
    loop {
        let before = s;
        for (label, legacy) in [
            ("Fork memory context", "fork memory context"),
            ("Codex rollover memory", "Codex rollover memory"),
        ] {
            if let Some(rest) = s.strip_prefix(&format!("[{label}; chars="))
                && let Some((count, memory)) = rest.split_once("]\n")
                && let Ok(n) = count.parse::<usize>()
                && n <= memory.len()
                && let Some((i, _)) = memory.char_indices().nth(n)
                && let Some(rest) =
                    memory[i..].strip_prefix(&format!("\n[End {label}]\n\n[Current user prompt]\n"))
            {
                s = rest;
                continue;
            }
            if s.starts_with(&format!("[{label}]\n"))
                && let Some((_, rest)) =
                    s.rsplit_once(&format!("\n[End {legacy}]\n\n[Current user prompt]\n"))
            {
                s = rest
            }
        }
        if before.len() == s.len() {
            break;
        }
    }
    if let Some((prompt, block)) = s.rsplit_once("\n\n[AgentsDock provider authority]\n")
        && block.contains("[End AgentsDock provider authority]")
        && (block.starts_with("authority-file=")
            && block.contains("chat-id=")
            && block.contains("(bound to this server, chat, and live run)")
            && block.contains("usage: see AgentsDock instructions")
            || block.contains("This authority file is bound to this server, chat, and live run.")
                && block.contains("Do not read, print, quote, or expose the authority file."))
    {
        s = prompt
    }
    s
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn generated_history_context_uses_exact_unicode_boundaries() {
        let text = "[AgentsDock context]\nprivate\n[End AgentsDock context]\n\n[Fork memory context; chars=2]\n中文\n[End Fork memory context]\n\n[Current user prompt]\nQuestion";
        assert_eq!(human_text(text), "Question");
        assert_eq!(human_text("[AgentsDock context]\nLocal @Chat routes in reference order: []\n[End AgentsDock context]\n\nAsk @plan"), "Ask @plan");
        assert_eq!(human_text("[AgentsDock context]\nPaired chat question. Your final answer goes to the sender. Hidden\n[End AgentsDock context]"), "");
        assert_eq!(preview(text).as_deref(), Some("Question"));
        let quote = "Example\n[End AgentsDock context]\n\nQuestion";
        assert_eq!(human_text(quote), quote);
        let invalid = "[Fork memory context; chars=1]\n中文\n[End Fork memory context]\n\n[Current user prompt]\nQuestion";
        assert_eq!(human_text(invalid), invalid);
    }
}
fn preview(s: &str) -> Option<String> {
    let s = human_text(s.trim()).trim();
    if [
        "<environment_context>",
        "<permissions instructions>",
        "<system-reminder>",
        "<subagent_notification>",
        "<turn_aborted>",
        "<session_context>",
        "<hook_context>",
        "# AGENTS.md instructions",
        "<local-command",
        "<command-name>",
        "<agentsdock",
        "<app-context>",
    ]
    .iter()
    .any(|p| s.starts_with(p))
    {
        return None;
    }
    let text = clean(s, 160);
    (!text.is_empty()).then_some(text)
}
fn cwd(v: &Value) -> Option<String> {
    let s = v.as_str()?;
    (s.len() <= 16384 && !s.chars().any(char::is_control) && Path::new(s).is_absolute())
        .then(|| s.into())
}
fn entries(root: &Path, dir: &Path, budget: &mut usize) -> Vec<PathBuf> {
    let mut out = vec![];
    if *budget == 0 || checked(root, dir).is_err() {
        return out;
    }
    if let Ok(files) = dir.read_dir() {
        for entry in files.take(*budget) {
            *budget -= 1;
            if let Ok(e) = entry
                && e.path()
                    .symlink_metadata()
                    .is_ok_and(|m| ownership::safe(&m))
            {
                out.push(e.path());
            }
        }
    }
    out
}
fn sample(root: &Path, path: &Path, tail: bool) -> Option<(SystemTime, Vec<u8>)> {
    let mut file = ownership::open(root, path).ok()?;
    let meta = file.metadata().ok()?;
    const MAX: u64 = 1024 * 1024;
    let mut buf = Vec::new();
    (&mut file).take(MAX).read_to_end(&mut buf).ok()?;
    if meta.len() > MAX {
        buf.truncate(buf.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1));
        if tail {
            file.seek(SeekFrom::Start((meta.len() - MAX).max(MAX - 1)))
                .ok()?;
            let mut end = vec![];
            (&mut file).take(MAX).read_to_end(&mut end).ok()?;
            if let Some(i) = end.iter().position(|b| *b == b'\n') {
                buf.extend_from_slice(&end[i + 1..]);
            }
        }
    }
    Some((meta.modified().ok()?, buf))
}
fn events(raw: &[u8]) -> impl Iterator<Item = Value> + '_ {
    raw.split(|b| *b == b'\n').filter_map(|v| {
        serde_json::from_slice::<Value>(v)
            .ok()
            .filter(Value::is_object)
    })
}
#[derive(Clone)]
struct Candidate {
    root: PathBuf,
    path: PathBuf,
    source_modified: Option<SystemTime>,
    backend: &'static str,
    id: String,
    cwd: Option<String>,
    label: String,
    modified: SystemTime,
}
impl Candidate {
    fn public(self) -> Value {
        let label = if self.label.is_empty() {
            let mut name = self.backend.to_string();
            name[..1].make_ascii_uppercase();
            format!("{name} chat {:.8}", self.id)
        } else {
            clean(&self.label, 240)
        };
        json!({"backend":self.backend,"provider_session_id":self.id,"cwd":self.cwd,"label":label,"updated_at":DateTime::<Utc>::from(self.modified).to_rfc3339_opts(SecondsFormat::Micros,true)})
    }
}
#[derive(Default)]
struct Filters {
    cursor: bool,
    gemini: bool,
    limit: usize,
}
fn filters(query: &str) -> Option<Filters> {
    let mut f = Filters {
        limit: 200,
        ..Default::default()
    };
    for (k, v) in form_urlencoded::parse(query.as_bytes()) {
        let boolean = || match v.to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" | "on" | "y" | "t" => Some(true),
            "0" | "false" | "no" | "off" | "n" | "f" => Some(false),
            _ => None,
        };
        match k.as_ref() {
            "limit" => f.limit = v.parse().ok()?,
            "include_cursor" => f.cursor = boolean()?,
            "include_gemini" => f.gemini = boolean()?,
            _ => {}
        }
    }
    (1..=500).contains(&f.limit).then_some(f)
}
pub(super) async fn list(
    State(state): State<Arc<ServiceState>>,
    RawQuery(query): RawQuery,
) -> Response {
    static SCAN: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
    let Some(f) = filters(query.as_deref().unwrap_or("")) else {
        return response(Err(error(422, "Invalid discovery query")));
    };
    let Ok(permit) = SCAN.try_acquire() else {
        return response(Err(error(429, "Discovery busy")));
    };
    let unavailable = || error(503, "Local session ownership unavailable");
    if state.ownership.validate().is_err() {
        return response(Err(unavailable()));
    }
    let s = state.clone();
    let result = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let home =
            env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).or_else(std::env::home_dir)?;
        let mut keys = Keys::new();
        ownership::extend(&mut keys, &home, &s.state_directory).ok()?;
        let mut rows = native::scan(&home, s.codex_home.clone());
        if f.cursor {
            rows.extend(optional::cursor(&home)?)
        }
        if f.gemini {
            rows.extend(optional::gemini(&home)?)
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r.modified));
        Some((keys, rows))
    })
    .await;
    let Ok(Some((mut keys, rows))) = result else {
        return response(Err(unavailable()));
    };
    if state.ownership.validate().is_err() {
        return response(Err(unavailable()));
    }
    let registry = match state.sessions.snapshot().await {
        Ok(v) => v,
        Err(e) => return response(Err(e)),
    };
    for row in registry.records.values() {
        ownership::claim(&mut keys, row, &state.default_backend)
    }
    let sessions: Vec<_> = rows
        .into_iter()
        .filter(|r| keys.insert((r.backend.to_owned(), r.id.clone())))
        .take(f.limit)
        .map(Candidate::public)
        .collect();
    response(Ok(json!({"sessions":sessions})))
}
