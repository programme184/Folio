#![cfg(unix)]
use agentsdock_chat::delivery::{Budget, Error, Journal};
use agentsdock_lifecycle::ProcessOwnership;
use serde_json::{Value, json};
use std::{
    fs,
    future::Future,
    os::unix::fs::PermissionsExt,
    sync::Arc,
    task::{Context, Poll, Waker},
};
fn state() -> (tempfile::TempDir, Arc<ProcessOwnership>) {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let owner = Arc::new(ProcessOwnership::acquire(root.path()).unwrap());
    (root, owner)
}
fn event() -> Value {
    json!({"id":"event","ts":"2030-01-01T00:00:00Z","type":"assistant_text","text":"bounded native event"})
}

#[tokio::test]
async fn retained_publication_charges_other_chats_even_after_original_journal_closes() {
    let (_root, owner) = state();
    let budget = Budget::new(1600, 2).unwrap();
    let first = Journal::open_with_budget(owner.clone(), "first".into(), budget.clone())
        .await
        .unwrap();
    let second = Journal::open_with_budget(owner, "second".into(), budget.clone())
        .await
        .unwrap();
    let mut stream = first.subscribe().unwrap();
    let receipt = first.append(vec![event()]).unwrap().wait().await.unwrap();
    let published = stream.recv().await.unwrap();
    first.close().await.unwrap();
    assert_eq!(budget.available_writers(), 1);
    assert!(matches!(second.append(vec![event()]), Err(Error::Full)));
    drop(receipt);
    assert!(matches!(second.append(vec![event()]), Err(Error::Full)));
    let clone = published.clone();
    drop(published);
    assert!(matches!(second.append(vec![event()]), Err(Error::Full)));
    drop(clone);
    drop(stream);
    assert_eq!(budget.available_bytes(), 1600);
    assert_eq!(
        second.append(vec![event()]).unwrap().wait().await.unwrap()[0]["seq"],
        1
    );
    second.close().await.unwrap();
    assert_eq!(budget.available_bytes(), 1600);
    assert_eq!(budget.available_writers(), 2);
}

#[tokio::test]
async fn byte_backpressure_resumes_after_release_without_replay_or_idle_polling() {
    let (root, owner) = state();
    let budget = Budget::new(1600, 2).unwrap();
    let first = Journal::open_with_budget(owner.clone(), "first".into(), budget.clone())
        .await
        .unwrap();
    let second = Journal::open_with_budget(owner, "second".into(), budget.clone())
        .await
        .unwrap();
    let held = first.append(vec![event()]).unwrap().wait().await.unwrap();
    let mut pending = Box::pin(second.append_wait(vec![event()]));
    assert!(matches!(
        pending
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    assert_eq!(second.tip().as_str(), "0");
    assert!(
        fs::read(root.path().join("sessions/second/events.jsonl"))
            .unwrap()
            .is_empty()
    );
    drop(held);
    let receipt = pending.await.unwrap();
    assert_eq!(receipt.wait().await.unwrap()[0]["seq"], 1);
    first.close().await.unwrap();
    second.close().await.unwrap();
    assert_eq!(budget.available_bytes(), 1600);
}

#[tokio::test]
async fn closing_wakes_budget_waiters_and_rejects_permanently_oversized_admission() {
    let (root, owner) = state();
    let budget = Budget::new(1600, 2).unwrap();
    let first = Journal::open_with_budget(owner.clone(), "first".into(), budget.clone())
        .await
        .unwrap();
    let second = Journal::open_with_budget(owner, "second".into(), budget.clone())
        .await
        .unwrap();
    let held = first.append(vec![event()]).unwrap().wait().await.unwrap();
    let mut pending = Box::pin(second.append_wait(vec![event()]));
    assert!(
        pending
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    second.close().await.unwrap();
    assert!(matches!(pending.await, Err(Error::Closed)));
    assert!(
        fs::read(root.path().join("sessions/second/events.jsonl"))
            .unwrap()
            .is_empty()
    );
    drop(held);
    let mut large = event();
    large["text"] = json!("x".repeat(1600));
    assert!(matches!(
        first.append_wait(vec![large]).await,
        Err(Error::InvalidBatch)
    ));
    first.close().await.unwrap();
    assert_eq!(budget.available_bytes(), 1600);
}

#[tokio::test]
async fn unpolled_queue_reservation_cannot_delay_close_or_materialize_a_later_write() {
    let (root, owner) = state();
    let budget = Budget::new(64000, 1).unwrap();
    let journal = Journal::open_with_budget(owner.clone(), "chat".into(), budget.clone())
        .await
        .unwrap();
    assert!(matches!(
        Journal::open_with_budget(owner.clone(), "other".into(), budget.clone()).await,
        Err(Error::Full)
    ));
    assert!(!root.path().join("sessions/other").exists());
    for _ in 0..8 {
        drop(journal.append(vec![event()]).unwrap());
    }
    let mut pending = Box::pin(journal.append_wait(vec![event()]));
    assert!(
        pending
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    // This pending future's noop waker deliberately never schedules it. Close
    // must drain only accepted batches, not await this unadmitted reservation.
    tokio::time::timeout(std::time::Duration::from_secs(3), journal.close())
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(pending.await, Err(Error::Closed)));
    assert_eq!(journal.tip().as_str(), "8");
    assert_eq!(budget.available_bytes(), 64000);
    assert_eq!(budget.available_writers(), 1);
    let reopened = Journal::open_with_budget(owner, "other".into(), budget.clone())
        .await
        .unwrap();
    reopened.close().await.unwrap();
    let lines = fs::read_to_string(root.path().join("sessions/chat/events.jsonl")).unwrap();
    assert_eq!(lines.lines().count(), 8);
}

#[tokio::test]
async fn failed_storage_releases_all_accepted_credits_without_waiting_for_an_unadmitted_reservation()
 {
    let (root, owner) = state();
    let budget = Budget::new(64000, 1).unwrap();
    let journal = Journal::open_with_budget(owner, "chat".into(), budget.clone())
        .await
        .unwrap();
    let path = root.path().join("sessions/chat/events.jsonl");
    fs::write(&path, b"preserve conflicting bytes").unwrap();
    for _ in 0..8 {
        drop(journal.append(vec![event()]).unwrap());
    }
    let mut pending = Box::pin(journal.append_wait(vec![event()]));
    assert!(
        pending
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()))
            .is_pending()
    );
    assert_eq!(
        tokio::time::timeout(std::time::Duration::from_secs(3), journal.close())
            .await
            .unwrap(),
        Err(Error::Storage)
    );
    assert!(matches!(pending.await, Err(Error::Closed)));
    assert_eq!(budget.available_bytes(), 64000);
    assert_eq!(budget.available_writers(), 1);
    assert_eq!(fs::read(path).unwrap(), b"preserve conflicting bytes");
}
