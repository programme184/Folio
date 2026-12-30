//! Private application intent spans settings and session-registry commits.
//! Raw before/after images never leave this opaque, non-Debug capability.
use super::{
    store::LIMIT as RECORD_LIMIT,
    transaction::{Intent, LIMIT},
    *,
};
use crate::codex::persistence::{Binding, binding_name};
use agentsdock_storage::private_directory::Directory;
use serde_json::{Value, json};

pub(crate) const NAME: &str = "provider-change-transaction.json";

pub struct PendingChange {
    bytes: Vec<u8>,
    intent: Intent,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeState {
    Prepared,
    Committed,
}

fn object(bytes: Option<&[u8]>) -> Result<Value> {
    bytes
        .map(|bytes| {
            let value = agentsdock_contracts::json::parse(
                std::str::from_utf8(bytes).map_err(|_| unavailable())?,
            )
            .map_err(|_| unavailable())?;
            value.is_object().then_some(value).ok_or_else(unavailable)
        })
        .transpose()
        .map(|v| v.unwrap_or_else(|| json!({})))
}

impl PendingChange {
    fn decode(bytes: Vec<u8>) -> Result<Self> {
        let intent = Intent::decode(&bytes)?;
        if intent.committed || intent.action == "retain" || intent.before == intent.after {
            return Err(unavailable());
        }
        Ok(Self { bytes, intent })
    }
    pub fn previous(&self) -> Result<Option<Selection>> {
        let metadata = object(self.intent.before.as_deref())?;
        let Some(id) = metadata["credential_id"].as_str() else {
            return Ok(None);
        };
        self.intent
            .changes
            .iter()
            .find(|change| {
                change.name == format!("credential-{id}.json") && change.before.is_some()
            })
            .map(|change| Selection::decode(&metadata, &object(Some(&change.after))?, id.into()))
            .transpose()
    }
    pub fn current(&self) -> Result<Option<Selection>> {
        if self.intent.action == "reset" {
            return Ok(None);
        }
        let metadata = object(self.intent.after.as_deref())?;
        let id = metadata["credential_id"].as_str().ok_or_else(unavailable)?;
        let change = self
            .intent
            .changes
            .iter()
            .find(|change| {
                change.name == format!("credential-{id}.json") && change.before.is_none()
            })
            .ok_or_else(unavailable)?;
        Selection::decode(&metadata, &object(Some(&change.after))?, id.into()).map(Some)
    }
    fn state(&self, root: &Directory) -> Result<ChangeState> {
        let actual = root.read("settings.json", RECORD_LIMIT)?;
        if actual == self.intent.before {
            Ok(ChangeState::Prepared)
        } else if actual == self.intent.after {
            // A completed core transaction published every retained/new record.
            // A foreign credential edit must not be acknowledged as our change.
            for change in &self.intent.changes {
                if root.read(&change.name, RECORD_LIMIT)?.as_ref() != Some(&change.after) {
                    return Err(unavailable());
                }
            }
            Ok(ChangeState::Committed)
        } else {
            Err(unavailable())
        }
    }
}

impl Store {
    /// Publish the owned application intent before any session pin. A crash
    /// before settings publication can abandon it; afterward pending selections
    /// must be committed before acknowledgement/removal. Raw store writes fence
    /// on this marker and cannot supersede an unfinished application change.
    pub fn begin_change(
        &self,
        input: Option<NewSelection>,
        verified: bool,
    ) -> Result<PendingChange> {
        self.prepare_change(move |_| Ok((input, verified)))
    }
    /// Derive the replacement from the verified record within the same writer
    /// that publishes the intent. A concurrent reset must win or fail cleanly.
    pub fn begin_model_change(&self, expected: &str, model: Option<&str>) -> Result<PendingChange> {
        self.prepare_change(|root| {
            let stale = || Error {
                status: 409,
                message: "Endpoint settings changed. Refresh and try again.",
            };
            let current = store::selection(root, None)?
                .filter(|v| v.credential_id() == expected)
                .ok_or_else(stale)?;
            let metadata = store::read(root, "settings.json")?.ok_or_else(stale)?;
            if metadata["credential_id"] != expected || metadata["connection_verified"] != true {
                return Err(Error {
                    status: 409,
                    message: "Check this API connection first.",
                });
            }
            let mut input = current.request_selection();
            input.set_model(model)?;
            Ok((Some(input), true))
        })
    }
    fn prepare_change(
        &self,
        select: impl FnOnce(&Directory) -> Result<(Option<NewSelection>, bool)>,
    ) -> Result<PendingChange> {
        self.ledger.provider_settings(|admin, root, _, guard| {
            let (input, verified) = select(root)?;
            let intent = match input {
                Some(input) => writing::save_plan(root, input, verified)?,
                None => writing::reset_plan(root)?,
            };
            let change = PendingChange::decode(intent.encode()?)?;
            let _ = change.previous()?;
            let _ = change.current()?;
            guard()?;
            admin.write(NAME, &change.bytes, None, LIMIT)?;
            Ok(change)
        })
    }
    pub fn pending_change(&self) -> Result<Option<PendingChange>> {
        self.ledger.provider_change_read(|admin, _| {
            admin
                .read(NAME, LIMIT)?
                .map(PendingChange::decode)
                .transpose()
        })
    }
    pub fn change_state(&self, change: &PendingChange) -> Result<ChangeState> {
        self.ledger.provider_change_read(|admin, root| {
            if admin.read(NAME, LIMIT)?.as_deref() != Some(&change.bytes) {
                return Err(unavailable());
            }
            change.state(root)
        })
    }
    pub fn commit_change(&self, change: &PendingChange) -> Result<()> {
        self.ledger
            .provider_change(Some(&change.bytes), |admin, root, hook, guard| match change
                .state(root)?
            {
                ChangeState::Committed => Ok(()),
                ChangeState::Prepared => {
                    transaction::run(admin, root, Intent::decode(&change.bytes)?, hook, guard)?;
                    Ok(())
                }
            })
    }
    /// Pin one legacy root while the application holds its committed registry
    /// barrier. Preserve unknown binding fields and reject foreign ownership.
    pub fn pin_change_thread(&self, change: &PendingChange, thread: &str) -> Result<()> {
        if thread.is_empty()
            || thread.len() > 512
            || thread.trim() != thread
            || thread.chars().any(char::is_control)
        {
            return Err(unavailable());
        }
        self.ledger
            .provider_change(Some(&change.bytes), |_, root, _, guard| {
                if change.state(root)? != ChangeState::Prepared || self.ledger.is_pending(thread) {
                    return Err(unavailable());
                }
                let selected = change.previous()?.ok_or_else(unavailable)?;
                let name = binding_name(thread);
                let before = root.read(&name, RECORD_LIMIT)?;
                let mut record = object(before.as_deref())?;
                if before.is_some() {
                    Binding::parse(&record)?;
                    if (record["binding"] != selected.fingerprint()
                        && selected
                            .legacy_fingerprint()
                            .is_none_or(|fp| record["binding"] != fp))
                        || (store::truth(&record["credential_id"])
                            && record["credential_id"] != selected.credential_id())
                    {
                        return Err(disconnected());
                    }
                }
                record["binding"] = json!(selected.fingerprint());
                record["credential_id"] = json!(selected.credential_id());
                let bytes = serde_json::to_vec(&record).map_err(|_| unavailable())?;
                guard()?;
                if before.as_ref() != Some(&bytes) {
                    root.write(&name, &bytes, before.as_deref(), RECORD_LIMIT)?;
                } else {
                    root.sync()?;
                }
                Ok(())
            })
    }
    pub fn finish_change(&self, change: &PendingChange) -> Result<()> {
        self.clear_change(change, ChangeState::Committed)
    }
    pub fn abandon_change(&self, change: &PendingChange) -> Result<()> {
        self.clear_change(change, ChangeState::Prepared)
    }
    fn clear_change(&self, change: &PendingChange, expected: ChangeState) -> Result<()> {
        self.ledger
            .provider_change(Some(&change.bytes), |admin, root, _, guard| {
                if change.state(root)? != expected {
                    return Err(unavailable());
                }
                guard()?;
                admin.remove(NAME, Some(&change.bytes), LIMIT)?;
                Ok(())
            })
    }
}
