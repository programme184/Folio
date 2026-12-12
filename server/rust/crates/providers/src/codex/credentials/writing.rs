//! Prepared settings plans and private durable publication.
use super::store::{LIMIT, epoch, read, selection, truth};
use super::transaction::{Change, Intent, codec::thread_name};
use super::*;
use agentsdock_storage::private_directory::Directory;
use serde_json::{Value, json};
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteStage {
    Prepared,
    Record,
    Committed,
    Pointer,
    Retired,
}
fn encoded(value: &Value) -> Result<Vec<u8>> {
    let bytes = serde_json::to_vec(value).map_err(|_| unavailable())?;
    if bytes.len() > LIMIT {
        return Err(unavailable());
    }
    Ok(bytes)
}
fn retention(root: &Directory) -> Result<(Option<Selection>, Vec<Change>)> {
    // As in the maintained store, damaged optional old selection must not
    // prevent repairing settings with a fresh credential. No files have been
    // changed when this preflight branch fails.
    let Some(selected) = selection(root, None).ok().flatten() else {
        return Ok((None, vec![]));
    };
    let name = format!("credential-{}.json", selected.credential_id());
    let before = root.read(&name, LIMIT)?;
    let previous = read(root, &name)?.ok_or_else(unavailable)?;
    let fingerprint = selected.fingerprint();
    let legacy = selected.legacy_fingerprint();
    let mut retained = previous.clone();
    retained.as_object_mut().ok_or_else(unavailable)?.extend(
        selected
            .public()
            .as_object()
            .expect("public selection schema")
            .clone(),
    );
    let public = selected.public();
    for key in ["model", "legacy_model"] {
        if public.get(key).is_none() {
            retained
                .as_object_mut()
                .expect("credential object")
                .remove(key);
        }
    }
    retained["api_key"] = json!(selected.key);
    retained["binding"] = json!(fingerprint);
    retained["connection_epoch"] = json!(epoch(&previous, false)?);
    let mut changes = vec![Change {
        name,
        before,
        after: encoded(&retained)?,
    }];
    let mut budget = changes
        .iter()
        .map(|change| {
            2 * (change.before.as_ref().map_or(0, Vec::len) + change.after.len())
                + change.name.len()
                + 256
        })
        .sum::<usize>();
    for name in root.names(1_000_000)? {
        let Some(name) = name.to_str().filter(|name| thread_name(name)) else {
            continue;
        };
        let before = root.read(name, LIMIT)?;
        let Some(previous) = read(root, name)? else {
            continue;
        };
        if !truth(&previous["credential_id"])
            && (previous["binding"] == fingerprint
                || legacy
                    .as_ref()
                    .is_some_and(|fp| previous["binding"] == fp.as_str()))
        {
            let mut pinned = previous;
            pinned["binding"] = json!(fingerprint);
            pinned["credential_id"] = json!(selected.credential_id());
            let after = encoded(&pinned)?;
            budget = budget
                .checked_add(
                    2 * (before.as_ref().map_or(0, Vec::len) + after.len()) + name.len() + 256,
                )
                .ok_or_else(unavailable)?;
            if budget > super::transaction::LIMIT - 256 * 1024 {
                return Err(unavailable());
            }
            changes.push(Change {
                name: name.into(),
                before,
                after,
            });
            if changes.len() > super::transaction::MAX_CHANGES {
                return Err(unavailable());
            }
        }
    }
    Ok((Some(selected), changes))
}
fn nonce() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|_| unavailable())?;
    Ok(uuid::Builder::from_random_bytes(bytes)
        .into_uuid()
        .simple()
        .to_string())
}
impl Store {
    pub fn retain_current(&self) -> Result<Option<Selection>> {
        self.ledger.provider_settings(|admin, root, hook, guard| {
            let (selected, changes) = retention(root)?;
            if changes.is_empty() {
                return Ok(selected);
            }
            let before = root.read("settings.json", LIMIT)?;
            super::transaction::run(
                admin,
                root,
                Intent {
                    action: "retain".into(),
                    committed: false,
                    after: before.clone(),
                    before,
                    changes,
                },
                hook,
                guard,
            )?;
            Ok(selected)
        })
    }
    /// `verified` is a trusted successful probe observation, never a field
    /// accepted by NewSelection or a caller's unvalidated HTTP body.
    pub fn save(&self, input: NewSelection, verified: bool) -> Result<String> {
        self.ledger.provider_settings(|admin, root, hook, guard| {
            let (_, mut changes) = retention(root)?;
            let before = root.read("settings.json", LIMIT)?;
            let metadata = read(root, "settings.json")?.unwrap_or_else(|| json!({}));
            let epoch = epoch(&metadata, true)?;
            let mut identifier = None;
            for _ in 0..8 {
                let id = nonce()?;
                if metadata["credential_id"] != id
                    && root
                        .read(&format!("credential-{id}.json"), LIMIT)?
                        .is_none()
                {
                    identifier = Some(id);
                    break;
                }
            }
            let id = identifier.ok_or_else(unavailable)?;
            let mut record = input.record();
            let mut pointer = record.clone();
            pointer
                .as_object_mut()
                .expect("new selection schema")
                .remove("api_key");
            record["binding"] = json!(input.fingerprint());
            record["connection_epoch"] = json!(epoch);
            changes.push(Change {
                name: format!("credential-{id}.json"),
                before: None,
                after: encoded(&record)?,
            });
            pointer["credential_id"] = json!(id);
            pointer["connection_epoch"] = json!(epoch);
            if verified {
                pointer["connection_verified"] = json!(true);
            }
            super::transaction::run(
                admin,
                root,
                Intent {
                    action: "save".into(),
                    committed: false,
                    before,
                    after: Some(encoded(&pointer)?),
                    changes,
                },
                hook,
                guard,
            )?;
            Ok(id)
        })
    }
    pub fn reset(&self) -> Result<()> {
        self.ledger.provider_settings(|admin, root, hook, guard| {
            let (_, changes) = retention(root)?;
            let before = root.read("settings.json", LIMIT)?;
            let metadata = read(root, "settings.json")?.unwrap_or_else(|| json!({}));
            let next = epoch(&metadata, true)?
                .checked_add(1)
                .ok_or_else(unavailable)?;
            super::transaction::run(
                admin,
                root,
                Intent {
                    action: "reset".into(),
                    committed: false,
                    before,
                    after: Some(encoded(&json!({"connection_epoch":next}))?),
                    changes,
                },
                hook,
                guard,
            )?;
            Ok(())
        })
    }
}
