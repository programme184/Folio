use super::super::{
    disk::{Disk, Sink},
    tests::Root,
};
use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};
fn state() -> Records {
    [("z".into(),Arc::new(json!({"id":"z","provider_jobs_access":"blocked","private":{"$serde_json::private::Number":"123"}}))),("a".into(),Arc::new(json!({"id":"a"})))].into()
}
struct Fault<'a> {
    disk: &'a Disk,
    intent_writes: AtomicUsize,
    fail_commit: bool,
    commit_published: bool,
    fail_snapshot: bool,
    snapshot_published: bool,
    fail_cleanup: bool,
    fail_enqueue: bool,
    enqueue_published: bool,
}
impl Io for Fault<'_> {
    fn enqueue_cleanup(&self, effects: &[Ticket]) -> Result<()> {
        if self.fail_enqueue && !effects.is_empty() {
            if self.enqueue_published {
                self.disk.enqueue_cleanup(effects)?;
            }
            Err(Error::storage("injected cleanup publication failure"))
        } else {
            self.disk.enqueue_cleanup(effects)
        }
    }
    fn snapshot(&self) -> Result<Option<Vec<u8>>> {
        self.disk.snapshot()
    }
    fn intent(&self) -> Result<Option<Vec<u8>>> {
        self.disk.intent()
    }
    fn write_intent(&self, bytes: &[u8]) -> Result<()> {
        let count = self.intent_writes.fetch_add(1, Ordering::SeqCst);
        if count == 1 && self.fail_commit {
            if self.commit_published {
                self.disk.write_intent(bytes)?;
            }
            return Err(Error::storage("injected commit decision failure"));
        }
        self.disk.write_intent(bytes)
    }
    fn write_snapshot(&self, bytes: &[u8]) -> Result<()> {
        if self.fail_snapshot {
            if self.snapshot_published {
                self.disk.write_snapshot(bytes)?;
            }
            return Err(Error::storage("injected snapshot failure"));
        }
        self.disk.write_snapshot(bytes)
    }
    fn remove_snapshot(&self) -> Result<()> {
        self.disk.remove_snapshot()
    }
    fn clear_intent(&self) -> Result<()> {
        if self.fail_cleanup {
            Err(Error::storage("injected cleanup failure"))
        } else {
            self.disk.clear_intent()
        }
    }
}
fn fault(disk: &Disk) -> Fault<'_> {
    Fault {
        disk,
        intent_writes: AtomicUsize::new(0),
        fail_commit: false,
        commit_published: false,
        fail_snapshot: false,
        snapshot_published: false,
        fail_cleanup: false,
        fail_enqueue: false,
        enqueue_published: false,
    }
}
#[test]
fn committed_retirement_replays_outbox_before_clearing_its_recovery_record() {
    for published in [false, true] {
        let root = Root::new();
        let disk = Disk::new(root.0.join("sessions.json"), root.owner());
        let before = state();
        disk.publish(&before, true).unwrap();
        let mut after = before.clone();
        after.shift_remove("z");
        let mut io = fault(&disk);
        io.fail_enqueue = true;
        io.enqueue_published = published;
        assert!(matches!(
            transact_cleanup(&io, &before, &after, &["z".into()]),
            Outcome::Committed {
                cleanup_pending: true
            }
        ));
        assert!(disk.intent().unwrap().is_some());
        assert_eq!(disk.recover().unwrap(), after);
        assert_eq!(disk.reserved().len(), 1);
        assert!(disk.intent().unwrap().is_none());
        assert_eq!(disk.drain_cleanup(&after).unwrap()["completed"], 1);
    }
}
#[test]
fn uncertain_retirement_uses_the_actual_durable_decision_before_enqueuing() {
    for published in [false, true] {
        let root = Root::new();
        let disk = Disk::new(root.0.join("sessions.json"), root.owner());
        let before = state();
        disk.publish(&before, true).unwrap();
        let mut after = before.clone();
        after.shift_remove("z");
        let mut io = fault(&disk);
        io.fail_commit = true;
        io.commit_published = published;
        assert!(matches!(
            transact_cleanup(&io, &before, &after, &["z".into()]),
            Outcome::Uncertain(_)
        ));
        assert_eq!(
            disk.recover().unwrap(),
            if published { after } else { before }
        );
        assert_eq!(disk.reserved().len(), usize::from(published));
    }
}
#[test]
fn durable_commit_and_delta_undo_retain_order_unknown_fields_and_private_keys() {
    let root = Root::new();
    let disk = Disk::new(root.0.join("sessions.json"), root.owner());
    let before = state();
    disk.publish(&before, true).unwrap();
    let mut after = before.clone();
    Arc::make_mut(after.get_mut("z").unwrap())["provider_jobs_access"] = json!("full");
    assert!(matches!(
        transact(&disk, &before, &after),
        Outcome::Committed {
            cleanup_pending: false
        }
    ));
    assert_eq!(disk.recover().unwrap(), after);
    assert!(disk.intent().unwrap().is_none());
    let bytes = encode(&after).unwrap();
    let intent = Intent::prepare(&before, &after, Some(&encode(&before).unwrap()), &bytes).unwrap();
    assert_eq!(intent.undo.len(), 1);
    let decoded = Intent::parse(&intent.bytes().unwrap()).unwrap();
    let restored = decoded.restore(&bytes).unwrap();
    assert_eq!(restored, before);
    assert_eq!(
        restored.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["z", "a"]
    );
    assert!(restored["z"]["private"].is_object());
}
#[test]
fn snapshot_failure_with_or_without_publication_recovers_before_state() {
    for published in [false, true] {
        let root = Root::new();
        let disk = Disk::new(root.0.join("sessions.json"), root.owner());
        let before = state();
        disk.publish(&before, true).unwrap();
        let mut after = before.clone();
        after.shift_remove("z");
        let mut io = fault(&disk);
        io.fail_snapshot = true;
        io.snapshot_published = published;
        let outcome = transact(&io, &before, &after);
        // If publication happened, this fault also prevents the first rollback;
        // the prepared intent survives for an independent recovery attempt.
        assert!(matches!(outcome, Outcome::Aborted { .. }));
        assert_eq!(disk.recover().unwrap(), before);
    }
}
#[test]
fn failed_decision_is_explicitly_uncertain_and_actual_published_decision_controls_recovery() {
    for published in [false, true] {
        let root = Root::new();
        let disk = Disk::new(root.0.join("sessions.json"), root.owner());
        let before = state();
        disk.publish(&before, true).unwrap();
        let mut after = before.clone();
        after.shift_remove("z");
        let mut io = fault(&disk);
        io.fail_commit = true;
        io.commit_published = published;
        assert!(matches!(
            transact(&io, &before, &after),
            Outcome::Uncertain(_)
        ));
        assert!(disk.intent().unwrap().is_some());
        assert_eq!(
            disk.recover().unwrap(),
            if published { after } else { before }
        );
    }
}
#[test]
fn failed_cleanup_cannot_roll_back_acknowledged_commits() {
    let root = Root::new();
    let disk = Disk::new(root.0.join("sessions.json"), root.owner());
    let before = state();
    disk.publish(&before, true).unwrap();
    let after = Records::new();
    let mut io = fault(&disk);
    io.fail_cleanup = true;
    assert!(matches!(
        transact(&io, &before, &after),
        Outcome::Committed {
            cleanup_pending: true
        }
    ));
    assert!(disk.publish(&before, false).is_err());
    assert_eq!(disk.recover().unwrap(), after);
}
#[test]
fn prepared_recovery_restores_absence_and_conflicts_preserve_external_work() {
    let root = Root::new();
    let disk = Disk::new(root.0.join("sessions.json"), root.owner());
    let before = Records::new();
    let after = state();
    let mut io = fault(&disk);
    io.fail_commit = true;
    assert!(matches!(
        transact(&io, &before, &after),
        Outcome::Uncertain(_)
    ));
    assert!(disk.path.exists());
    assert!(disk.recover().unwrap().is_empty());
    assert!(!disk.path.exists());
    disk.publish(&after, true).unwrap();
    let mut io = fault(&disk);
    io.fail_commit = true;
    assert!(matches!(
        transact(&io, &after, &before),
        Outcome::Uncertain(_)
    ));
    let external = b"{\"external\":{\"id\":\"external\"}}";
    std::fs::write(&disk.path, external).unwrap();
    assert!(disk.recover().is_err());
    assert_eq!(std::fs::read(&disk.path).unwrap(), external);
}

#[test]
fn rejects_malformed_and_unsafe_intents_without_replacing_source() {
    let root = Root::new();
    let disk = Disk::new(root.0.join("sessions.json"), root.owner());
    let before = state();
    disk.publish(&before, true).unwrap();
    let raw = std::fs::read(&disk.path).unwrap();
    let intent = disk.ownership.state_directory().join("admin").join(NAME);
    std::fs::write(&intent, b"{broken").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&intent, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    assert!(disk.recover().is_err());
    assert_eq!(std::fs::read(&disk.path).unwrap(), raw);
    #[cfg(unix)]
    {
        std::fs::remove_file(&intent).unwrap();
        std::os::unix::fs::symlink(&disk.path, &intent).unwrap();
        assert!(disk.recover().is_err());
        assert_eq!(std::fs::read(&disk.path).unwrap(), raw);
    }
}

struct CrashIo<'a> {
    disk: &'a Disk,
    phase: String,
}
impl CrashIo<'_> {
    fn gate(&self, phase: &str) {
        if self.phase != phase {
            return;
        }
        std::fs::write(self.disk.path.parent().unwrap().join("checkpoint"), phase).unwrap();
        loop {
            std::thread::park();
        }
    }
}
impl Io for CrashIo<'_> {
    fn enqueue_cleanup(&self, effects: &[Ticket]) -> Result<()> {
        self.disk.enqueue_cleanup(effects)?;
        if !effects.is_empty() {
            self.gate("outbox");
        }
        Ok(())
    }
    fn snapshot(&self) -> Result<Option<Vec<u8>>> {
        self.disk.snapshot()
    }
    fn intent(&self) -> Result<Option<Vec<u8>>> {
        self.disk.intent()
    }
    fn write_intent(&self, bytes: &[u8]) -> Result<()> {
        self.disk.write_intent(bytes)?;
        let intent = Intent::parse(bytes)?;
        self.gate(if intent.committed {
            "committed"
        } else {
            "prepared"
        });
        Ok(())
    }
    fn write_snapshot(&self, bytes: &[u8]) -> Result<()> {
        self.disk.write_snapshot(bytes)?;
        self.gate("snapshot");
        Ok(())
    }
    fn remove_snapshot(&self) -> Result<()> {
        self.disk.remove_snapshot()
    }
    fn clear_intent(&self) -> Result<()> {
        self.disk.clear_intent()?;
        self.gate("cleanup");
        Ok(())
    }
}
#[test]
fn crash_fixture_worker() {
    let Some(root) = std::env::var_os("AGENTSDOCK_TEST_CRASH_FIXTURE") else {
        return;
    };
    let root = std::path::PathBuf::from(root);
    assert!(root.join(".native-crash-fixture").is_file());
    let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&root).unwrap());
    let disk = Disk::new(root.join("sessions.json"), owner);
    let before = disk.recover().unwrap();
    let mut after = before.clone();
    let retirement = std::env::var_os("AGENTSDOCK_TEST_CRASH_RETIREMENT").is_some();
    if retirement {
        after.shift_remove("z");
    } else {
        Arc::make_mut(after.get_mut("z").unwrap())["provider_jobs_access"] = json!("full");
    }
    let io = CrashIo {
        disk: &disk,
        phase: std::env::var("AGENTSDOCK_TEST_CRASH_PHASE").unwrap(),
    };
    let _ = if retirement {
        transact_cleanup(&io, &before, &after, &["z".into()])
    } else {
        transact(&io, &before, &after)
    };
    panic!("fixture did not reach requested checkpoint");
}
#[cfg(unix)]
#[test]
fn real_killed_retirements_recover_the_outbox_and_never_clean_aborted_records() {
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    for phase in ["prepared", "snapshot", "committed", "outbox", "cleanup"] {
        let root = Root::new();
        fs_fixture(&root.0);
        let log = std::fs::File::create(root.0.join("child.log")).unwrap();
        let mut child = Child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "registry::journal::tests::crash_fixture_worker",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env("PATH", "/nonexistent")
                .env("HOME", &root.0)
                .env("AGENTSDOCK_TEST_CRASH_FIXTURE", &root.0)
                .env("AGENTSDOCK_TEST_CRASH_PHASE", phase)
                .env("AGENTSDOCK_TEST_CRASH_RETIREMENT", "1")
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        let started = std::time::Instant::now();
        while !root.0.join("checkpoint").exists() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "checkpoint missing: {}",
                std::fs::read_to_string(root.0.join("child.log")).unwrap()
            );
            assert!(child.0.try_wait().unwrap().is_none());
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let disk = Disk::new(root.0.join("sessions.json"), root.owner());
        let recovered = disk.recover().unwrap();
        let committed = ["committed", "outbox", "cleanup"].contains(&phase);
        assert_eq!(!recovered.contains_key("z"), committed, "{phase}");
        assert_eq!(disk.reserved().len(), usize::from(committed));
        assert!(root.0.join("files/owned/body").exists());
        assert_eq!(
            disk.drain_cleanup(&recovered).unwrap()["completed"],
            usize::from(committed)
        );
        assert_eq!(root.0.join("files/owned/body").exists(), !committed);
        assert!(root.0.join("files/peer/body").exists());
    }
    fn fs_fixture(root: &std::path::Path) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(root.join(".native-crash-fixture"), b"fixture").unwrap();
        std::fs::write(root.join("sessions.json"), encode(&state()).unwrap()).unwrap();
        std::fs::create_dir(root.join("files")).unwrap();
        std::fs::set_permissions(root.join("files"), std::fs::Permissions::from_mode(0o700))
            .unwrap();
        for (file, id) in [("owned", "z"), ("peer", "a")] {
            let path = root.join("files").join(file);
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("body"), b"preserve").unwrap();
            std::fs::write(path.join("meta.json"), json!({"session_id":id}).to_string()).unwrap();
        }
    }
}
#[cfg(unix)]
#[test]
fn real_process_kills_at_durable_boundaries_recover_the_recorded_decision() {
    struct Child(std::process::Child);
    impl Drop for Child {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    for phase in ["prepared", "snapshot", "committed", "cleanup"] {
        let root = Root::new();
        std::fs::write(root.0.join(".native-crash-fixture"), b"fixture").unwrap();
        std::fs::write(root.0.join("sessions.json"), encode(&state()).unwrap()).unwrap();
        let log = std::fs::File::create(root.0.join("child.log")).unwrap();
        let mut child = Child(
            std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "registry::journal::tests::crash_fixture_worker",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env_clear()
                .env("PATH", "/nonexistent")
                .env("HOME", &root.0)
                .env("AGENTSDOCK_TEST_CRASH_FIXTURE", &root.0)
                .env("AGENTSDOCK_TEST_CRASH_PHASE", phase)
                .stdout(log.try_clone().unwrap())
                .stderr(log)
                .spawn()
                .unwrap(),
        );
        let started = std::time::Instant::now();
        while !root.0.join("checkpoint").exists() {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(10),
                "checkpoint not reached: {}",
                std::fs::read_to_string(root.0.join("child.log")).unwrap()
            );
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "fixture exited before checkpoint"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let disk = Disk::new(root.0.join("sessions.json"), root.owner());
        let recovered = disk.recover().unwrap();
        assert_eq!(
            recovered["z"]["provider_jobs_access"],
            if ["committed", "cleanup"].contains(&phase) {
                "full"
            } else {
                "blocked"
            },
            "{phase}"
        );
        assert!(disk.intent().unwrap().is_none());
        assert!(recovered["z"]["private"].is_object());
    }
}

#[test]
fn recovery_preserves_root_order_when_identical_record_pointers_are_moved() {
    let before = state();
    let mut after = before.clone();
    let row = after.shift_remove("z").unwrap();
    after.insert("z".into(), row);
    let raw = encode(&before).unwrap();
    let bytes = encode(&after).unwrap();
    let intent = Intent::prepare(&before, &after, Some(&raw), &bytes).unwrap();
    assert!(intent.undo.is_empty());
    let intent = Intent::parse(&intent.bytes().unwrap()).unwrap();
    let restored = intent.restore(&bytes).unwrap();
    assert_eq!(
        restored.keys().map(String::as_str).collect::<Vec<_>>(),
        vec!["z", "a"]
    );
}
#[test]
fn no_op_prepared_transaction_restores_a_previously_missing_snapshot() {
    let root = Root::new();
    let disk = Disk::new(root.0.join("sessions.json"), root.owner());
    let mut io = fault(&disk);
    io.fail_commit = true;
    assert!(matches!(
        transact(&io, &Records::new(), &Records::new()),
        Outcome::Uncertain(_)
    ));
    assert!(disk.path.exists());
    assert!(disk.recover().unwrap().is_empty());
    assert!(!disk.path.exists());
}
