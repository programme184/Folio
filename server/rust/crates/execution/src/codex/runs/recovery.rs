//! Fold exact application lifecycle evidence before admitting another run.
use super::{Journal, Manager, ProcessOwnership, Result, error};
use crate::codex::idle::BorrowKind;
use agentsdock_chat::receipts::valid_request_id;
use serde_json::Value;
use std::sync::Arc;

const HISTORY_LIMIT: u64 = 16;
mod publication;

#[derive(Debug, PartialEq, Eq)]
pub enum NativeStatus {
    InProgress,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, PartialEq, Eq)]
pub enum RecoveryStatus {
    Idle,
    Unproven,
    Found {
        run: String,
        thread: String,
        turn: String,
        status: NativeStatus,
    },
    Recovered {
        turn: String,
    },
}

#[derive(PartialEq, Eq)]
enum RecoveryMode {
    Inspect,
    Completed,
    Terminal,
}

/// Inspect only the currently bound thread. A missing or ambiguous match
/// cannot clear admission, and a match does not itself publish a terminal.
pub async fn inspect_recovery(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
) -> Result<RecoveryStatus> {
    recover(manager, ownership, session, RecoveryMode::Inspect).await
}

/// Publish a supported completed turn only when native history and the
/// existing application journal prove the same ordered output.
pub async fn reconcile_completed(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
) -> Result<RecoveryStatus> {
    recover(manager, ownership, session, RecoveryMode::Completed).await
}

/// Also settle a proven interruption with supported reasoning in native
/// history and the journal. An ambiguous result stays fenced.
pub async fn reconcile_terminal(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
) -> Result<RecoveryStatus> {
    recover(manager, ownership, session, RecoveryMode::Terminal).await
}

async fn recover(
    manager: &Manager,
    ownership: Arc<ProcessOwnership>,
    session: &str,
    mode: RecoveryMode,
) -> Result<RecoveryStatus> {
    if ownership.state_directory() != manager.run_context().0 {
        return Err(error(
            503,
            "native recovery requires its manager's owned root",
        ));
    }
    let row = manager.row(session).await?;
    let bound =
        |row: &Value| agentsdock_sessions::provider_settings::restoration_parent(row, "codex");
    if bound(&row).is_none() {
        return Ok(RecoveryStatus::Unproven);
    }
    // Do not create a journal as a side effect of probing an imported thread
    // that has never run in this server.
    let state = ownership.state_directory().to_owned();
    let id = session.to_owned();
    let exists = tokio::task::spawn_blocking(move || {
        use agentsdock_storage::private_directory::Directory;
        Directory::open(&state, true)?
            .open_child("sessions", true)?
            .open_child(&id, true)?
            .open_read("events.jsonl")
    })
    .await
    .map_err(|_| error(503, "native recovery journal lookup stopped"))?;
    match exists {
        Ok(_) => {}
        Err(failure) if failure.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RecoveryStatus::Idle);
        }
        Err(_) => return Err(error(503, "native recovery journal is unavailable")),
    }
    let (journal, observed) = Journal::open_inspected(
        ownership,
        session.into(),
        publication::Observed::default(),
        publication::Observed::observe,
    )
    .await
    .map_err(|_| error(503, "native recovery journal is unavailable"))?;
    let (run, thread) = match observed.evidence {
        Evidence::Started { run, thread } if bound(&row).as_deref() == Some(&thread) => {
            (run, thread)
        }
        other => {
            journal
                .close()
                .await
                .map_err(|_| error(503, "native recovery journal did not close"))?;
            return Ok(if matches!(other, Evidence::Idle) {
                RecoveryStatus::Idle
            } else {
                RecoveryStatus::Unproven
            });
        }
    };
    let manager_for_work = manager.clone();
    let cleanup = journal.clone();
    let work = manager
        .start_owned(session, BorrowKind::Maintenance, move |lease| async move {
            let result = async {
                let row = manager_for_work.row(lease.session()).await?;
                if bound(&row).as_deref() != Some(&thread) {
                    return Ok(RecoveryStatus::Unproven);
                }
                let rows = lease
                    .runtime()?
                    .list_turns(&thread, HISTORY_LIMIT, "full", "desc")
                    .await
                    .map_err(|_| error(503, "native recovery history is unavailable"))?;
                let status = correlate(run, thread, &rows);
                if mode != RecoveryMode::Inspect
                    && let RecoveryStatus::Found {
                        run,
                        thread,
                        turn,
                        status: native_status,
                    } = &status
                    && let Some(latest) = rows.first().filter(|row| row["id"] == turn.as_str())
                {
                    let recovered = match native_status {
                        NativeStatus::Completed => {
                            publication::commit_completed(
                                &journal,
                                observed.prefix,
                                run,
                                thread,
                                turn,
                                latest,
                            )
                            .await?
                        }
                        NativeStatus::Interrupted if mode == RecoveryMode::Terminal => {
                            publication::commit_interrupted(
                                &journal,
                                observed.prefix,
                                run,
                                thread,
                                turn,
                                latest,
                            )
                            .await?
                        }
                        _ => false,
                    };
                    if recovered {
                        return Ok(RecoveryStatus::Recovered { turn: turn.clone() });
                    }
                }
                Ok(status)
            }
            .await;
            journal
                .close()
                .await
                .map_err(|_| error(503, "native recovery journal did not close"))?;
            result
        })
        .await;
    match work {
        Ok(work) => work.wait().await,
        Err(failure) => {
            cleanup
                .close()
                .await
                .map_err(|_| error(503, "native recovery journal did not close"))?;
            Err(failure)
        }
    }
}

fn correlate(run: String, thread: String, rows: &[Value]) -> RecoveryStatus {
    if rows.len() > HISTORY_LIMIT as usize {
        return RecoveryStatus::Unproven;
    }
    let mut matched = None;
    for row in rows {
        if row.get("threadId").is_some_and(|id| id != thread.as_str()) {
            return RecoveryStatus::Unproven;
        }
        let Some(items) = row["items"].as_array() else {
            return RecoveryStatus::Unproven;
        };
        for item in items {
            if !item.is_object() {
                return RecoveryStatus::Unproven;
            }
            if item["type"] != "userMessage"
                || !["clientId", "id", "clientUserMessageId"]
                    .iter()
                    .any(|key| item[key] == run.as_str())
            {
                continue;
            }
            if matched.replace(row).is_some() {
                return RecoveryStatus::Unproven;
            }
        }
    }
    let Some(row) = matched else {
        return RecoveryStatus::Unproven;
    };
    let Some(turn) = row["id"]
        .as_str()
        .filter(|id| !id.is_empty() && id.len() <= 512)
    else {
        return RecoveryStatus::Unproven;
    };
    if rows.iter().filter(|row| row["id"] == turn).count() != 1 {
        return RecoveryStatus::Unproven;
    }
    let status = match row["status"].as_str() {
        Some("inProgress") => NativeStatus::InProgress,
        Some("completed") => NativeStatus::Completed,
        Some("failed") => NativeStatus::Failed,
        Some("interrupted") => NativeStatus::Interrupted,
        _ => return RecoveryStatus::Unproven,
    };
    RecoveryStatus::Found {
        run,
        thread,
        turn: turn.into(),
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_one_exact_native_user_item_proves_a_turn() {
        let lookup = |rows: &[Value]| correlate("run".into(), "thread".into(), rows);
        let hit = json!({"id":"turn","status":"completed","items":[
            {"type":"userMessage","id":"run"},
            {"type":"agentMessage","id":"reply","text":"answer"},
        ]});
        assert_eq!(
            lookup(std::slice::from_ref(&hit)),
            RecoveryStatus::Found {
                run: "run".into(),
                thread: "thread".into(),
                turn: "turn".into(),
                status: NativeStatus::Completed,
            }
        );
        let mut wrong_type = hit.clone();
        wrong_type["items"][0] = json!({"type":"agentMessage","id":"run","text":"run"});
        let mut wrong_thread = hit.clone();
        wrong_thread["threadId"] = json!("other");
        let mut wrong_status = hit.clone();
        wrong_status["status"] = json!("unknown");
        let mut repeated = hit.clone();
        repeated["id"] = json!("second");
        assert_eq!(lookup(&[wrong_type]), RecoveryStatus::Unproven);
        assert_eq!(lookup(&[wrong_thread]), RecoveryStatus::Unproven);
        assert_eq!(lookup(&[wrong_status]), RecoveryStatus::Unproven);
        assert_eq!(lookup(&[hit, repeated]), RecoveryStatus::Unproven);
        assert_eq!(lookup(&[]), RecoveryStatus::Unproven);
    }
}

#[derive(Default)]
pub(super) enum Evidence {
    #[default]
    Idle,
    Started {
        run: String,
        thread: String,
    },
    Conflicting,
}

impl Evidence {
    pub(super) fn observe(&mut self, event: &Value) {
        if event["backend"] != "codex" || event["transport"] != "app-server" {
            return;
        }
        match event["type"].as_str() {
            Some("turn_started")
                if event["client_request_id"]
                    .as_str()
                    .is_some_and(valid_request_id)
                    && event.get("provider_thread_id").is_some() =>
            {
                *self = match (
                    &self,
                    event["run_id"].as_str(),
                    event["provider_thread_id"].as_str(),
                ) {
                    (Self::Idle, Some(run), Some(thread))
                        if !run.is_empty()
                            && run.len() <= 512
                            && !thread.is_empty()
                            && thread.len() <= 512 =>
                    {
                        Self::Started {
                            run: run.into(),
                            thread: thread.into(),
                        }
                    }
                    _ => Self::Conflicting,
                };
            }
            Some("turn_finished") => {
                if let Self::Started { run, thread } = self
                    && event["run_id"] == run.as_str()
                    && event["provider_thread_id"] == thread.as_str()
                    && (event["provider_turn_id"]
                        .as_str()
                        .is_some_and(|id| !id.is_empty())
                        || ((event["native_dispatch_skipped"] == true
                            || event["recovered_after_restart"] == true)
                            && event["provider_turn_id"].is_null()
                            && event["stopped"] == true))
                {
                    *self = Self::Idle;
                }
            }
            _ => {}
        }
    }
}
