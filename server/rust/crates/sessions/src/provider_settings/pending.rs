use super::{RUNTIME_FIELDS, Selection, runtime_selection};
use crate::Mutation;
use serde_json::{Value, json};

/// Project only the six managed fields. A pending dictionary overlays the
/// active owner, even when empty; other legacy shapes are ignored. Private
/// prompts/history and unrelated row data never need copying for this plan.
pub fn requested(row: &Value) -> Value {
    let pending = row["_codex_provider_pending"].as_object();
    Value::Object(
        RUNTIME_FIELDS
            .into_iter()
            .map(|key| {
                (
                    key.into(),
                    pending
                        .and_then(|pending| pending.get(key))
                        .unwrap_or(&row[key])
                        .clone(),
                )
            })
            .collect(),
    )
}

pub fn stage(
    row: &Value,
    previous: Option<&Selection>,
    current: Option<&Selection>,
) -> Option<Mutation> {
    let mut desired = requested(row);
    if desired["codex_provider"] != "custom" {
        return None;
    }
    desired["codex_provider_revision"] = json!(current.map(|v| &v.credential_id));
    desired["codex_provider_binding"] = json!(current.map(|v| &v.binding));
    desired["_codex_provider_removed"] = json!(current.is_none());
    if let (Some(previous), Some(current)) = (previous, current)
        && previous.base_url != current.base_url
    {
        if let Some(model) = current.model.as_ref().filter(|v| !v.is_empty()) {
            desired["model"] = json!(model);
        }
        desired["effort"] = Value::Null;
    }
    let mut mutation = Mutation::default();
    mutation.set.insert(
        "_codex_provider_pending".into(),
        runtime_selection(&desired),
    );
    Some(mutation)
}
