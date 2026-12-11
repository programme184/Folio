#![cfg(unix)]
use agentsdock_execution::codex::{Forks, Outcome, Retirement, RetirementFuture};
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_providers::codex::persistence::{Binding, ForkLedger, binding_name};
use agentsdock_sessions::{
    Mutation,
    registry::{Command, Config, Error, Registry, SaveMode},
};
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
};
use tokio::sync::Mutex;
static NEXT: AtomicU64 = AtomicU64::new(0);
struct State {
    root: PathBuf,
    registry: Registry,
    ledger: Arc<ForkLedger>,
}
impl State {
    async fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "native-execution-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        let owner = Arc::new(ProcessOwnership::acquire(&root).unwrap());
        let ledger = ForkLedger::open(owner.clone()).unwrap();
        let registry = Registry::open(owner, Config::default()).await.unwrap();
        Self {
            root,
            registry,
            ledger,
        }
    }
    fn forks(&self) -> Forks {
        Forks::capture(self.registry.clone(), self.ledger.clone(), "codex".into()).unwrap()
    }
    async fn row(&self, row: Value) {
        self.registry
            .transact(Command::InsertPrepared(row), None)
            .await
            .unwrap();
    }
}
impl Drop for State {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}
struct Peer {
    scope: Binding,
    calls: AtomicUsize,
    fail: AtomicBool,
    entered: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    gate: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
}
impl Peer {
    fn new(scope: Binding) -> Arc<Self> {
        Arc::new(Self {
            scope,
            calls: AtomicUsize::new(0),
            fail: AtomicBool::new(false),
            entered: Mutex::new(None),
            gate: Mutex::new(None),
        })
    }
}
impl Retirement for Peer {
    fn binding(&self) -> Binding {
        self.scope.clone()
    }
    fn retire<'a>(&'a self, _: &'a str) -> RetirementFuture<'a> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::AcqRel);
            if let Some(entered) = self.entered.lock().await.take() {
                let _ = entered.send(());
            }
            if let Some(gate) = self.gate.lock().await.take() {
                let _ = gate.await;
            }
            if self.fail.load(Ordering::Acquire) {
                Err(Error {
                    status: 503,
                    message: "fixture SDK failure".into(),
                })
            } else {
                Ok(())
            }
        })
    }
}
fn custom() -> Binding {
    Binding::custom("a".repeat(64), Some("original-credential".into())).unwrap()
}
#[tokio::test]
async fn receipt_is_not_a_committed_session_and_only_final_owner_can_adopt() {
    let state = State::new().await;
    let forks = state.forks();
    state
        .ledger
        .record_created("child", &Binding::normal())
        .unwrap();
    assert_eq!(
        forks
            .adopt("chat", "child", Binding::normal())
            .await
            .unwrap_err()
            .status,
        404
    );
    state.row(json!({"id":"chat","backend":"codex","codex_thread_id":"child","_fork_initializing":true,"private":{"v":123}})).await;
    assert_eq!(
        forks
            .adopt("chat", "child", Binding::normal())
            .await
            .unwrap_err()
            .status,
        409
    );
    let mut mutation = Mutation::default();
    mutation.remove.push("_fork_initializing");
    state
        .registry
        .transact(
            Command::Patch {
                id: "chat".into(),
                mutation,
            },
            None,
        )
        .await
        .unwrap();
    assert!(
        forks
            .adopt("chat", "child", Binding::normal())
            .await
            .unwrap()
    );
    assert!(state.ledger.pending().is_empty());
    assert!(state.ledger.binding("child").unwrap().is_some());
    assert_eq!(
        state.registry.snapshot().await.unwrap().records["chat"]["private"],
        json!({"v":123})
    );
    assert!(
        !forks
            .adopt("chat", "child", Binding::normal())
            .await
            .unwrap()
    );
    state.registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn custom_adoption_requires_matching_thread_and_archived_revision() {
    let state = State::new().await;
    state.ledger.record_created("child", &custom()).unwrap();
    state.row(json!({"id":"chat","backend":"codex","session_id":"child","codex_provider":"custom","codex_provider_binding":"a".repeat(64),"codex_provider_revision":"current-credential"})).await;
    let forks = state.forks();
    assert_eq!(
        forks
            .adopt("chat", "child", custom())
            .await
            .unwrap_err()
            .status,
        409
    );
    let mut mutation = Mutation::default();
    mutation.set.insert(
        "codex_provider_revision".into(),
        json!("original-credential"),
    );
    state
        .registry
        .transact(
            Command::Patch {
                id: "chat".into(),
                mutation,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        forks
            .adopt("chat", "different", custom())
            .await
            .unwrap_err()
            .status,
        409
    );
    assert!(state.ledger.is_pending("child"));
    assert!(forks.adopt("chat", "child", custom()).await.unwrap());
    state.registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn startup_preserves_active_and_parked_owned_threads_including_legacy_missing_binding() {
    for row in [
        json!({"id":"chat","backend":"claude","codex_thread_id":"child"}),
        json!({"id":"chat","session_id":"child"}),
    ] {
        let state = State::new().await;
        state
            .ledger
            .record_created("child", &Binding::normal())
            .unwrap();
        std::fs::remove_file(
            state
                .root
                .join("admin/codex-provider")
                .join(binding_name("child")),
        )
        .unwrap();
        state.row(row).await;
        let forks = state.forks();
        let peer = Peer::new(custom());
        assert_eq!(
            forks.recover("child", peer.clone()).await.unwrap(),
            Outcome::Preserved
        );
        assert_eq!(peer.calls.load(Ordering::Acquire), 0);
        assert!(state.ledger.pending().is_empty());
        state.registry.shutdown().await.unwrap();
    }
}
#[tokio::test]
async fn staged_rows_do_not_protect_an_orphan_and_new_forks_are_outside_startup_set() {
    let state = State::new().await;
    state.ledger.record_created("old", &custom()).unwrap();
    state
        .row(json!({"id":"staged","codex_thread_id":"old","_fork_initializing":true}))
        .await;
    let forks = state.forks();
    state.ledger.record_created("new", &custom()).unwrap();
    let peer = Peer::new(custom());
    assert_eq!(
        forks.recover("new", peer.clone()).await.unwrap_err().status,
        409
    );
    assert_eq!(
        forks.recover("old", peer.clone()).await.unwrap(),
        Outcome::Resolved
    );
    assert_eq!(peer.calls.load(Ordering::Acquire), 1);
    assert!(state.ledger.is_pending("new"));
    assert!(!state.ledger.is_pending("old"));
    state.registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn missing_or_wrong_scope_and_sdk_failure_preserve_recoverable_references() {
    let state = State::new().await;
    state.ledger.record_created("child", &custom()).unwrap();
    let forks = state.forks();
    let peer = Peer::new(Binding::normal());
    assert_eq!(
        forks
            .recover("child", peer.clone())
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(peer.calls.load(Ordering::Acquire), 0);
    let peer = Peer::new(custom());
    peer.fail.store(true, Ordering::Release);
    assert_eq!(
        forks
            .recover("child", peer.clone())
            .await
            .unwrap_err()
            .status,
        503
    );
    assert!(state.ledger.is_pending("child"));
    peer.fail.store(false, Ordering::Release);
    assert_eq!(
        forks.recover("child", peer.clone()).await.unwrap(),
        Outcome::Resolved
    );
    assert_eq!(
        forks.recover("child", peer.clone()).await.unwrap(),
        Outcome::AlreadyResolved
    );
    assert_eq!(peer.calls.load(Ordering::Acquire), 2);
    state.registry.shutdown().await.unwrap();
    let state = State::new().await;
    state
        .ledger
        .record_created("child", &Binding::normal())
        .unwrap();
    std::fs::remove_file(
        state
            .root
            .join("admin/codex-provider")
            .join(binding_name("child")),
    )
    .unwrap();
    let peer = Peer::new(Binding::normal());
    assert_eq!(
        state
            .forks()
            .recover("child", peer.clone())
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(peer.calls.load(Ordering::Acquire), 0);
    assert!(state.ledger.is_pending("child"));
    state.registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn caller_cancellation_keeps_sdk_effect_owned_and_serializes_later_registry_writes() {
    let state = State::new().await;
    state
        .ledger
        .record_created("child", &Binding::normal())
        .unwrap();
    let forks = state.forks();
    let peer = Peer::new(Binding::normal());
    let (entered, entry) = tokio::sync::oneshot::channel();
    let (release, gate) = tokio::sync::oneshot::channel();
    *peer.entered.lock().await = Some(entered);
    *peer.gate.lock().await = Some(gate);
    let cleanup = tokio::spawn(async move { forks.recover("child", peer).await });
    entry.await.unwrap();
    cleanup.abort();
    assert!(cleanup.await.unwrap_err().is_cancelled());
    let writer = state.registry.clone();
    let mut write = tokio::spawn(async move {
        writer
            .apply(
                Command::InsertPrepared(json!({"id":"unrelated"})),
                None,
                SaveMode::Durable,
            )
            .await
    });
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), &mut write)
            .await
            .is_err()
    );
    assert!(state.registry.snapshot().await.unwrap().records.is_empty());
    assert!(state.ledger.is_pending("child"));
    release.send(()).unwrap();
    write.await.unwrap().unwrap();
    assert!(state.ledger.pending().is_empty());
    state.registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn stores_from_different_owned_roots_cannot_authorize_adoption() {
    let a = State::new().await;
    let b = State::new().await;
    assert!(Forks::capture(a.registry.clone(), b.ledger.clone(), "codex".into()).is_err());
    a.registry.shutdown().await.unwrap();
    b.registry.shutdown().await.unwrap();
}

#[tokio::test]
async fn startup_batch_uses_one_committed_baseline_and_preserves_only_captured_owned_ids() {
    let state = State::new().await;
    for id in ["one", "two", "orphan"] {
        state.ledger.record_created(id, &Binding::normal()).unwrap();
    }
    state
        .row(json!({"id":"one-chat","backend":"claude","codex_thread_id":"one"}))
        .await;
    state
        .row(json!({"id":"two-chat","backend":"codex","session_id":"two"}))
        .await;
    let forks = state.forks();
    state
        .ledger
        .record_created("new", &Binding::normal())
        .unwrap();
    state
        .row(json!({"id":"new-chat","backend":"codex","session_id":"new"}))
        .await;
    let writes = state.registry.snapshot().await.unwrap().writes;
    assert_eq!(forks.preserve_startup_owned().await.unwrap(), 2);
    assert_eq!(state.registry.snapshot().await.unwrap().writes, writes + 1);
    assert_eq!(
        state.ledger.pending().iter().cloned().collect::<Vec<_>>(),
        vec!["new", "orphan"]
    );
    state.registry.shutdown().await.unwrap();
}

fn missing_sdk(root: &std::path::Path) -> agentsdock_providers::codex::Config {
    agentsdock_providers::codex::Config::new(
        "/nonexistent/credential-proof-sdk".into(),
        root.into(),
        Default::default(),
    )
}
#[tokio::test]
async fn owned_startup_reference_is_preserved_before_credentials_or_sdk_are_required() {
    let state = State::new().await;
    state.ledger.record_created("child", &custom()).unwrap();
    std::fs::remove_file(
        state
            .root
            .join("admin/codex-provider")
            .join(binding_name("child")),
    )
    .unwrap();
    state
        .row(json!({"id":"owner","backend":"claude","codex_thread_id":"child"}))
        .await;
    let store = agentsdock_providers::codex::credentials::Store::new(state.ledger.clone());
    assert_eq!(
        state
            .forks()
            .recover_from_store("child", store, missing_sdk(&state.root))
            .await
            .unwrap(),
        Outcome::Preserved
    );
    assert!(state.ledger.pending().is_empty());
    state.registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn wrong_credential_root_is_rejected_before_sdk_startup() {
    let a = State::new().await;
    let b = State::new().await;
    a.ledger
        .record_created("child", &Binding::normal())
        .unwrap();
    let store = agentsdock_providers::codex::credentials::Store::new(b.ledger.clone());
    assert_eq!(
        a.forks()
            .recover_from_store("child", store, missing_sdk(&a.root))
            .await
            .unwrap_err()
            .status,
        503
    );
    assert!(a.ledger.is_pending("child"));
    a.registry.shutdown().await.unwrap();
    b.registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn revoked_original_credential_is_rejected_before_sdk_startup() {
    use sha2::{Digest, Sha256};
    let state = State::new().await;
    let base = "https://original.example.invalid/v1";
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&json!([base])).unwrap())
    );
    let revision = "a".repeat(32);
    let scope = Binding::custom(fingerprint.clone(), Some(revision.clone())).unwrap();
    state.ledger.record_created("child", &scope).unwrap();
    let root = state.root.join("admin/codex-provider");
    for (name, value) in [
        ("settings.json".into(), json!({"connection_epoch":1})),
        (
            format!("credential-{revision}.json"),
            json!({"base_url":base,"api_key":"synthetic-revoked-key","binding":fingerprint,"connection_epoch":0}),
        ),
    ] {
        let path = root.join(name);
        std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let store = agentsdock_providers::codex::credentials::Store::new(state.ledger.clone());
    assert_eq!(
        state
            .forks()
            .recover_from_store("child", store, missing_sdk(&state.root))
            .await
            .unwrap_err()
            .status,
        409
    );
    assert!(state.ledger.is_pending("child"));
    state.registry.shutdown().await.unwrap();
}
