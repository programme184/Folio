#![cfg(unix)]
use agentsdock_chat::delivery::Journal;
use agentsdock_execution::receipts::{Acceptance, Receipts};
use agentsdock_lifecycle::ProcessOwnership;
use agentsdock_sessions::registry::{Command, Config, Registry};
use serde_json::json;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
async fn state() -> (tempfile::TempDir, Arc<ProcessOwnership>, Registry) {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let owner = Arc::new(ProcessOwnership::acquire(root.path()).unwrap());
    let registry = Registry::open(owner.clone(), Config::default())
        .await
        .unwrap();
    registry
        .transact(
            Command::InsertPrepared(json!({"id":"chat","backend":"codex"})),
            None,
        )
        .await
        .unwrap();
    (root, owner, registry)
}
fn unexpected() -> agentsdock_sessions::registry::Error {
    agentsdock_sessions::registry::Error {
        status: 500,
        message: "duplicate callback executed".into(),
    }
}
#[tokio::test]
async fn same_id_coalesces_across_waiter_loss_then_cached_acceptance_survives_reopening() {
    let (_root, owner, registry) = state().await;
    let service = Receipts::new(owner.clone(), registry.clone(), 4)
        .await
        .unwrap();
    assert!(
        Receipts::new(owner.clone(), registry.clone(), 4)
            .await
            .is_err()
    );
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = calls.clone();
    let owned = owner.clone();
    let (release, wait) = tokio::sync::oneshot::channel();
    let first=service.submit("chat","request_1234",&"a".repeat(64),move ||async move {
        counted.fetch_add(1,Ordering::SeqCst);let _=wait.await;
        let journal=Journal::open(owned,"chat".into()).await.unwrap();
        let proof=journal.append(vec![json!({"id":"event","ts":"t","type":"turn_started","run_id":"run-one","client_request_id":"request_1234"})]).unwrap().wait().await.unwrap();
        journal.close().await.unwrap();Ok(Acceptance::new(json!({"run_id":"run-one","queued":false}),proof))
    }).unwrap();
    drop(first);
    let never = calls.clone();
    let second = service
        .submit(
            "chat",
            "request_1234",
            &"a".repeat(64),
            move || async move {
                never.fetch_add(100, Ordering::SeqCst);
                Err(unexpected())
            },
        )
        .unwrap();
    assert_eq!(
        service
            .submit("chat", "request_1234", &"b".repeat(64), || async {
                Err(unexpected())
            })
            .err()
            .unwrap()
            .status,
        409
    );
    release.send(()).unwrap();
    assert_eq!(second.wait().await.unwrap()["run_id"], "run-one");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    service.shutdown().await.unwrap();
    let reopened = Receipts::new(owner, registry.clone(), 4).await.unwrap();
    let never = calls.clone();
    let cached = reopened
        .submit(
            "chat",
            "request_1234",
            &"a".repeat(64),
            move || async move {
                never.fetch_add(100, Ordering::SeqCst);
                Err(unexpected())
            },
        )
        .unwrap()
        .wait()
        .await
        .unwrap();
    assert_eq!(cached["run_id"], "run-one");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    reopened.shutdown().await.unwrap();
    registry.shutdown().await.unwrap();
}
#[tokio::test]
async fn shutdown_owns_accepted_actions_and_missing_sessions_create_no_receipt_files() {
    let (root, owner, registry) = state().await;
    let service = Receipts::new(owner.clone(), registry.clone(), 1)
        .await
        .unwrap();
    let missing = service
        .submit("missing", "request_1234", &"a".repeat(64), || async {
            Err(unexpected())
        })
        .unwrap()
        .wait()
        .await
        .unwrap_err();
    assert_eq!(missing.status, 404);
    assert!(!root.path().join("sessions/missing").exists());
    let gate = service.lifecycle("chat").await.unwrap();
    let request = service
        .submit("chat", "request_1234", &"a".repeat(64), move || async move {
            let journal=Journal::open(owner,"chat".into()).await.unwrap();
            let proof=journal.append(vec![json!({"id":"event","ts":"t","type":"turn_started","run_id":"run-one","client_request_id":"request_1234"})]).unwrap().wait().await.unwrap();
            journal.close().await.unwrap();
            Ok(Acceptance::new(json!({"run_id":"run-one","queued":false}),proof))
        })
        .unwrap();
    assert_eq!(
        service
            .submit("chat", "request_5678", &"a".repeat(64), || async {
                Err(unexpected())
            })
            .err()
            .unwrap()
            .status,
        409
    );
    let closing = service.start_shutdown().unwrap();
    drop(closing);
    assert_eq!(
        service
            .submit("chat", "request_9999", &"a".repeat(64), || async {
                Err(unexpected())
            })
            .err()
            .unwrap()
            .status,
        503
    );
    drop(gate);
    assert_eq!(request.wait().await.unwrap()["run_id"], "run-one");
    service.shutdown().await.unwrap();
    registry.shutdown().await.unwrap();
}
