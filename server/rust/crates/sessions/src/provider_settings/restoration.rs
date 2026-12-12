//! Durable writer restoration markers and versioned tree replay, never admission.
use crate::{Error, Mutation, Result, references};
use serde_json::{Value, json};
pub const TREE_FIELD: &str = "_codex_provider_restore_tree";
pub const RESTORE_FIELD: &str = "_codex_provider_unarchive_pending";
pub fn restoration_ids(row: &Value) -> Result<Vec<String>> {
    let Some(value) = row
        .get(RESTORE_FIELD)
        .filter(|value| !value.is_null() && *value != false)
    else {
        return Ok(vec![]);
    };
    let values = value.as_array().ok_or(Error::Rule(
        503,
        "Native writer restoration metadata is invalid.",
    ))?;
    let mut ids = Vec::new();
    for value in values {
        let id = value
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control))
            .ok_or(Error::Rule(
                503,
                "Native writer restoration metadata is invalid.",
            ))?;
        if !ids.iter().any(|current| current == id) {
            ids.push(id.to_owned());
        }
    }
    Ok(ids)
}
pub fn restoration_parent(row: &Value, default_backend: &str) -> Option<String> {
    references::codex_ids(row, default_backend)
        .into_iter()
        .next()
}
/// Anchor active/parked native identity. Pending user choices may change while
/// native I/O yields; they must not be overwritten by restoration bookkeeping.
pub fn restoration_anchor(row: &Value) -> Value {
    Value::Object(
        ["id", "backend", "session_id", "codex_thread_id"]
            .into_iter()
            .map(|key| {
                (
                    key.into(),
                    row.get(key)
                        .map(|value| json!([value]))
                        .unwrap_or(json!([])),
                )
            })
            .collect(),
    )
}
pub fn restoration_change(
    row: &Value,
    anchor: &Value,
    expected: &Value,
    next: &Value,
) -> Result<Mutation> {
    if restoration_anchor(row) != *anchor || restoration_image(row) != *expected {
        return Err(Error::Rule(
            409,
            "Native writer restoration ownership changed.",
        ));
    }
    let probe = json!({RESTORE_FIELD: next["restore"], TREE_FIELD: next["tree"]});
    let ids = restoration_ids(&probe)?;
    let tree = restoration_tree(&probe)?;
    let mut mutation = Mutation::default();
    if ids.is_empty() {
        mutation.remove.push(RESTORE_FIELD);
    } else {
        mutation.set.insert(RESTORE_FIELD.into(), json!(ids));
    }
    if tree.is_null() {
        mutation.remove.push(TREE_FIELD);
    } else {
        mutation.set.insert(TREE_FIELD.into(), tree);
    }
    Ok(mutation)
}
pub fn restoration_image(row: &Value) -> Value {
    json!({"restore":row.get(RESTORE_FIELD).unwrap_or(&Value::Null),"tree":row.get(TREE_FIELD).unwrap_or(&Value::Null)})
}
/// A whole-tree replay is required when the SDK unarchives recursively. Partial
/// acknowledgements cannot represent a previously archived negative selection.
pub fn restoration_tree(row: &Value) -> Result<Value> {
    let tree = &row[TREE_FIELD];
    if tree.is_null() {
        return Ok(Value::Null);
    }
    let bad = || Error::Rule(503, "Native writer tree restoration metadata is invalid.");
    let parent = tree["parent"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(bad)?;
    let steps = tree["steps"]
        .as_array()
        .filter(|s| !s.is_empty() && s.len() <= 10000)
        .ok_or_else(bad)?;
    if tree["version"] != 1 {
        return Err(bad());
    }
    let mut known = std::collections::BTreeSet::new();
    let mut restore = Vec::new();
    for (index, step) in steps.iter().enumerate() {
        let id = step["id"]
            .as_str()
            .filter(|s| !s.is_empty() && s.len() <= 512 && !s.chars().any(char::is_control))
            .ok_or_else(bad)?;
        let archived = step["archived"].as_bool().ok_or_else(bad)?;
        if index == 0 {
            if id != parent || archived || !step["parent"].is_null() {
                return Err(bad());
            }
        } else if !step["parent"].as_str().is_some_and(|p| known.contains(p)) {
            return Err(bad());
        }
        if !known.insert(id.to_owned()) {
            return Err(bad());
        }
        if !archived {
            restore.push(id.to_owned());
        }
    }
    if restoration_ids(row)? != restore {
        return Err(bad());
    }
    Ok(tree.clone())
}
