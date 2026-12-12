//! Commands operate only on prepared domain data. Provider runtime validation,
//! external-ledger retirement and filesystem deletion are application
//! transactions. Delete commits registry pair authority; raw row primitives
//! do not imply a complete application lifecycle.
use super::Records;
use crate::{Mutation, identity, ordering, read_state, title};
use serde_json::{Value, json};
use std::sync::Arc;

pub enum Command {
    RestoreCodexWriters {
        id: String,
        anchor: Value,
        expected: Value,
        next: Value,
    },
    FinishCodexHandoff {
        id: String,
        checkpoint: Value,
    },
    PinCodexProvider {
        previous: crate::provider_settings::Selection,
        default_backend: String,
    },
    StageCodexProvider {
        previous: Option<crate::provider_settings::Selection>,
        current: Option<crate::provider_settings::Selection>,
    },
    Delete {
        id: String,
        input: Box<crate::deletion::pairs::Request>,
    },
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
    pub(super) fn retirement_ids(&self) -> Vec<String> {
        match self {
            Self::Delete { id, .. } => vec![id.clone()],
            Self::Batch(commands) => commands.iter().flat_map(Self::retirement_ids).collect(),
            _ => vec![],
        }
    }
    pub(super) fn check_reserved(
        &self,
        ids: &std::collections::BTreeSet<String>,
    ) -> crate::Result<()> {
        let blocked = match self {
            Self::Create(input) => ids.contains(&input.id),
            Self::InsertPrepared(row) => row["id"].as_str().is_some_and(|id| ids.contains(id)),
            Self::Batch(commands) => {
                for command in commands {
                    command.check_reserved(ids)?;
                }
                false
            }
            _ => false,
        };
        if blocked {
            Err(crate::Error::Rule(
                409,
                "session identity is reserved by pending cleanup",
            ))
        } else {
            Ok(())
        }
    }
    pub(super) fn requires_revision(&self) -> bool {
        match self {
            Self::Delete { .. } => true,
            Self::Batch(commands) => commands.iter().any(Self::requires_revision),
            _ => false,
        }
    }
    pub(super) fn requires_transaction(&self) -> bool {
        match self {
            Self::Delete { .. }
            | Self::RestartProjection { .. }
            | Self::Create(_)
            | Self::Settings { .. }
            | Self::PinCodexProvider { .. }
            | Self::StageCodexProvider { .. }
            | Self::FinishCodexHandoff { .. }
            | Self::RestoreCodexWriters { .. }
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
                            "codex_provider_revision",
                            "codex_provider_binding",
                            "_codex_provider_pending",
                            "_codex_provider_removed",
                            "provider_connection",
                            "codex_permission_profile",
                            "system_prompt",
                            "subagent_limit",
                            "provider_cross_chat_routes",
                            "_revoked_provider_cross_chat_route_ids",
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
            Self::PinCodexProvider {
                previous,
                default_backend,
            } => {
                let mut pins = Vec::new();
                for (id, record) in records.iter_mut() {
                    if let Some(pin) =
                        crate::provider_settings::pin(record, Some(&previous), &default_backend)
                    {
                        pin.mutation.apply(Arc::make_mut(record))?;
                        pins.push(json!({"id":id,"thread":pin.thread}));
                    }
                }
                Ok(json!(pins))
            }
            Self::RestoreCodexWriters {
                id,
                anchor,
                expected,
                next,
            } => {
                let row = records.get_mut(&id).ok_or(crate::Error::Rule(
                    409,
                    "native writer restoration session disappeared",
                ))?;
                crate::provider_settings::restoration_change(row, &anchor, &expected, &next)?
                    .apply(Arc::make_mut(row))?;
                Ok(json!(true))
            }
            Self::FinishCodexHandoff { id, checkpoint } => {
                let plan = crate::provider_settings::HandoffPlan::decode(&checkpoint)?;
                if plan.id() != id {
                    return Err(crate::Error::Rule(409, "provider handoff identity changed"));
                }
                let row = records.get_mut(&id).ok_or(crate::Error::Rule(
                    409,
                    "provider handoff session disappeared",
                ))?;
                Ok(json!(plan.apply(Arc::make_mut(row))?))
            }
            Self::StageCodexProvider { previous, current } => {
                let mut changed = Vec::new();
                for (id, record) in records.iter_mut() {
                    if let Some(patch) =
                        crate::provider_settings::stage(record, previous.as_ref(), current.as_ref())
                    {
                        patch.apply(Arc::make_mut(record))?;
                        changed.push(id.clone());
                    }
                }
                Ok(json!(changed))
            }
            Self::Delete { id, input } => {
                let Some(record) = records.get(&id) else {
                    return Ok(json!({"deleted":false,"cleanup":false}));
                };
                let cleanup = crate::scalar::truth(record);
                let deleted_routes =
                    crate::deletion::routes::normalize(&record["provider_cross_chat_routes"]);
                let mut peers = serde_json::Map::new();
                for route in &deleted_routes {
                    if let Some(peer_id) = route["target_session_id"].as_str()
                        && let Some(peer) = records.get(peer_id)
                    {
                        peers.insert(peer_id.into(),json!({"routes":crate::deletion::routes::normalize(&peer["provider_cross_chat_routes"]),
                            "revoked":peer.get("_revoked_provider_cross_chat_route_ids").cloned().unwrap_or_else(||json!([]))}));
                    }
                }
                let mut peers = Value::Object(peers);
                let members = crate::deletion::pairs::discover(&deleted_routes, &id, &peers)?;
                for member in &members {
                    let peer_id = member["peer_id"].as_str().expect("discovered peer");
                    let observation = input
                        .audits
                        .get(peer_id)
                        .ok_or(crate::Error::Invalid("Missing delete audit observation"))?;
                    if observation.stored != records[peer_id]["provider_cross_chat_route_audit"] {
                        return Err(crate::Error::Rule(409, "delete audit observation changed"));
                    }
                    peers[peer_id]["audit"] = Value::Array(observation.normalized.clone());
                }
                let changes = crate::deletion::pairs::plan(
                    &members,
                    &peers,
                    &input.audit_ids,
                    &input.now,
                    input.audit_limit,
                )?;
                batch(records, changes)?;
                records.shift_remove(&id);
                Ok(json!({"deleted":true,"cleanup":cleanup}))
            }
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
