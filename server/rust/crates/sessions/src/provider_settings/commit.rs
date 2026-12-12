//! Managed before/after images for an already released native owner.
use crate::{Error, Result, references, scalar};
use serde_json::{Map, Value, json};
const CONTROL: &[&str] = &[
    "id",
    "backend",
    "session_id",
    "codex_thread_id",
    "codex_goal",
    "_codex_provider_unarchive_pending",
    "_codex_provider_pending",
    "_codex_provider_pending_reason",
    "_codex_provider_switched",
    "_codex_subagent_limit_applied",
    "updated_at",
];
pub struct HandoffPlan {
    checkpoint: Value,
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn existing_checkpoint_schema_recovers_and_new_tree_fences_replay() {
        let row = json!({"id":"chat","backend":"codex","session_id":"parent","model":"old","_codex_provider_pending":{"model":"next"}});
        let plan = HandoffPlan::prepare(&row, "codex", "2030-01-01T00:00:00Z")
            .unwrap()
            .unwrap();
        assert!(
            plan.checkpoint()["before"]
                .get(super::super::TREE_FIELD)
                .is_none()
        );
        let restored = HandoffPlan::decode(plan.checkpoint()).unwrap();
        assert_eq!(restored.state(&row).unwrap(), HandoffState::Before);
        let mut changed = row.clone();
        changed[super::super::TREE_FIELD] = json!({"version":1});
        assert!(restored.state(&changed).is_err());
        assert!(restored.apply(&mut changed).is_err());
        assert_eq!(changed["model"], "old");
        let mut injected = row;
        injected["_codex_provider_pending"][super::super::TREE_FIELD] = json!({"version":1});
        assert!(HandoffPlan::prepare(&injected, "codex", "2030-01-01T00:00:00Z").is_err());
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffState {
    Before,
    After,
}
fn bad() -> Error {
    Error::Rule(
        409,
        "The provider handoff state changed; recovery is required.",
    )
}
fn binding(row: &Value) -> Result<Value> {
    if row["codex_provider"] != "custom" || scalar::truth(&row["_codex_provider_removed"]) {
        return Ok(json!({"binding":null,"credential_id":null}));
    }
    if !row["codex_provider_binding"].is_string() {
        return Err(bad());
    }
    Ok(
        json!({"binding":row["codex_provider_binding"],"credential_id":row["codex_provider_revision"]}),
    )
}
fn image(row: &Value, keys: impl Iterator<Item = String>) -> Value {
    Value::Object(
        keys.map(|key| {
            let value = row
                .get(&key)
                .map(|value| json!([value]))
                .unwrap_or(json!([]));
            (key, value)
        })
        .collect(),
    )
}
impl HandoffPlan {
    pub fn prepare(row: &Value, default_backend: &str, now: &str) -> Result<Option<Self>> {
        if !["codex", "claude", "cursor", "opencode", "gemini"].contains(&default_backend)
            || now.is_empty()
            || now.len() > 128
            || !row["id"].is_string()
        {
            return Err(bad());
        }
        let Some(pending) = row["_codex_provider_pending"].as_object() else {
            return Ok(None);
        };
        if scalar::truth(&row["_codex_provider_unarchive_pending"])
            || !row["_codex_provider_restore_tree"].is_null()
        {
            return Err(bad());
        }
        let mut keys = std::collections::BTreeSet::new();
        keys.extend(
            CONTROL
                .iter()
                .chain(super::RUNTIME_FIELDS.iter())
                .map(|key| (*key).to_owned()),
        );
        keys.extend(pending.keys().cloned());
        let mut after = Value::Object(
            keys.iter()
                .filter_map(|key| row.get(key).map(|value| (key.clone(), value.clone())))
                .collect(),
        );
        let object = after.as_object_mut().ok_or_else(bad)?;
        object.extend(pending.clone());
        for key in [
            "_codex_provider_pending",
            "_codex_provider_pending_reason",
            "_codex_subagent_limit_applied",
        ] {
            object.remove(key);
        }
        object.insert("_codex_provider_switched".into(), json!(true));
        object.insert("updated_at".into(), json!(now));
        // Session/provider identities are not fields a pending runtime may
        // replace. Unknown ordinary fields retain the maintained overlay.
        for key in [
            "id",
            "backend",
            "session_id",
            "codex_thread_id",
            "codex_goal",
            "_codex_provider_unarchive_pending",
            "_codex_provider_restore_tree",
        ] {
            if after.get(key) != row.get(key) {
                return Err(bad());
            }
        }
        let before = image(row, keys.iter().cloned());
        let after_image = image(&after, keys.into_iter());
        let thread = references::codex_ids(row, default_backend)
            .into_iter()
            .next();
        Ok(Some(Self {
            checkpoint: json!({"version":1,"default_backend":default_backend,"now":now,"id":row["id"],"thread":thread,
            "before":before,"after":after_image,"from":binding(row)?,"to":binding(&after)?}),
        }))
    }
    pub fn decode(checkpoint: &Value) -> Result<Self> {
        let mut row = Map::new();
        for (key, values) in checkpoint["before"].as_object().ok_or_else(bad)? {
            match values.as_array().map(Vec::as_slice) {
                Some([]) => {}
                Some([value]) => {
                    row.insert(key.clone(), value.clone());
                }
                _ => return Err(bad()),
            }
        }
        let plan = Self::prepare(
            &Value::Object(row),
            checkpoint["default_backend"].as_str().ok_or_else(bad)?,
            checkpoint["now"].as_str().ok_or_else(bad)?,
        )?
        .ok_or_else(bad)?;
        if plan.checkpoint != *checkpoint {
            return Err(bad());
        }
        Ok(plan)
    }
    pub fn checkpoint(&self) -> &Value {
        &self.checkpoint
    }
    pub fn id(&self) -> &str {
        self.checkpoint["id"].as_str().expect("validated handoff")
    }
    pub fn thread(&self) -> Option<&str> {
        self.checkpoint["thread"].as_str()
    }
    pub fn from(&self) -> &Value {
        &self.checkpoint["from"]
    }
    pub fn to(&self) -> &Value {
        &self.checkpoint["to"]
    }
    pub fn state(&self, row: &Value) -> Result<HandoffState> {
        // Keep the existing checkpoint schema decodable after this service
        // upgrade, while fencing a newer writer tree at every replay step.
        if !row[super::TREE_FIELD].is_null() {
            return Err(bad());
        }
        let keys = self.checkpoint["before"]
            .as_object()
            .expect("validated handoff")
            .keys()
            .cloned();
        let actual = image(row, keys);
        if actual == self.checkpoint["after"] {
            Ok(HandoffState::After)
        } else if actual == self.checkpoint["before"] {
            Ok(HandoffState::Before)
        } else {
            Err(bad())
        }
    }
    pub fn apply(&self, row: &mut Value) -> Result<bool> {
        if self.state(row)? == HandoffState::After {
            return Ok(false);
        }
        let row = row.as_object_mut().ok_or_else(bad)?;
        for (key, values) in self.checkpoint["after"]
            .as_object()
            .expect("validated handoff")
        {
            if let Some(value) = values.as_array().and_then(|values| values.first()) {
                row.insert(key.clone(), value.clone());
            } else {
                row.remove(key);
            }
        }
        Ok(true)
    }
}
