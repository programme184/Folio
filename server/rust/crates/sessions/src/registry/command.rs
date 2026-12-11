//! Commands operate only on prepared domain data. Provider runtime validation,
//! cross-chat authority retirement and filesystem deletion are application
//! transactions, not implied by inserting/removing a registry record.
use super::Records;
use crate::{Mutation, identity, ordering, read_state, title};
use serde_json::{Value, json};
use std::sync::Arc;

pub enum Command {
    RestartProjection {
        id: String,
        input: Box<crate::recovery::normalize::Request>,
    },
    Create(Box<crate::creation::Request>),
    Batch(Vec<Command>),
    Settings {
        id: String,
        input: Box<crate::update::Request>,
    },
    InsertPrepared(Value),
    RemoveRecord(String),
    Patch {
        id: String,
        mutation: Mutation,
    },
    MarkRead {
        id: String,
        requested: Option<Value>,
        now: String,
    },
    MarkUnread {
        id: String,
        now: String,
    },
    BackendStarted {
        id: String,
        backend: String,
        default_backend: String,
        now: String,
    },
    Reorder {
        id: String,
        direction: Option<String>,
        target: Option<String>,
        placement: Option<String>,
        folder: Option<String>,
        now: String,
    },
    RepairOrder,
    AdoptTitle {
        id: String,
        request: Value,
        default_backend: String,
        auto_titles_enabled: bool,
        shutting_down: bool,
        deleting: bool,
        now: String,
    },
}
impl Command {
    pub(super) fn requires_transaction(&self) -> bool {
        match self {
            Self::RestartProjection { .. }
            | Self::Create(_)
            | Self::Settings { .. }
            | Self::Batch(_) => true,
            Self::Patch { mutation, .. } => mutation
                .set
                .keys()
                .map(String::as_str)
                .chain(mutation.remove.iter().copied())
                .any(|key| {
                    crate::policy::FIELDS.contains(&key)
                        || [
                            "backend",
                            "backend_locked",
                            "session_id",
                            "claude_session_id",
                            "codex_thread_id",
                            "cursor_session_id",
                            "opencode_session_id",
                            "gemini_session_id",
                            "codex_provider",
                            "provider_connection",
                            "codex_permission_profile",
                            "system_prompt",
                            "subagent_limit",
                        ]
                        .contains(&key)
                }),
            _ => false,
        }
    }
    // Validate every fallible condition before changing logical record data.
    // This permits in-place commands when no reader/write snapshot is held.
    pub(super) fn apply(self, records: &mut Records) -> crate::Result<Value> {
        match self {
            Self::RestartProjection { id, input } => {
                let plan = input.plan()?;
                let changed = plan.apply(row(records, &id)?)?;
                Ok(
                    json!({"changed":changed,"index":plan.index,"dropped_effort":plan.dropped_effort}),
                )
            }
            Self::Create(input) => {
                if records.contains_key(&input.id) {
                    return Err(crate::Error::Rule(409, "session already exists"));
                }
                let record = input.prepare(&order_metadata(records))?;
                records.insert(input.id.clone(), Arc::new(record.clone()));
                Ok(record)
            }
            Self::Batch(commands) => {
                // Batches are admitted only into isolated staged transactions.
                let values = commands
                    .into_iter()
                    .map(|command| command.apply(records))
                    .collect::<crate::Result<Vec<_>>>()?;
                Ok(Value::Array(values))
            }
            Self::Settings { id, input } => {
                let peers = order_metadata(records);
                let current = records
                    .get(&id)
                    .ok_or(crate::Error::Rule(404, "session not found"))?;
                let plan = crate::update::plan(
                    current,
                    &input.patch,
                    &input.runtime,
                    &peers,
                    &crate::update::Context {
                        default_backend: &input.default_backend,
                        defaults: &input.defaults,
                        max_prompt_chars: input.max_prompt_chars,
                        subagent_control: &input.subagent_control,
                        now: &input.now,
                    },
                )?;
                plan.apply(row(records, &id)?)?;
                Ok(plan.wire())
            }
            Self::InsertPrepared(record) => {
                let id = record
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|id| !id.is_empty())
                    .ok_or(crate::Error::Invalid("Session must have an id"))?
                    .to_owned();
                if records.contains_key(&id) {
                    return Err(crate::Error::Rule(409, "session already exists"));
                }
                records.insert(id.clone(), Arc::new(record));
                Ok(json!(id))
            }
            Self::RemoveRecord(id) => Ok(Value::Bool(records.shift_remove(&id).is_some())),
            Self::Patch { id, mutation } => {
                // Identity cannot change under a map key, including through an
                // internal prepared patch. Deletion has its own command.
                if mutation.remove.contains(&"id")
                    || mutation.set.get("id").is_some_and(|v| v != &id)
                {
                    return Err(crate::Error::Invalid("Session identity cannot change"));
                }
                let row = row(records, &id)?;
                mutation.apply(row)?;
                Ok(json!(id))
            }
            Self::MarkRead { id, requested, now } => {
                let row = row(records, &id)?;
                read_state::mark_read(row, requested.as_ref(), &now)?.apply(row)?;
                Ok(json!(id))
            }
            Self::MarkUnread { id, now } => {
                let row = row(records, &id)?;
                read_state::mark_unread(row, &now)?.apply(row)?;
                Ok(json!(id))
            }
            Self::BackendStarted {
                id,
                backend,
                default_backend,
                now,
            } => {
                let row = row(records, &id)?;
                identity::mark_backend_started(row, &backend, &default_backend, &now)?
                    .apply(row)?;
                Ok(json!(id))
            }
            Self::Reorder {
                id,
                direction,
                target,
                placement,
                folder,
                now,
            } => {
                let rows = order_metadata(records);
                let patches = ordering::reorder(
                    &rows,
                    ordering::Reorder {
                        sid: &id,
                        direction: direction.as_deref(),
                        target: target.as_deref(),
                        placement: placement.as_deref(),
                        target_folder: folder.as_deref(),
                        now: &now,
                    },
                )?;
                batch(records, patches)?;
                Ok(Value::Array(
                    ordering::sorted(records.values().map(Arc::as_ref))
                        .into_iter()
                        .map(|row| row["id"].clone())
                        .collect(),
                ))
            }
            Self::RepairOrder => {
                let rows = order_metadata(records);
                batch(records, ordering::missing_orders(&rows))?;
                Ok(Value::Null)
            }
            Self::AdoptTitle {
                id,
                request,
                default_backend,
                auto_titles_enabled,
                shutting_down,
                deleting,
                now,
            } => {
                let row = row(records, &id)?;
                match title::adopt(
                    row,
                    &request,
                    &title::Context {
                        default_backend: &default_backend,
                        auto_titles_enabled,
                        shutting_down,
                        deleting,
                        now: &now,
                    },
                ) {
                    Some(patch) => {
                        patch.apply(row)?;
                        Ok(Value::Bool(true))
                    }
                    None => Ok(Value::Bool(false)),
                }
            }
        }
    }
}
fn row<'a>(records: &'a mut Records, id: &str) -> crate::Result<&'a mut Value> {
    records
        .get_mut(id)
        .filter(|v| v.is_object() && v.as_object().is_some_and(|v| !v.is_empty()))
        .map(Arc::make_mut)
        .ok_or(crate::Error::Rule(404, "session not found"))
}
fn order_metadata(records: &Records) -> Vec<Value> {
    records
        .values()
        .map(|row| {
            let mut metadata = serde_json::Map::new();
            for key in [
                "id",
                "folder",
                "pinned",
                "archived",
                "sort_order",
                "created_at",
                "updated_at",
            ] {
                if let Some(value) = row.get(key) {
                    metadata.insert(key.into(), value.clone());
                }
            }
            Value::Object(metadata)
        })
        .collect()
}

fn batch(
    records: &mut Records,
    patches: std::collections::BTreeMap<String, Mutation>,
) -> crate::Result<()> {
    for id in patches.keys() {
        if !records
            .get(id)
            .is_some_and(|v| v.as_object().is_some_and(|v| !v.is_empty()))
        {
            return Err(crate::Error::Rule(404, "session not found"));
        }
    }
    for (id, patch) in patches {
        // All targets were validated before the first logical mutation.
        patch
            .apply(row(records, &id).expect("validated batch target"))
            .expect("validated object mutation");
    }
    Ok(())
}
