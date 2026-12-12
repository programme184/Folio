//! Recoverable thread-binding publication after an application-owned release.
mod codec;
mod effects;
use super::*;
use crate::codex::persistence::{Binding, binding_name};
use agentsdock_storage::private_directory::Directory;
use serde_json::{Value, json};
pub(crate) const NAME: &str = "provider-handoff-transaction.json";
const LIMIT: usize = 16 * 1024 * 1024;
/// Private before images and credential snapshots must never become Debug or
/// a user receipt. Application checkpoint semantics belong to execution.
pub struct PendingHandoff {
    bytes: Vec<u8>,
    committed: bool,
    thread: Option<String>,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
    checkpoint: Value,
    settings: Option<Vec<u8>>,
    credential: Option<(String, Vec<u8>)>,
    authority: Binding,
}
impl PendingHandoff {
    pub fn checkpoint(&self) -> &Value {
        &self.checkpoint
    }
    pub fn committed(&self) -> bool {
        self.committed
    }
    pub fn thread(&self) -> Option<&str> {
        self.thread.as_deref()
    }
    pub fn authority(&self) -> &Binding {
        &self.authority
    }
}
impl Store {
    pub fn validate_handoff(&self, intent: &PendingHandoff) -> Result<()> {
        self.ledger.provider_handoff(|admin, root, _| {
            effects::exact(admin, intent)?;
            effects::context(root, intent)?;
            if intent.committed {
                if let Some(thread) = &intent.thread {
                    let actual = root.read(&binding_name(thread), super::store::LIMIT)?;
                    if actual != intent.before && actual != intent.after {
                        return Err(unavailable());
                    }
                }
            } else {
                effects::before(root, intent)?;
            }
            Ok(())
        })
    }
    pub fn pending_handoff(&self) -> Result<Option<PendingHandoff>> {
        self.ledger.provider_handoff(|admin, _, guard| {
            guard()?;
            let value = admin
                .read(NAME, LIMIT)?
                .map(PendingHandoff::decode)
                .transpose()?;
            if value.is_none() {
                admin.sync()?;
            }
            Ok(value)
        })
    }
    /// Internal application port, not proof of SDK idleness or a public patch
    /// endpoint. The caller owns the chat lifecycle/verified writer release.
    pub fn begin_handoff(
        &self,
        thread: Option<&str>,
        expected: &Binding,
        target: &Binding,
        checkpoint: Value,
    ) -> Result<PendingHandoff> {
        self.begin_handoff_route(thread, expected, target, checkpoint, None)
    }
    pub fn begin_handoff_for_route(
        &self,
        thread: Option<&str>,
        expected: &Binding,
        target: &Binding,
        checkpoint: Value,
        evidence: &super::routing::RouteEvidence,
    ) -> Result<PendingHandoff> {
        self.begin_handoff_route(thread, expected, target, checkpoint, Some(evidence))
    }
    fn begin_handoff_route(
        &self,
        thread: Option<&str>,
        expected: &Binding,
        target: &Binding,
        checkpoint: Value,
        evidence: Option<&super::routing::RouteEvidence>,
    ) -> Result<PendingHandoff> {
        self.ledger.provider_handoff(|admin, root, guard| {
            if admin.read(NAME, LIMIT)?.is_some()
                || admin.read(super::CHANGE_NAME, LIMIT)?.is_some()
            {
                return Err(unavailable());
            }
            let resolved = super::store::resolve(root, target.clone())?;
            if evidence.is_some_and(|proof| proof.thread() != thread || !proof.matches(&resolved)) {
                return Err(Error {
                    status: 409,
                    message: "The prepared native route no longer matches the handoff target.",
                });
            }
            let settings = root.read("settings.json", super::store::LIMIT)?;
            let credential = resolved
                .selection()
                .map(|selected| {
                    let name = format!("credential-{}.json", selected.credential_id());
                    let bytes = root
                        .read(&name, super::store::LIMIT)?
                        .ok_or_else(unavailable)?;
                    Ok::<_, Error>((name, bytes))
                })
                .transpose()?;
            let before = if let Some(thread) = thread {
                if thread.is_empty()
                    || thread.len() > 512
                    || trim(thread) != thread
                    || thread.chars().any(char::is_control)
                {
                    return Err(unavailable());
                }
                let before = root.read(&binding_name(thread), super::store::LIMIT)?;
                let binding = before
                    .as_ref()
                    .map(|bytes| {
                        codec::value(bytes)
                            .and_then(|value| Binding::parse(&value).map_err(Into::into))
                    })
                    .transpose()?
                    .unwrap_or_else(Binding::normal);
                if binding != *expected {
                    return Err(Error {
                        status: 409,
                        message: "The original thread binding changed before handoff.",
                    });
                }
                before
            } else {
                None
            };
            let mut intent = PendingHandoff {
                bytes: vec![],
                committed: false,
                thread: thread.map(str::to_owned),
                before,
                after: thread
                    .map(|_| serde_json::to_vec(&target.record()).expect("validated binding")),
                checkpoint,
                settings,
                credential,
                authority: target.clone(),
            };
            intent.bytes = intent.encode()?;
            let _ = PendingHandoff::decode(intent.bytes.clone())?;
            guard()?;
            admin.write(NAME, &intent.bytes, None, LIMIT)?;
            Ok(intent)
        })
    }
    /// Durable decision precedes binding publication, including when the
    /// binding bytes are unchanged (model-only/session-only transitions).
    pub fn commit_handoff(&self, intent: &PendingHandoff) -> Result<PendingHandoff> {
        self.commit_handoff_observed(intent, &|| {})
    }
    #[cfg(feature = "fixture-tools")]
    pub fn fixture_commit_handoff(
        &self,
        intent: &PendingHandoff,
        decision: &dyn Fn(),
    ) -> Result<PendingHandoff> {
        self.commit_handoff_observed(intent, decision)
    }
    fn commit_handoff_observed(
        &self,
        intent: &PendingHandoff,
        decision: &dyn Fn(),
    ) -> Result<PendingHandoff> {
        self.ledger.provider_handoff(|admin, root, guard| {
            effects::exact(admin, intent)?;
            effects::context(root, intent)?;
            let mut next = PendingHandoff::decode(intent.bytes.clone())?;
            if !next.committed {
                effects::before(root, intent)?;
                next.committed = true;
                next.bytes = next.encode()?;
                guard()?;
                admin.write(NAME, &next.bytes, Some(&intent.bytes), LIMIT)?;
                decision();
            }
            effects::publish(root, &next, guard)?;
            Ok(next)
        })
    }
    pub fn abandon_handoff(&self, intent: &PendingHandoff) -> Result<()> {
        self.ledger.provider_handoff(|admin, root, guard| {
            effects::exact(admin, intent)?;
            if intent.committed {
                return Err(unavailable());
            }
            effects::context(root, intent)?;
            effects::before(root, intent)?;
            guard()?;
            admin.remove(NAME, Some(&intent.bytes), LIMIT)?;
            Ok(())
        })
    }
    /// Execution calls only after confirming the matching durable session image.
    pub fn finish_handoff(&self, intent: &PendingHandoff) -> Result<()> {
        self.ledger.provider_handoff(|admin, root, guard| {
            effects::exact(admin, intent)?;
            effects::context(root, intent)?;
            if !intent.committed {
                return Err(unavailable());
            }
            if let Some(thread) = &intent.thread
                && root.read(&binding_name(thread), super::store::LIMIT)? != intent.after
            {
                return Err(unavailable());
            }
            guard()?;
            admin.remove(NAME, Some(&intent.bytes), LIMIT)?;
            Ok(())
        })
    }
}
