use super::Selection;
use crate::{Mutation, references, scalar};
use serde_json::{Value, json};

pub struct Pin {
    pub mutation: Mutation,
    /// Legacy root preference: parked identity before an active Codex identity.
    pub thread: Option<String>,
}

pub fn pin(row: &Value, previous: Option<&Selection>, default_backend: &str) -> Option<Pin> {
    let previous = previous?;
    if row["codex_provider"] != "custom" || scalar::truth(&row["codex_provider_revision"]) {
        return None;
    }
    let mut mutation = Mutation::default();
    mutation.set.insert(
        "codex_provider_revision".into(),
        json!(previous.credential_id),
    );
    mutation
        .set
        .insert("codex_provider_binding".into(), json!(previous.binding));
    Some(Pin {
        mutation,
        thread: references::codex_ids(row, default_backend)
            .into_iter()
            .next(),
    })
}
