use super::super::persistence::{Binding, ForkLedger, binding_name};
use super::*;
use agentsdock_storage::private_directory::Directory;
use serde_json::{Value, json};
use std::sync::Arc;
pub(super) const LIMIT: usize = 16 * 1024;
#[derive(Clone)]
pub struct Store {
    pub(super) ledger: Arc<ForkLedger>,
    pub(super) display: Arc<std::sync::Mutex<super::capabilities::Cache>>,
}
pub struct Resolved {
    pub(super) authority: Binding,
    pub(super) selection: Option<Selection>,
}
/// Key-bearing route identity for in-process indexing. Deliberately neither
/// Debug nor Serialize: never expose it in logs, public state or cache files.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RouteIdentity(pub(super) Option<[u8; 32]>);
impl RouteIdentity {
    pub fn uses_cli_login(&self) -> bool {
        self.0.is_none()
    }
}
impl Resolved {
    pub fn route_identity(&self) -> RouteIdentity {
        RouteIdentity(self.selection().and_then(Selection::route_identity))
    }
    /// Frozen identity aliases for this verified selection. This is not new
    /// admission authority: a host assigning another chat must revalidate its
    /// current/archived selection and revocation epoch before sharing an SDK.
    pub fn aliases(&self) -> Vec<Binding> {
        let mut aliases = vec![self.authority.clone()];
        if let Some(selected) = self.selection() {
            for hash in [Some(selected.fingerprint()), selected.legacy_fingerprint()]
                .into_iter()
                .flatten()
            {
                for credential in [Some(selected.credential_id().to_owned()), None] {
                    let alias =
                        Binding::custom(hash.clone(), credential).expect("verified native alias");
                    if !aliases.contains(&alias) {
                        aliases.push(alias);
                    }
                }
            }
        }
        aliases
    }
    pub fn authority(&self) -> &Binding {
        &self.authority
    }
    pub fn selection(&self) -> Option<&Selection> {
        self.selection.as_ref()
    }
}
pub(super) fn truth(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::Number(v) => v.as_f64().is_none_or(|v| v != 0.0),
    }
}
pub(super) fn read(root: &Directory, name: &str) -> Result<Option<Value>> {
    root.read(name, LIMIT)?
        .map(|bytes| {
            let text = std::str::from_utf8(&bytes).map_err(|_| unavailable())?;
            let value = agentsdock_contracts::json::parse(text).map_err(|_| unavailable())?;
            if !value.is_object() {
                return Err(unavailable());
            }
            Ok(value)
        })
        .transpose()
}
pub(super) fn revision(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
pub(super) fn epoch(record: &Value, settings: bool) -> Result<u64> {
    let Some(value) = record.get("connection_epoch") else {
        return Ok(u64::from(settings && !truth(&record["credential_id"])));
    };
    let number = value.as_number().ok_or_else(unavailable)?;
    let value = if number.to_string() == "-0" {
        0
    } else {
        number.as_u64().ok_or_else(unavailable)?
    };
    (value < 9_007_199_254_740_991)
        .then_some(value)
        .ok_or_else(unavailable)
}
pub(super) fn selection(root: &Directory, revision_id: Option<&str>) -> Result<Option<Selection>> {
    let metadata = read(root, "settings.json")?.unwrap_or_else(|| json!({}));
    let identifier = revision_id
        .filter(|id| !id.is_empty())
        .map(Value::from)
        .unwrap_or_else(|| metadata["credential_id"].clone());
    if !truth(&identifier) {
        return Ok(None);
    }
    let id = identifier
        .as_str()
        .filter(|id| revision(id))
        .ok_or_else(unavailable)?;
    let record = read(root, &format!("credential-{id}.json"))?
        .filter(truth)
        .ok_or_else(unavailable)?;
    let source = if identifier == metadata["credential_id"] {
        &metadata
    } else {
        &record
    };
    let selected = Selection::decode(source, &record, id.into())?;
    if epoch(&record, false)? < epoch(&metadata, true)? {
        let current = metadata["credential_id"]
            .as_str()
            .filter(|id| revision(id))
            .map(|id| read(root, &format!("credential-{id}.json")))
            .transpose()?
            .flatten();
        if metadata["connection_verified"] != true
            || selected.base_url != metadata["base_url"]
            || current
                .as_ref()
                .is_none_or(|current| current["api_key"] != selected.key)
        {
            return Err(disconnected());
        }
    }
    Ok(Some(selected))
}
pub(super) fn resolve(root: &Directory, authority: Binding) -> Result<Resolved> {
    let record = authority.record();
    if record["binding"].is_null() {
        return Ok(Resolved {
            authority,
            selection: None,
        });
    }
    let selected = if let Some(revision) = record["credential_id"].as_str() {
        selection(root, Some(revision))?.ok_or_else(original_unavailable)?
    } else {
        // Legacy registration errors (including revoked/malformed optional
        // configuration) do not authorize substituting a different endpoint.
        selection(root, None)
            .ok()
            .flatten()
            .ok_or_else(original_unavailable)?
    };
    if !selected.matches(&authority) {
        return Err(original_unavailable());
    }
    Ok(Resolved {
        authority,
        selection: Some(selected),
    })
}
impl Store {
    /// Key-free persistence port for application ownership coordination. This
    /// does not resolve credentials or grant admission to a native generation.
    pub fn persistence_ledger(&self) -> Arc<ForkLedger> {
        self.ledger.clone()
    }
    /// Freeze persistence authority alongside the exact SDK credential
    /// snapshot. Child bindings use the canonical revision, while source
    /// validation accepts only aliases verified for this same identity.
    pub fn runtime_persistence(
        &self,
        selected: &Resolved,
    ) -> Result<Arc<dyn crate::codex::runtime::ForkPersistence>> {
        let identity = selected.route_identity();
        let binding = selected
            .selection()
            .map(Selection::binding)
            .unwrap_or_else(Binding::normal);
        let aliases = selected.aliases();
        self.admit_generation(selected.authority(), Some(&identity), || {
            Arc::new(crate::codex::persistence::RuntimePersistence::with_aliases(
                self.ledger.clone(),
                binding,
                aliases,
            )) as Arc<dyn crate::codex::runtime::ForkPersistence>
        })
    }
    /// Fast host bookkeeping only, under the credential writer/process fence.
    /// New owners supply the exact started route identity; retained owners
    /// pass None and do not reopen credentials already revoked by Forget.
    /// The callback must never await, call this store or perform SDK I/O.
    pub fn admit_generation<T>(
        &self,
        scope: &Binding,
        identity: Option<&RouteIdentity>,
        admit: impl FnOnce() -> T,
    ) -> Result<T> {
        self.ledger.provider_store(|root| {
            if let Some(identity) = identity {
                let selected = resolve(root, scope.clone())?;
                if &selected.route_identity() != identity {
                    return Err(Error {
                        status: 409,
                        message: "The native generation credentials changed before admission.",
                    });
                }
            }
            Ok(admit())
        })
    }
    pub fn new(ledger: Arc<ForkLedger>) -> Self {
        Self {
            ledger,
            display: Arc::new(std::sync::Mutex::new(Default::default())),
        }
    }
    pub fn state_directory(&self) -> &std::path::Path {
        self.ledger.state_directory()
    }
    pub fn selection(&self, revision: Option<&str>) -> Result<Option<Selection>> {
        self.ledger.provider_store(|root| selection(root, revision))
    }
    pub fn for_binding(&self, binding: &Binding) -> Result<Resolved> {
        self.ledger
            .provider_store(|root| resolve(root, binding.clone()))
    }
    pub fn for_thread(&self, thread: &str, require_explicit: bool) -> Result<Resolved> {
        self.ledger.provider_store(|root| {
            let record = read(root, &binding_name(thread))?;
            if require_explicit && record.is_none() {
                return Err(original_unavailable());
            }
            let authority = record
                .as_ref()
                .map(Binding::parse)
                .transpose()?
                .unwrap_or_else(Binding::normal);
            resolve(root, authority)
        })
    }
    /// Compare a live generation's frozen authority without reopening secrets
    /// that Forget has revoked. This is evidence, never permission to spawn.
    pub fn thread_authority(&self, thread: &str, require_explicit: bool) -> Result<Binding> {
        self.ledger.provider_store(|root| {
            let record = read(root, &binding_name(thread))?;
            if require_explicit && record.is_none() {
                return Err(original_unavailable());
            }
            record
                .as_ref()
                .map(Binding::parse)
                .transpose()
                .map_err(Into::into)
                .map(|binding| binding.unwrap_or_else(Binding::normal))
        })
    }
}
