//! Key-free session transitions for a global Codex provider change.
//!
//! Credential retention and thread-binding effects belong to execution. Commit
//! pins before replacing the settings pointer; commit pending selections after
//! replacement. Neither transition releases an SDK or overwrites a live owner.
mod commit;
mod handoff;
mod restoration;
pub use commit::{HandoffPlan, HandoffState};
pub use restoration::{
    RESTORE_FIELD, TREE_FIELD, restoration_anchor, restoration_change, restoration_ids,
    restoration_image, restoration_parent, restoration_tree,
};
mod pending;
mod pin;

pub use handoff::{Activity, pending_reason};
pub use pending::{requested, stage};
pub use pin::{Pin, pin};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Validated public credential identity supplied by the credential store.
/// No URL/key discovery, validation or credential material belongs here.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    pub credential_id: String,
    pub binding: String,
    pub base_url: String,
    pub model: Option<String>,
}

pub const RUNTIME_FIELDS: [&str; 6] = [
    "codex_provider",
    "codex_provider_revision",
    "codex_provider_binding",
    "model",
    "effort",
    "_codex_provider_removed",
];

pub fn runtime_selection(row: &Value) -> Value {
    Value::Object(
        RUNTIME_FIELDS
            .into_iter()
            .map(|key| (key.into(), row[key].clone()))
            .collect::<Map<_, _>>(),
    )
}
