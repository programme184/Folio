//! Legacy-compatible thread bindings and orphan ledger, with fenced native
//! roll-forward recovery. This module never discovers credentials or calls SDKs.
mod adapter;
mod binding;
mod effects;
pub use adapter::RuntimePersistence;
mod journal;
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_storage::private_directory::Directory;
pub use binding::Binding;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
};
pub const LEDGER: &str = "abandoned-fork-threads.json";
const BINDING_LIMIT: usize = 16 * 1024;
const LEDGER_LIMIT: usize = 16 * 1024 * 1024;
const JOURNAL_LIMIT: usize = 2 * LEDGER_LIMIT + 64 * 1024;
static OPEN: OnceLock<Mutex<BTreeMap<PathBuf, Weak<ForkLedger>>>> = OnceLock::new();
pub fn binding_name(thread: &str) -> String {
    format!("thread-{:x}.json", Sha256::digest(thread.as_bytes()))
}
fn id(thread: &str) -> io::Result<()> {
    if thread.is_empty()
        || thread.len() > 512
        || thread.trim() != thread
        || thread.chars().any(char::is_control)
    {
        return Err(io::Error::other("invalid native provider thread identity"));
    }
    Ok(())
}
fn parse(bytes: &[u8]) -> io::Result<Value> {
    agentsdock_contracts::json::parse(std::str::from_utf8(bytes).map_err(io::Error::other)?)
        .map_err(io::Error::other)
}
fn ids(value: &Value) -> io::Result<BTreeSet<String>> {
    let rows = value
        .as_object()
        .and_then(|m| m.get("thread_ids"))
        .and_then(Value::as_array)
        .ok_or_else(|| io::Error::other("invalid abandoned fork ledger"))?;
    rows.iter()
        .map(|value| {
            let thread = value
                .as_str()
                .ok_or_else(|| io::Error::other("invalid abandoned fork identity"))?;
            id(thread)?;
            Ok(thread.to_owned())
        })
        .collect()
}
fn update(before: Option<&Value>, thread: &str, insert: bool) -> io::Result<Value> {
    let mut value = before.cloned().unwrap_or_else(|| json!({"thread_ids":[]}));
    let mut rows = ids(&value)?;
    if insert {
        rows.insert(thread.into());
    } else {
        rows.remove(thread);
    }
    value["thread_ids"] = json!(rows);
    Ok(value)
}
#[derive(Default)]
struct Cache {
    pending: Arc<BTreeSet<String>>,
    inflight: BTreeSet<String>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Intent,
    Binding,
    Ledger,
    Retired,
}
#[derive(Debug)]
pub struct CreationFailure {
    pub error: io::Error,
    pub allow_retire: bool,
}
#[cfg(feature = "fixture-tools")]
type SettingsHook = Arc<dyn Fn(super::credentials::WriteStage) + Send + Sync>;
#[cfg(feature = "fixture-tools")]
type FixtureHook = Arc<dyn Fn(Stage) + Send + Sync>;
pub struct ForkLedger {
    owner: Arc<ProcessOwnership>,
    admin: Directory,
    bindings: Directory,
    writer: Mutex<()>,
    cache: Mutex<Cache>,
    quarantined: AtomicBool,
    #[cfg(feature = "fixture-tools")]
    hook: Mutex<Option<FixtureHook>>,
    #[cfg(feature = "fixture-tools")]
    settings_hook: Mutex<Option<SettingsHook>>,
}
impl ForkLedger {
    pub fn open(owner: Arc<ProcessOwnership>) -> io::Result<Arc<Self>> {
        owner.validate().map_err(io::Error::other)?;
        let path = owner.state_directory().to_owned();
        let mut open = OPEN
            .get_or_init(|| Mutex::new(BTreeMap::new()))
            .lock()
            .expect("native provider store claims");
        open.retain(|_, store| store.strong_count() > 0);
        if let Some(store) = open.get(&path).and_then(Weak::upgrade) {
            return Ok(store);
        }
        let admin = Directory::open(&path.join("admin"), false)?;
        let bindings = admin.child("codex-provider", true)?;
        let store = Arc::new(Self {
            owner,
            admin,
            bindings,
            writer: Mutex::new(()),
            cache: Mutex::new(Cache::default()),
            quarantined: AtomicBool::new(true),
            #[cfg(feature = "fixture-tools")]
            hook: Mutex::new(None),
            #[cfg(feature = "fixture-tools")]
            settings_hook: Mutex::new(None),
        });
        store.recover()?;
        open.insert(path, Arc::downgrade(&store));
        Ok(store)
    }
    pub(crate) fn provider_store<T, E: From<io::Error>>(
        &self,
        effect: impl FnOnce(&Directory) -> Result<T, E>,
    ) -> Result<T, E> {
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy()?;
        let value = effect(&self.bindings)?;
        self.validate()?;
        Ok(value)
    }
    /// Optional display metadata uses the same process/writer boundary without
    /// quarantining credential authority for an optional publication failure.
    pub(crate) fn provider_display<T, E: From<io::Error>>(
        &self,
        effect: impl FnOnce(&Directory, &dyn Fn() -> io::Result<()>) -> Result<T, E>,
    ) -> Result<T, E> {
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy()?;
        let value = effect(&self.bindings, &|| self.validate())?;
        self.validate()?;
        Ok(value)
    }
    pub(crate) fn provider_settings<T, E: From<io::Error>>(
        &self,
        effect: impl FnOnce(
            &Directory,
            &Directory,
            &dyn Fn(super::credentials::WriteStage),
            &dyn Fn() -> io::Result<()>,
        ) -> Result<T, E>,
    ) -> Result<T, E> {
        self.provider_change(None, effect)
    }
    pub(crate) fn provider_change<T, E: From<io::Error>>(
        &self,
        expected: Option<&[u8]>,
        effect: impl FnOnce(
            &Directory,
            &Directory,
            &dyn Fn(super::credentials::WriteStage),
            &dyn Fn() -> io::Result<()>,
        ) -> Result<T, E>,
    ) -> Result<T, E> {
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy()?;
        if self
            .admin
            .read(super::credentials::CHANGE_NAME, 16 * 1024 * 1024)?
            .as_deref()
            != expected
        {
            return Err(
                io::Error::other("native provider application change recovery required").into(),
            );
        }
        self.quarantined.store(true, Ordering::Release);
        let hook = |stage| {
            #[cfg(feature = "fixture-tools")]
            {
                let hook = self
                    .settings_hook
                    .lock()
                    .expect("native settings fixture hook")
                    .clone();
                if let Some(hook) = hook {
                    hook(stage);
                }
            }
            #[cfg(not(feature = "fixture-tools"))]
            let _ = stage;
        };
        let result = effect(&self.admin, &self.bindings, &hook, &|| self.validate())
            .and_then(|value| self.validate().map(|()| value).map_err(E::from));
        if self.validate().is_ok()
            && (result.is_ok()
                || (self
                    .admin
                    .read(super::credentials::transaction::NAME, 16 * 1024 * 1024)
                    .is_ok_and(|value| value.is_none())
                    && self.admin.sync().is_ok()))
        {
            self.quarantined.store(false, Ordering::Release);
        }
        result
    }
    pub(crate) fn provider_change_read<T, E: From<io::Error>>(
        &self,
        effect: impl FnOnce(&Directory, &Directory) -> Result<T, E>,
    ) -> Result<T, E> {
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy()?;
        let value = effect(&self.admin, &self.bindings)?;
        self.validate()?;
        Ok(value)
    }
    #[cfg(feature = "fixture-tools")]
    pub fn fixture_settings_hook(&self, hook: Option<SettingsHook>) {
        *self
            .settings_hook
            .lock()
            .expect("native settings fixture hook") = hook;
    }
    pub fn state_directory(&self) -> &std::path::Path {
        self.owner.state_directory()
    }
    fn validate(&self) -> io::Result<()> {
        self.owner.validate().map_err(io::Error::other)?;
        self.admin.validate()?;
        self.bindings.validate()
    }
    fn checkpoint(&self, stage: Stage) {
        #[cfg(feature = "fixture-tools")]
        {
            let hook = self
                .hook
                .lock()
                .expect("native provider fixture hook")
                .clone();
            if let Some(hook) = hook {
                hook(stage);
            }
        }
        #[cfg(not(feature = "fixture-tools"))]
        let _ = stage;
    }
    #[cfg(feature = "fixture-tools")]
    pub fn fixture_hook(&self, hook: Option<FixtureHook>) {
        *self.hook.lock().expect("native provider fixture hook") = hook;
    }
    pub fn is_quarantined(&self) -> bool {
        self.quarantined.load(Ordering::Acquire)
    }
    pub fn pending(&self) -> Arc<BTreeSet<String>> {
        self.cache
            .lock()
            .expect("native provider cache")
            .pending
            .clone()
    }
    pub fn is_pending(&self, thread: &str) -> bool {
        let cache = self.cache.lock().expect("native provider cache");
        cache.pending.contains(thread) || cache.inflight.contains(thread)
    }
    fn binding_raw(&self, thread: &str) -> io::Result<Option<Vec<u8>>> {
        self.validate()?;
        self.bindings.read(&binding_name(thread), BINDING_LIMIT)
    }
    pub fn binding(&self, thread: &str) -> io::Result<Option<Value>> {
        id(thread)?;
        self.binding_raw(thread)?
            .map(|bytes| {
                let record = parse(&bytes)?;
                Binding::parse(&record)?;
                Ok(record)
            })
            .transpose()
    }
    fn ledger(&self) -> io::Result<(Option<Vec<u8>>, Option<Value>)> {
        self.validate()?;
        let bytes = self.admin.read(LEDGER, LEDGER_LIMIT)?;
        let value = bytes.as_ref().map(|bytes| parse(bytes)).transpose()?;
        if let Some(value) = &value {
            ids(value)?;
        }
        Ok((bytes, value))
    }
    fn publish_cache(&self, value: Option<&Value>) -> io::Result<()> {
        let pending = Arc::new(match value {
            Some(v) => ids(v)?,
            None => BTreeSet::new(),
        });
        *self.cache.lock().expect("native provider cache") = Cache {
            pending,
            inflight: BTreeSet::new(),
        };
        Ok(())
    }
    pub fn recover(&self) -> io::Result<()> {
        let _writer = self.writer.lock().expect("native provider writer");
        self.quarantined.store(true, Ordering::Release);
        self.validate()?;
        super::credentials::transaction::recover(&self.admin, &self.bindings, &|| self.validate())?;
        if let Some(bytes) = self.admin.read(journal::NAME, JOURNAL_LIMIT)? {
            let intent = journal::Intent::parse(&bytes)?;
            self.apply(&intent, &bytes)?;
        } else {
            self.admin.sync()?;
        }
        let (_, value) = self.ledger()?;
        self.publish_cache(value.as_ref())?;
        self.quarantined.store(false, Ordering::Release);
        Ok(())
    }
    fn healthy(&self) -> io::Result<()> {
        self.healthy_core()?;
        if self
            .admin
            .read(super::credentials::HANDOFF_NAME, 16 * 1024 * 1024)?
            .is_some()
        {
            return Err(io::Error::other(
                "native provider handoff recovery required",
            ));
        }
        Ok(())
    }
    pub(crate) fn provider_handoff<T, E: From<io::Error>>(
        &self,
        effect: impl FnOnce(&Directory, &Directory, &dyn Fn() -> io::Result<()>) -> Result<T, E>,
    ) -> Result<T, E> {
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy_core()?;
        let value = effect(&self.admin, &self.bindings, &|| self.validate())?;
        self.validate()?;
        Ok(value)
    }
    fn healthy_core(&self) -> io::Result<()> {
        self.validate()?;
        if self.is_quarantined()
            || self.admin.read(journal::NAME, JOURNAL_LIMIT)?.is_some()
            || self
                .admin
                .read(super::credentials::transaction::NAME, 16 * 1024 * 1024)?
                .is_some()
        {
            return Err(io::Error::other("native provider recovery required"));
        }
        Ok(())
    }
    /// Only newly-created SDK identities may enter this transaction. An
    /// existing binding file is never overwritten, even when scope matches.
    pub fn record_created(&self, thread: &str, binding: &Binding) -> Result<(), CreationFailure> {
        let _writer = self.writer.lock().expect("native provider writer");
        let intent = (|| {
            id(thread)?;
            self.healthy()?;
            if self.binding_raw(thread)?.is_some() {
                return Err(io::Error::other(
                    "native fork binding identity already exists",
                ));
            }
            let (_, before) = self.ledger()?;
            if before
                .as_ref()
                .map(ids)
                .transpose()?
                .is_some_and(|ids| ids.contains(thread))
            {
                return Err(io::Error::other(
                    "native fork identity already awaits recovery",
                ));
            }
            let intent = journal::Intent {
                action: "prepare".into(),
                id: thread.into(),
                before_binding: None,
                after_binding: Some(binding.record()),
                after: update(before.as_ref(), thread, true)?,
                before,
            };
            Ok(intent)
        })()
        .map_err(|error| CreationFailure {
            error,
            allow_retire: false,
        })?;
        self.transact(&intent).map_err(|error| {
            // A later unsafe/colliding binding revokes the fresh-target proof.
            // Ledger-only failure may still retire the exact SDK child.
            let allow_retire = self
                .binding(thread)
                .is_ok_and(|record| record.is_none_or(|record| record == binding.record()));
            CreationFailure {
                error,
                allow_retire,
            }
        })
    }
    pub fn validate_source(&self, thread: &str, expected: &Binding) -> io::Result<()> {
        self.validate_source_aliases(thread, std::slice::from_ref(expected))
    }
    pub(crate) fn validate_source_aliases(
        &self,
        thread: &str,
        expected: &[Binding],
    ) -> io::Result<()> {
        id(thread)?;
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy()?;
        if self.is_pending(thread) {
            return Err(io::Error::other(
                "native provider fork recovery owns this identity",
            ));
        }
        let record = self.binding(thread)?;
        if !expected.contains(
            &record
                .as_ref()
                .map(Binding::parse)
                .transpose()?
                .unwrap_or_else(Binding::normal),
        ) {
            return Err(io::Error::other(
                "provider binding does not match this runtime",
            ));
        }
        Ok(())
    }
    /// Called only after verified remote deletion or an application-owned
    /// durable session commit. It never performs or infers SDK deletion.
    pub fn resolve(&self, thread: &str, expected: &Binding) -> io::Result<bool> {
        id(thread)?;
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy()?;
        let record = self
            .binding(thread)?
            .ok_or_else(|| io::Error::other("pending fork has no explicit provider binding"))?;
        if Binding::parse(&record)? != *expected {
            return Err(io::Error::other(
                "provider binding does not match this runtime",
            ));
        }
        self.resolve_record(thread, Some(record))
    }
    /// Application startup may discard a stale fence for a verified durable
    /// non-staged session, even if its legacy binding is missing. No SDK runs.
    pub fn preserve_owned(&self, thread: &str) -> io::Result<bool> {
        id(thread)?;
        let _writer = self.writer.lock().expect("native provider writer");
        self.healthy()?;
        self.resolve_record(thread, self.binding(thread)?)
    }
    fn resolve_record(&self, thread: &str, record: Option<Value>) -> io::Result<bool> {
        let (_, before) = self.ledger()?;
        if !before
            .as_ref()
            .map(ids)
            .transpose()?
            .is_some_and(|ids| ids.contains(thread))
        {
            self.publish_cache(before.as_ref())?;
            return Ok(false);
        }
        let intent = journal::Intent {
            action: "resolve".into(),
            id: thread.into(),
            before_binding: record.clone(),
            after_binding: record,
            after: update(before.as_ref(), thread, false)?,
            before,
        };
        self.transact(&intent)?;
        Ok(true)
    }
}
