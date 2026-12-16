#![cfg(unix)]
use agentsdock_chat::{
    delivery::{Error, Journal},
    writer::Writer,
};
use agentsdock_lifecycle::ProcessOwnership;
use serde_json::{Value, json};
use std::{fs, os::unix::fs::PermissionsExt, sync::Arc};

fn state() -> (tempfile::TempDir, Arc<ProcessOwnership>) {
    let root = tempfile::tempdir().unwrap();
    fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
    let owner = Arc::new(ProcessOwnership::acquire(root.path()).unwrap());
    (root, owner)
}
fn event() -> Value {
    json!({"id":"e","ts":"2030-01-01T00:00:00Z","type":"assistant_text","text":"native output"})
}

#[tokio::test]
async fn bounded_admission_outlives_lost_waiters_and_shutdown_joins_all_receipts() {
    let (root, owner) = state();
    let journal = Journal::open(owner.clone(), "chat".into()).await.unwrap();
    let mut stream = journal.subscribe().unwrap();
    for _ in 0..8 {
        drop(journal.append(vec![event()]).unwrap());
    }
    assert!(matches!(journal.append(vec![event()]), Err(Error::Full)));
    let clone = journal.clone();
    journal.close().await.unwrap();
    assert!(matches!(clone.append(vec![event()]), Err(Error::Closed)));
    let bytes = fs::read(root.path().join("sessions/chat/events.jsonl")).unwrap();
    let lines = bytes
        .split(|byte| *byte == b'\n')
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(lines.len(), 8);
    for (index, line) in lines.iter().enumerate() {
        let event: Value = serde_json::from_slice(line).unwrap();
        let published = stream.recv().await.unwrap();
        assert_eq!(published[0], event);
        assert_eq!(event["seq"], index + 1);
    }
    assert!(matches!(
        stream.recv().await,
        Err(tokio::sync::broadcast::error::RecvError::Closed)
    ));
    assert_eq!(journal.tip().as_str(), "8");
    // Joined close released the journal lock even though handle clones remain.
    let writer = tokio::task::spawn_blocking(move || Writer::open(owner, "chat").unwrap())
        .await
        .unwrap();
    assert_eq!(writer.sequence().as_str(), "8");
}

#[tokio::test]
async fn uncertain_storage_failure_is_never_broadcast_and_fences_all_clones() {
    let (root, owner) = state();
    let journal = Journal::open(owner, "chat".into()).await.unwrap();
    let mut stream = journal.subscribe().unwrap();
    let path = root.path().join("sessions/chat/events.jsonl");
    fs::rename(&path, root.path().join("original")).unwrap();
    fs::write(&path, b"preserve conflicting journal").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let result = journal.append(vec![event()]).unwrap().wait().await;
    assert!(matches!(result, Err(Error::Storage)));
    assert_eq!(journal.close().await, Err(Error::Storage));
    assert!(matches!(journal.append(vec![event()]), Err(Error::Closed)));
    assert!(matches!(
        stream.recv().await,
        Err(tokio::sync::broadcast::error::RecvError::Closed)
    ));
    assert_eq!(fs::read(&path).unwrap(), b"preserve conflicting journal");
    assert_eq!(journal.tip().as_str(), "0");
}

#[tokio::test]
async fn lag_is_reported_and_bad_batches_cannot_consume_sequence_or_publish() {
    let (_root, owner) = state();
    let journal = Journal::open(owner, "chat".into()).await.unwrap();
    let mut stream = journal.subscribe().unwrap();
    assert!(matches!(
        journal.append(vec![json!({"type":"turn_started"})]),
        Err(Error::InvalidBatch)
    ));
    assert_eq!(journal.tip().as_str(), "0");
    for _ in 0..33 {
        journal.append(vec![event()]).unwrap().wait().await.unwrap();
    }
    assert!(matches!(
        stream.recv().await,
        Err(tokio::sync::broadcast::error::RecvError::Lagged(1))
    ));
    assert_eq!(journal.tip().as_str(), "33");
    journal.close().await.unwrap();
}
