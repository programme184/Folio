//! Prune only later imported copies. Checkpoints occupy old journal slots so
//! native readers, references, pins and subscriber cursors keep their numbers.
use super::*;
use crate::Mutation;
use std::collections::HashSet;

pub struct PrunePlan {
    pub summary: Value,
    pub publication: Option<(Mutation, Value)>,
}

struct Rewrite {
    output: Vec<u8>,
    summary: Value,
}
fn message(row: &Value) -> Option<(bool, String)> {
    let (user, text) = match row["type"].as_str()? {
        "turn_started" if row["_agentsdock_imported_prompt_hidden"] != true => {
            (true, row["prompt"].as_str()?)
        }
        "assistant_text" => (false, row["text"].as_str()?),
        _ => return None,
    };
    Some((user, text.split_whitespace().collect::<Vec<_>>().join(" ")))
}
fn rewrite(raw: &[u8], dry: bool) -> Result<Rewrite> {
    let mut seen = HashSet::new();
    let mut keep = HashSet::new();
    let mut metadata = HashSet::new();
    let mut dropped = HashSet::new();
    let mut markers = vec![];
    let mut count = 0;
    for (i, line) in raw.split_inclusive(|b| *b == b'\n').enumerate() {
        let row: Value =
            serde_json::from_slice(line).map_err(|_| invalid("invalid prune source"))?;
        if row["type"] == "_event_sequence_checkpoint" || row["_pruned_boundary"] == true {
            continue;
        }
        count += 1;
        let imported = row["imported"] == true
            || row["run_id"]
                .as_str()
                .is_some_and(|s| s.starts_with("import_"));
        let key = message(&row);
        let is_message = key.is_some();
        let duplicate = key.is_some_and(|k| !seen.insert(k));
        if !imported {
            continue;
        }
        let Some(run) = row["run_id"].as_str() else {
            continue;
        };
        if duplicate {
            dropped.insert(i);
        } else if matches!(
            row["type"].as_str(),
            Some("history_imported" | "turn_finished")
        ) {
            markers.push((i, run.to_owned()));
        } else if is_message {
            keep.insert(run.to_owned());
        } else {
            metadata.insert(run.to_owned());
        }
    }
    let mut removed = HashSet::new();
    for (i, run) in markers {
        if !keep.contains(&run) {
            removed.insert(run);
            dropped.insert(i);
        }
    }
    let mut output = Vec::with_capacity(raw.len());
    for (i, line) in raw.split_inclusive(|b| *b == b'\n').enumerate() {
        if !dropped.contains(&i) {
            output.extend_from_slice(line);
            continue;
        }
        let row: Value =
            serde_json::from_slice(line).map_err(|_| invalid("invalid prune source"))?;
        let mut checkpoint = json!({"seq":row["seq"],"id":row["id"],"ts":row["ts"],"session_id":row["session_id"],"type":"_event_sequence_checkpoint"});
        // A run containing only commentary still needs private boundaries for
        // provenance checks, but neither marker is a visible timeline event.
        if matches!(
            row["type"].as_str(),
            Some("history_imported" | "turn_finished")
        ) && row["run_id"].as_str().is_some_and(|r| metadata.contains(r))
        {
            for k in [
                "run_id",
                "type",
                "backend",
                "imported",
                "provider_session_id",
                "result_text",
            ] {
                if let Some(v) = row.get(k) {
                    checkpoint[k] = v.clone()
                }
            }
            checkpoint["_pruned_boundary"] = json!(true);
        }
        serde_json::to_writer(&mut output, &checkpoint)
            .map_err(|_| invalid("invalid checkpoint"))?;
        output.push(b'\n');
    }
    let summary = json!({"ok":true,"dry_run":dry,"events_before":count,"removed_events":dropped.len(),
        "removed_runs":removed.len(),"bytes_before":raw.len(),"bytes_after":output.len()});
    Ok(Rewrite { output, summary })
}

fn notice(id: &str, seq: usize, event_id: &str, now: &str, n: usize) -> Value {
    json!({"session_id":id,"seq":seq,"id":event_id,"ts":now,"type":"history_imported","pruned":true,
 "message":format!("Removed {n} duplicate imported message(s) from this chat's history.")})
}
fn advance(row: &Value, event: &Value) -> Result<(Value, Mutation)> {
    let mut mutation = Mutation::default();
    for (field, key) in [
        ("latest_event_seq", "seq"),
        ("latest_event_type", "type"),
        ("latest_event_at", "ts"),
        ("updated_at", "ts"),
    ] {
        mutation.set.insert(field.into(), event[key].clone());
    }
    let mut next = row.clone();
    mutation.apply(&mut next)?;
    Ok((next, mutation))
}
fn append(output: &mut Vec<u8>, event: &Value) -> Result<()> {
    serde_json::to_writer(&mut *output, event).map_err(|_| invalid("invalid prune notice"))?;
    output.push(b'\n');
    if output.len() > JOURNAL_LIMIT {
        return Err(invalid("application journal limit exceeded"));
    }
    Ok(())
}
pub(super) fn validate(
    id: &str,
    before: &Value,
    after: &Value,
    prior: Option<&[u8]>,
    next: &[u8],
) -> Result<()> {
    let raw = prior.ok_or_else(|| invalid("missing prune journal"))?;
    let n = native_ids(id, raw)?.len();
    let mut planned = rewrite(raw, false)?;
    let removed = planned.summary["removed_events"].as_u64().unwrap_or(0) as usize;
    let last = next
        .strip_prefix(planned.output.as_slice())
        .ok_or_else(|| invalid("unrelated prune replacement"))?;
    let v: Value = serde_json::from_slice(last).map_err(|_| invalid("missing prune notice"))?;
    let event = notice(
        id,
        n + 1,
        v["id"]
            .as_str()
            .ok_or_else(|| invalid("missing notice id"))?,
        v["ts"]
            .as_str()
            .ok_or_else(|| invalid("missing notice time"))?,
        removed,
    );
    append(&mut planned.output, &event)?;
    if removed == 0 || planned.output != next || advance(before, &event)?.0 != *after {
        return Err(invalid("invalid prune transaction"));
    }
    Ok(())
}

impl Store {
    pub fn prepare_prune(
        &self,
        row: &Value,
        seen: &[Value],
        dry: bool,
        event_id: &str,
        now: &str,
    ) -> Result<PrunePlan> {
        let id = row["id"]
            .as_str()
            .ok_or_else(|| invalid("missing chat id"))?;
        let raw = self.bytes(id)?.unwrap_or_default();
        if !raw.is_empty()
            && native_ids(id, &raw)?
                .iter()
                .map(String::as_str)
                .ne(seen.iter().map(|r| r["id"].as_str().unwrap_or("")))
        {
            return Err(invalid("journal changed during prune"));
        }
        let Rewrite {
            mut output,
            summary,
        } = rewrite(&raw, dry)?;
        let removed = summary["removed_events"].as_u64().unwrap_or(0) as usize;
        if dry || removed == 0 {
            return Ok(PrunePlan {
                summary,
                publication: None,
            });
        }
        let event = notice(id, seen.len() + 1, event_id, now, removed);
        append(&mut output, &event)?;
        let (after, mutation) = advance(row, &event)?;
        if row["_native_text_send"] != 1 {
            validate_tip(&after, &decode(id, Some(&output))?)?
        }
        self.publish_intent(id, row, &after, Some(&raw), &output, 3)?;
        Ok(PrunePlan {
            summary,
            publication: Some((mutation, event)),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_normalized_role_and_import_only() {
        let rows = [
            json!({"type":"turn_started","prompt":"hello  world"}),
            json!({"type":"history_imported","run_id":"import_a"}),
            json!({"type":"turn_started","prompt":"hello\nworld","run_id":"import_a"}),
            json!({"type":"turn_finished","run_id":"import_a"}),
            json!({"type":"assistant_text","text":"hello world","run_id":"import_b"}),
            json!({"type":"turn_started","prompt":"hello world"}),
            json!({"type":"turn_started","prompt":"hello world","run_id":"import_b","_agentsdock_imported_prompt_hidden":true}),
        ];
        let data = rows.iter().map(|v| format!("{v}\n")).collect::<String>();
        let plan = rewrite(data.as_bytes(), true).unwrap();
        assert_eq!(plan.summary["removed_events"], 3);
        assert_eq!(plan.summary["removed_runs"], 1);
        assert_eq!(
            rewrite(&plan.output, false).unwrap().summary["removed_events"],
            0
        );
    }
}
