//! One-shot and forced history reconciliation. A timeline anchor is required
//! after source edits. A verified prefix allows repeated exchanges to survive.
use super::*;
use crate::{native_turn_events, session_creation, session_facts, turn_queue};
use agentsdock_sessions::{
    Mutation,
    application_events::Store,
    registry::{Command, CommittedStep, Result},
};
use axum::{Json, extract::Path as Session};

fn report(n: usize, source: Option<&Path>, message: &str) -> Value {
    json!({"ok":true,"imported":n,"source_path":source,"message":message})
}
fn key(v: &Value) -> Option<(bool, &str)> {
    let (user, text) = match v["type"].as_str()? {
        "turn_started" => (true, v["prompt"].as_str()?),
        "assistant_text" => (false, v["text"].as_str()?),
        "reasoning_summary" if v["phase"] == "commentary" => (false, v["text"].as_str()?),
        "turn_finished" => (false, v["result_text"].as_str()?),
        _ => return None,
    };
    let text = text.trim();
    (!text.is_empty()).then_some((user, text))
}
fn same(a: &Value, b: &Value) -> bool {
    key(a) == key(b)
        && ["item_id", "phase"]
            .iter()
            .all(|k| a[*k].is_null() || b[*k].is_null() || a[*k] == b[*k])
}
fn unseen(timeline: &[Value], source: &[Value]) -> Option<usize> {
    let shown = timeline
        .iter()
        .filter(|e| key(e).is_some())
        .collect::<Vec<_>>();
    if shown.len() <= source.len() && shown.iter().zip(source).all(|(a, b)| same(a, b)) {
        return Some(shown.len());
    }
    // Find the newest timeline message which has a matching source occurrence.
    // Index by content so a disjoint history does not cost a quadratic search.
    let mut positions = HashMap::<_, Vec<usize>>::new();
    for (i, v) in source.iter().enumerate() {
        positions.entry(key(v)?).or_default().push(i)
    }
    for v in shown.into_iter().rev() {
        if let Some(indices) = positions.get(&key(v)?)
            && let Some(i) = indices.iter().rev().find(|&&i| same(v, &source[i]))
        {
            return Some(*i + 1);
        }
    }
    None
}
// Only native messages after the checkpoint are credits. Each occurrence
// can cancel one matching source message, in chronological order. Preserve
// externally authored messages before and between the local echoes.
fn reconcile(events: &[Value], previous: usize, source: Vec<Value>) -> (Vec<Value>, usize) {
    let mut credits = events
        .iter()
        .enumerate()
        .skip(previous)
        .filter(|(_, e)| e["imported"] != true && key(e).is_some())
        .peekable();
    let mut consumed = previous;
    let mut fresh = vec![];
    for row in source {
        if credits.peek().is_some_and(|(_, v)| same(v, &row)) {
            consumed = credits.next().unwrap().0 + 1;
        } else {
            fresh.push(row)
        }
    }
    if credits.peek().is_none() {
        consumed = events.len()
    }
    (fresh, consumed)
}
pub(crate) async fn sync(
    State(s): State<Arc<ServiceState>>,
    Session(id): Session<String>,
    Json(body): Json<Value>,
) -> Response {
    response(inner(s, id, body).await)
}
pub(super) async fn inner(s: Arc<ServiceState>, id: String, body: Value) -> Result<Value> {
    if !body.is_object()
        || body.get("force").is_some_and(|v| !v.is_boolean())
        || !body["limit"].is_null() && !body["limit"].is_i64()
    {
        return Err(error(422, "Invalid force or history limit"));
    }
    let force = body["force"] == true;
    let limit = body["limit"].as_i64().unwrap_or(0).clamp(0, 2000) as usize;
    let unavailable = || error(503, "History synchronization unavailable");
    let busy = || {
        error(
            409,
            "Wait for the active operation to finish before importing provider history",
        )
    };
    s.ownership.validate().map_err(|_| unavailable())?;
    let _slot = s.maintenance.serial.lock().await;
    let row = s
        .sessions
        .snapshot()
        .await?
        .records
        .get(&id)
        .cloned()
        .ok_or_else(|| error(404, "session not found"))?;
    if s.turn_control.is_active(&id)
        || row["_fork_initializing"] == true
        || row["_history_import_initializing"] == true
    {
        return Err(busy());
    }
    let Some(provider) = row["session_id"].as_str().filter(|v| valid(v)) else {
        return Ok(report(0, None, "No provider session ID set."));
    };
    let backend = row["backend"].as_str().ok_or_else(unavailable)?;
    if row["_native_import"] == 1 && (!force || matches!(backend, "cursor" | "gemini")) {
        return Ok(report(
            0,
            None,
            match backend {
                "cursor" => "Cursor initial history already imported.",
                "gemini" => {
                    "Gemini initial text history already imported; automatic reconciliation is not supported."
                }
                _ => "History already imported.",
            },
        ));
    }
    let cursor = row["_native_history_cursor"].clone();
    let previous = cursor["through"].as_u64().unwrap_or(0) as usize;
    let cwd = row["cwd"].as_str().map(str::to_owned);
    let b = backend.to_owned();
    let pid = provider.to_owned();
    let codex = s.codex_home.clone();
    let state_dir = s.state_directory.clone();
    let scan = tokio::task::spawn_blocking(move || {
        let home =
            env(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).or_else(std::env::home_dir)?;
        let guard = bulk::lock(&home).ok()?;
        let mut keys = Keys::new();
        ownership::extend(&mut keys, &home, &state_dir).ok()?;
        if keys.contains(&(b.clone(), pid.clone())) {
            return None;
        }
        let rows = match b.as_str() {
            "cursor" => optional::cursor(&home)?,
            "gemini" => optional::gemini(&home)?,
            "codex" | "claude" => native::scan(&home, codex),
            _ => vec![],
        };
        let candidate = rows
            .into_iter()
            .filter(|c| c.backend == b && c.id == pid && (c.cwd.is_none() || c.cwd == cwd))
            .max_by_key(|r| r.modified);
        let Some(c) = candidate else {
            return Some((guard, None));
        };
        let loaded = history::read(&c, cursor, limit)?;
        Some((guard, Some((c, loaded))))
    })
    .await
    .ok()
    .flatten()
    .ok_or_else(unavailable)?;
    let (guard, Some((c, loaded))) = scan else {
        return Ok(report(
            0,
            None,
            &format!("No local {backend} transcript found for {provider}."),
        ));
    };
    let gate = if let Some(receipts) = &s.turn_receipts {
        Some(receipts.lifecycle(&id).await?)
    } else {
        None
    };
    if s.events.closed()
        || s.turn_control.is_active(&id)
        || s.sessions.snapshot().await?.records.get(&id) != Some(&row)
    {
        return Err(busy());
    }
    let native = native_turn_events::enabled(&s, &row);
    let events = if native {
        let view = native_turn_events::snapshot_under_gate(&s, &id, 0)
            .await
            .ok_or_else(unavailable)?;
        let queue = turn_queue::fold(&view.events)?;
        if queue.busy || !queue.pending.is_empty() {
            return Err(busy());
        }
        view.events
    } else {
        Store::open(&s.state_directory)?.read(&row)?
    };
    if events.iter().any(|v| v["type"] == "history_imported") {
        let msg = match backend {
            "cursor" => Some("Cursor initial history already imported."),
            "gemini" => Some(
                "Gemini initial text history already imported; automatic reconciliation is not supported.",
            ),
            _ if !force => Some("History already imported."),
            _ => None,
        };
        if let Some(msg) = msg {
            return Ok(report(0, None, msg));
        }
    }
    let through = events.len();
    let after = if loaded.continued { previous } else { 0 };
    let recent = events.get(after..).ok_or_else(unavailable)?;
    let (fresh, consumed) = if loaded.continued {
        reconcile(&events, after, loaded.rows)
    } else {
        let Some(skip) = unseen(recent, &loaded.rows) else {
            return Ok(report(
                0,
                Some(&c.path),
                "No common history anchor. Timeline left unchanged.",
            ));
        };
        let fresh = loaded.rows.into_iter().skip(skip).collect::<Vec<_>>();
        (fresh, through)
    };
    let n = fresh.len();
    let now = session_creation::timestamp()?;
    let journal = if n > 0 {
        history::journal(&c, &id, &now, through, fresh)
    } else {
        vec![]
    };
    if through + journal.len() > 10000 {
        return Err(error(413, "Imported history exceeds the timeline limit"));
    }
    let mut checkpoint = loaded.checkpoint;
    checkpoint["through"] = json!(if consumed == through {
        through + journal.len()
    } else {
        consumed
    });
    let mut result = if n == 0 {
        report(
            0,
            Some(&c.path),
            "Already up to date with the provider transcript.",
        )
    } else {
        report(
            n,
            Some(&c.path),
            &format!("Imported {n} rough messages from {backend} history."),
        )
    };
    if loaded.pending {
        result["pending"] = json!(true);
    }
    if n == 0 && row["_native_history_cursor"] == checkpoint {
        return Ok(result);
    }
    let mut mutation = Mutation::default();
    mutation
        .set
        .insert("_native_history_cursor".into(), checkpoint);
    if let Some(tip) = journal.last() {
        mutation.set.insert("_native_import".into(), json!(1));
        mutation.set.insert("updated_at".into(), json!(now));
        for (field, key) in [
            ("latest_event_seq", "seq"),
            ("latest_event_type", "type"),
            ("latest_event_at", "ts"),
        ] {
            mutation.set.insert(field.into(), tip[key].clone());
        }
    }
    s.ownership.validate().map_err(|_| unavailable())?;
    let directory = s.state_directory.clone();
    let hub = s.events.clone();
    let outgoing = journal
        .iter()
        .map(session_facts::public_event)
        .collect::<Option<Vec<_>>>()
        .ok_or_else(unavailable)?;
    let receipt = s
        .sessions
        .committed_workflow(Box::new(move |snapshot| {
            Box::pin(async move {
                if snapshot.records.get(&id) != Some(&row) {
                    return Err(error(409, "Chat changed during history import"));
                }
                let store = Store::open(&directory)?;
                store.recover(&snapshot)?;
                let mut next = row.as_ref().clone();
                mutation.apply(&mut next)?;
                if !journal.is_empty() {
                    if native {
                        store.prepare_native_import(&snapshot, &next, &journal, &events)?
                    } else {
                        store.prepare(&snapshot, &next, &journal)?
                    }
                }
                Ok(CommittedStep::Commit {
                    command: Command::Patch { id, mutation },
                    next: Box::new(move |snapshot| {
                        Box::pin(async move {
                            let _locks = (gate, guard);
                            store.recover(&snapshot)?;
                            for event in outgoing {
                                hub.publish(event)
                            }
                            Ok(CommittedStep::Done(result))
                        })
                    }),
                })
            })
        }))
        .await?;
    Ok(receipt.value)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn consume_live_echoes_once_and_keep_interleaved_external_turns() {
        let q = json!({"type":"turn_started","prompt":"same"});
        let a = json!({"type":"assistant_text","text":"local reply"});
        let other = json!({"type":"turn_started","prompt":"external"});
        let log = [q.clone(), a.clone()];
        let (first, through) = reconcile(&log, 0, vec![other.clone(), q.clone()]);
        assert_eq!(first, vec![other.clone()]);
        assert_eq!(through, 1);
        assert_eq!(
            reconcile(&log, through, vec![other.clone(), a.clone(), q.clone()]),
            (vec![other, q], 2)
        );
    }
    #[test]
    fn match_new_occurrences_and_refuse_disjoint_replacements() {
        let q = json!({"type":"turn_started","prompt":"same"});
        let a = json!({"type":"assistant_text","text":"reply"});
        let pair = [q.clone(), a.clone()];
        assert_eq!(
            unseen(&pair, &[q.clone(), a.clone(), q.clone(), a.clone()]),
            Some(2)
        );
        assert_eq!(
            unseen(&pair, &[a.clone(), q.clone(), a.clone(), q.clone()]),
            Some(3)
        );
        assert_eq!(
            unseen(
                &pair,
                &[json!({"type":"turn_started","prompt":"different"})]
            ),
            None
        );
    }
}
