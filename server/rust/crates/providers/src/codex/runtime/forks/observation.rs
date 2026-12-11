//! Request-local evidence, recorded before global known-thread mutation.
//! No filesystem/provider I/O occurs in the stdout observation path.
use super::super::ownership::Known;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};
pub(super) fn seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
fn clean(value: &Value) -> &str {
    value
        .as_str()
        .unwrap_or("")
        .trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}
pub(in super::super) struct Observation {
    pub source: String,
    pub expected_cwd: String,
    pub known_epoch: u64,
    started: i64,
    limit: usize,
    candidates: Mutex<BTreeMap<String, String>>,
    overflow: AtomicBool,
    pub changed: tokio::sync::Notify,
}
impl Observation {
    pub fn new(source: String, cwd: String, known_epoch: u64, limit: usize) -> Self {
        Self {
            source,
            expected_cwd: cwd,
            known_epoch,
            started: seconds(),
            limit,
            candidates: Mutex::new(BTreeMap::new()),
            overflow: AtomicBool::new(false),
            changed: tokio::sync::Notify::new(),
        }
    }
    pub fn observe(&self, thread: &Value, known: &Known) {
        let id = clean(&thread["id"]);
        let source = clean(&thread["forkedFromId"]);
        let cwd = clean(&thread["cwd"]);
        let Some(created) = thread["createdAt"].as_i64() else {
            return;
        };
        if id.is_empty()
            || id == self.source
            || source != self.source
            || known.contains(id)
            || cwd.is_empty()
            || self.expected_cwd.is_empty()
            || created < self.started.saturating_sub(1)
            || created > seconds().saturating_add(1)
        {
            return;
        }
        let mut candidates = self.candidates.lock().expect("native fork candidates");
        if !candidates.contains_key(id) {
            if candidates.len() >= self.limit {
                self.overflow.store(true, Ordering::Release);
            } else {
                candidates.insert(id.into(), cwd.into());
            }
            self.changed.notify_waiters();
        }
    }
    pub fn snapshot(&self) -> Option<Vec<(String, String)>> {
        if self.overflow.load(Ordering::Acquire) {
            None
        } else {
            Some(
                self.candidates
                    .lock()
                    .expect("native fork candidates")
                    .iter()
                    .map(|(id, cwd)| (id.clone(), cwd.clone()))
                    .collect(),
            )
        }
    }
    pub async fn matching(&self) -> Option<Vec<String>> {
        let candidates = self.snapshot()?;
        let expected = self.expected_cwd.clone();
        tokio::task::spawn_blocking(move || {
            let expected = std::fs::canonicalize(expected).ok()?;
            Some(
                candidates
                    .into_iter()
                    .filter_map(|(id, cwd)| {
                        std::fs::canonicalize(cwd)
                            .ok()
                            .filter(|path| path == &expected)
                            .map(|_| id)
                    })
                    .collect(),
            )
        })
        .await
        .ok()
        .flatten()
    }
}
