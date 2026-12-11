use super::*;
use crate::Mutation;
use serde_json::json;
use std::{
    fs,
    path::PathBuf,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Root(PathBuf);
impl Root {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "agentsdock-registry-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        }
        Self(path)
    }
    fn owner(&self) -> Arc<ProcessOwnership> {
        Arc::new(ProcessOwnership::acquire(&self.0).unwrap())
    }
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn insert(id: &str) -> Command {
    Command::InsertPrepared(
        json!({"id":id,"title":"New chat","backend":"codex","latest_agent_event_seq":7,"private":{"$serde_json::private::Number":"123"}}),
    )
}
fn long_window() -> Config {
    Config {
        debounce: Duration::from_secs(60),
        max_latency: Duration::from_secs(120),
    }
}

#[tokio::test]
async fn coalesces_and_flushes_shared_snapshots_without_copying_other_payloads() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    registry
        .apply(insert("a"), None, SaveMode::Deferred)
        .await
        .unwrap();
    registry
        .apply(insert("b"), None, SaveMode::Deferred)
        .await
        .unwrap();
    let before = registry.snapshot().await.unwrap();
    for _ in 0..100 {
        registry
            .apply(
                Command::MarkUnread {
                    id: "a".into(),
                    now: "now".into(),
                },
                None,
                SaveMode::Deferred,
            )
            .await
            .unwrap();
    }
    let current = registry.snapshot().await.unwrap();
    assert_eq!(current.revision, 102);
    assert_eq!(current.writes, 0);
    assert!(Arc::ptr_eq(&before.records["b"], &current.records["b"]));
    assert!(before.records["a"].get("manual_unread").is_none());
    assert_eq!(current.records["a"]["manual_unread"], true);
    assert!(!root.0.join("sessions.json").exists());
    registry.flush(true).await.unwrap();
    let saved = registry.snapshot().await.unwrap();
    assert_eq!(
        (
            saved.writes,
            saved.persisted_revision,
            saved.durable_revision
        ),
        (1, 102, 102)
    );
    registry.shutdown().await.unwrap();
    let decoded = disk::load(&root.0.join("sessions.json")).unwrap();
    assert_eq!(&decoded, saved.records.as_ref());
    assert!(decoded["a"]["private"].is_object());
}

#[tokio::test]
async fn invalid_commands_and_stale_revisions_publish_no_partial_effects() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    registry
        .apply(insert("a"), Some(0), SaveMode::Deferred)
        .await
        .unwrap();
    assert_eq!(
        registry
            .apply(insert("b"), Some(0), SaveMode::Durable)
            .await
            .unwrap_err()
            .status,
        409
    );
    assert_eq!(
        registry
            .apply(insert("a"), None, SaveMode::Deferred)
            .await
            .unwrap_err()
            .status,
        409
    );
    let mut mutation = Mutation::default();
    mutation.set.insert("id".into(), json!("another"));
    assert!(
        registry
            .apply(
                Command::Patch {
                    id: "a".into(),
                    mutation
                },
                None,
                SaveMode::Deferred
            )
            .await
            .is_err()
    );
    let snapshot = registry.snapshot().await.unwrap();
    assert_eq!(snapshot.revision, 1);
    assert_eq!(snapshot.records.len(), 1);
    registry.shutdown().await.unwrap();
    assert!(registry.snapshot().await.is_err());
}

#[tokio::test]
async fn storage_failure_is_observable_and_retry_does_not_erase_admitted_state() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    let path = root.0.join("sessions.json");
    fs::create_dir(&path).unwrap();
    assert!(
        registry
            .apply(insert("a"), None, SaveMode::Durable)
            .await
            .is_err()
    );
    let failed = registry.snapshot().await.unwrap();
    assert!(failed.last_write_failed);
    assert_eq!(failed.persisted_revision, 0);
    assert!(failed.records.contains_key("a"));
    fs::remove_dir(&path).unwrap();
    registry.flush(true).await.unwrap();
    assert!(!registry.snapshot().await.unwrap().last_write_failed);
    registry.shutdown().await.unwrap();
    assert!(disk::load(&path).unwrap().contains_key("a"));
}

struct BlockingSink {
    disk: disk::Disk,
    entered: tokio::sync::Notify,
    released: (Mutex<bool>, Condvar),
    first: AtomicBool,
    observations: Mutex<Vec<bool>>,
}
impl BlockingSink {
    fn release(&self) {
        *self.released.0.lock().unwrap() = true;
        self.released.1.notify_all();
    }
}
impl Drop for BlockingSink {
    fn drop(&mut self) {
        self.release();
    }
}
impl disk::Sink for BlockingSink {
    fn validate(&self) -> Result<()> {
        self.disk.validate()
    }
    fn publish(&self, records: &Records, durable: bool) -> Result<()> {
        if self.first.swap(false, Ordering::SeqCst) {
            self.entered.notify_one();
            let lock = self.released.0.lock().unwrap();
            let (_held, timeout) = self
                .released
                .1
                .wait_timeout_while(lock, Duration::from_secs(5), |released| !*released)
                .unwrap();
            if timeout.timed_out() {
                return Err(Error::storage("test writer gate timed out"));
            }
        }
        self.observations
            .lock()
            .unwrap()
            .push(records["a"]["manual_unread"] == true);
        self.disk.publish(records, durable)
    }
}
#[tokio::test]
async fn cancelled_waiter_cannot_orphan_or_reorder_writes_and_reads_stay_available() {
    let root = Root::new();
    let owner = root.owner();
    let sink = Arc::new(BlockingSink {
        disk: disk::Disk {
            path: root.0.join("sessions.json"),
            ownership: owner,
        },
        entered: tokio::sync::Notify::new(),
        released: (Mutex::new(false), Condvar::new()),
        first: AtomicBool::new(true),
        observations: Mutex::new(vec![]),
    });
    let records = [(
        "a".into(),
        Arc::new(json!({"id":"a","latest_agent_event_seq":7})),
    )]
    .into();
    let registry = Registry::start(records, sink.clone(), long_window());
    let caller = registry.clone();
    let task = tokio::spawn(async move {
        caller
            .apply(
                Command::MarkUnread {
                    id: "a".into(),
                    now: "first".into(),
                },
                None,
                SaveMode::Durable,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(2), sink.entered.notified())
        .await
        .unwrap();
    task.abort();
    let _ = task.await;
    let snapshot = tokio::time::timeout(Duration::from_secs(1), registry.snapshot())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.persisted_revision, 0);
    assert_eq!(snapshot.records["a"]["manual_unread"], true);
    registry
        .apply(
            Command::MarkRead {
                id: "a".into(),
                requested: None,
                now: "second".into(),
            },
            None,
            SaveMode::Deferred,
        )
        .await
        .unwrap();
    sink.release();
    registry.shutdown().await.unwrap();
    assert_eq!(*sink.observations.lock().unwrap(), vec![true, false]);
    assert_eq!(
        disk::load(&root.0.join("sessions.json")).unwrap()["a"]["manual_unread"],
        false
    );
    assert_eq!(snapshot.records["a"]["manual_unread"], true);
}

#[tokio::test]
async fn corrupt_and_dangling_sources_fail_closed_and_missing_source_stays_missing() {
    let root = Root::new();
    let owner = root.owner();
    let path = root.0.join("sessions.json");
    for raw in ["truncated {", "[]", "{\"a\":false}"] {
        fs::write(&path, raw).unwrap();
        assert!(Registry::open(owner.clone(), long_window()).await.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), raw);
    }
    fs::remove_file(&path).unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.0.join("missing"), &path).unwrap();
        assert!(Registry::open(owner.clone(), long_window()).await.is_err());
        assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
        fs::remove_file(&path).unwrap();
    }
    let registry = Registry::open(owner, long_window()).await.unwrap();
    registry.shutdown().await.unwrap();
    assert!(!path.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn ownership_change_rejects_mutations_and_never_replaces_old_snapshot() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    registry
        .apply(insert("a"), None, SaveMode::Durable)
        .await
        .unwrap();
    let before = fs::read(root.0.join("sessions.json")).unwrap();
    let lock = root.0.join("admin/state-owner.lock");
    fs::rename(&lock, root.0.join("old-owner")).unwrap();
    fs::write(&lock, b"replacement").unwrap();
    assert_eq!(
        registry
            .apply(insert("b"), None, SaveMode::Durable)
            .await
            .unwrap_err()
            .status,
        503
    );
    assert_eq!(registry.snapshot().await.unwrap().revision, 1);
    assert_eq!(fs::read(root.0.join("sessions.json")).unwrap(), before);
    registry.shutdown().await.unwrap();
}

#[tokio::test]
async fn pending_save_lands_by_max_latency_even_with_continuous_marks() {
    let root = Root::new();
    let registry = Registry::open(
        root.owner(),
        Config {
            debounce: Duration::from_millis(100),
            max_latency: Duration::from_millis(30),
        },
    )
    .await
    .unwrap();
    registry
        .apply(insert("a"), None, SaveMode::Deferred)
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            registry
                .apply(
                    Command::MarkUnread {
                        id: "a".into(),
                        now: "now".into(),
                    },
                    None,
                    SaveMode::Deferred,
                )
                .await
                .unwrap();
            if registry.snapshot().await.unwrap().writes > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    registry.shutdown().await.unwrap();
}

#[tokio::test]
async fn bulk_preflight_failure_leaves_all_prior_records_unchanged() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    registry
        .apply(insert("a"), None, SaveMode::Deferred)
        .await
        .unwrap();
    // Represents malformed legacy identity metadata. Repair must not update a
    // valid earlier row before discovering the unaddressable later record.
    let mut snapshot = registry.snapshot().await.unwrap().records.as_ref().clone();
    snapshot.insert(
        "malformed-root-key".into(),
        Arc::new(json!({"id":"z-missing"})),
    );
    registry.shutdown().await.unwrap();
    let owner = root.owner();
    let broken = Registry::start(
        snapshot,
        Arc::new(disk::Disk {
            path: root.0.join("sessions.json"),
            ownership: owner,
        }),
        long_window(),
    );
    let before = broken.snapshot().await.unwrap();
    assert!(
        broken
            .apply(Command::RepairOrder, None, SaveMode::Deferred)
            .await
            .is_err()
    );
    let after = broken.snapshot().await.unwrap();
    assert_eq!(after.records, before.records);
    assert_eq!(after.revision, 0);
    broken.shutdown().await.unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn retargeted_configured_alias_cannot_redirect_registry_publication() {
    let first = Root::new();
    let second = Root::new();
    let parent = Root::new();
    let alias = parent.0.join("configured-root");
    std::os::unix::fs::symlink(&first.0, &alias).unwrap();
    let owner = Arc::new(ProcessOwnership::acquire(&alias).unwrap());
    fs::remove_file(&alias).unwrap();
    std::os::unix::fs::symlink(&second.0, &alias).unwrap();
    let registry = Registry::open(owner, long_window()).await.unwrap();
    registry
        .apply(insert("a"), None, SaveMode::Durable)
        .await
        .unwrap();
    registry.shutdown().await.unwrap();
    assert!(first.0.join("sessions.json").is_file());
    assert!(!second.0.join("sessions.json").exists());
}

#[tokio::test]
async fn duplicate_root_keys_keep_last_value_and_original_insertion_position() {
    let root = Root::new();
    fs::write(
        root.0.join("sessions.json"),
        r#"{"z":{"id":"z","title":"old"},"a":{"id":"a"},"z":{"id":"z","title":"last"}}"#,
    )
    .unwrap();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    let snapshot = registry.snapshot().await.unwrap();
    assert_eq!(
        snapshot
            .records
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["z", "a"]
    );
    assert_eq!(snapshot.records["z"]["title"], "last");
    registry
        .apply(Command::RemoveRecord("z".into()), None, SaveMode::Deferred)
        .await
        .unwrap();
    registry
        .apply(insert("b"), None, SaveMode::Deferred)
        .await
        .unwrap();
    registry
        .apply(insert("z"), None, SaveMode::Durable)
        .await
        .unwrap();
    registry.shutdown().await.unwrap();
    let decoded = disk::load(&root.0.join("sessions.json")).unwrap();
    assert_eq!(
        decoded.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["a", "b", "z"]
    );
}

#[tokio::test]
async fn failed_final_write_reaches_shutdown_and_preserves_original_snapshot() {
    let root = Root::new();
    let registry = Registry::open(root.owner(), long_window()).await.unwrap();
    registry
        .apply(insert("a"), None, SaveMode::Durable)
        .await
        .unwrap();
    let path = root.0.join("sessions.json");
    let prior = fs::read(&path).unwrap();
    fs::rename(&path, root.0.join("preserved.json")).unwrap();
    fs::create_dir(&path).unwrap();
    registry
        .apply(insert("b"), None, SaveMode::Deferred)
        .await
        .unwrap();
    assert!(registry.shutdown().await.is_err());
    assert_eq!(fs::read(root.0.join("preserved.json")).unwrap(), prior);
    assert!(path.is_dir());
}

#[test]
fn save_timer_defaults_aliases_precedence_and_clamps() {
    let defaults = Config::from_settings(|_| None).unwrap();
    assert_eq!(defaults.debounce, Duration::from_millis(250));
    assert_eq!(defaults.max_latency, Duration::from_secs(2));
    let settings = [
        ("ZENITHBOT_SESSIONS_SAVE_DEBOUNCE_SECONDS", "0.5"),
        ("AGENTSDOCK_SESSIONS_SAVE_DEBOUNCE_SECONDS", "0.3"),
        ("AGENTSDOCK_SESSIONS_SAVE_MAX_LATENCY_SECONDS", "-1"),
    ];
    let configured = Config::from_settings(|name| {
        settings
            .iter()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value.to_string())
    })
    .unwrap();
    assert_eq!(configured.debounce, Duration::from_millis(300));
    assert_eq!(configured.max_latency, configured.debounce);
    assert!(Config::from_settings(|_| Some("NaN".into())).is_err());
    assert!(Config::from_settings(|_| Some("invalid".into())).is_err());
}
