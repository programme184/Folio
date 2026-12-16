#![cfg(unix)]
use agentsdock_chat::writer::Writer;
use agentsdock_lifecycle::ProcessOwnership;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
    path::PathBuf,
    sync::Arc,
};

struct State {
    root: tempfile::TempDir,
    owner: Arc<ProcessOwnership>,
}
impl State {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let owner = Arc::new(ProcessOwnership::acquire(root.path()).unwrap());
        Self { root, owner }
    }
    fn writer(&self) -> Writer {
        Writer::open(self.owner.clone(), "chat").unwrap()
    }
    fn path(&self) -> PathBuf {
        self.root.path().join("sessions/chat/events.jsonl")
    }
    fn fixture(&self, bytes: &[u8]) {
        drop(self.writer());
        fs::write(self.path(), bytes).unwrap();
    }
}
fn event(kind: &str) -> Value {
    json!({"id":"event-1","ts":"2030-01-01T00:00:00Z","type":kind})
}
fn line(seq: u64) -> Vec<u8> {
    let mut event = event("assistant_text");
    event["seq"] = json!(seq);
    event["session_id"] = json!("chat");
    let mut bytes = serde_json::to_vec(&event).unwrap();
    bytes.push(b'\n');
    bytes
}

#[test]
fn durable_receipts_resume_without_rewriting_prior_history_and_lock_one_owner() {
    let state = State::new();
    let mut writer = state.writer();
    assert!(Writer::open(state.owner.clone(), "chat").is_err());
    let events = writer
        .append(vec![event("turn_started"), event("assistant_text")])
        .unwrap();
    assert_eq!(events[0]["seq"], 1);
    assert_eq!(events[1]["seq"], 2);
    assert_eq!(events[0]["session_id"], "chat");
    let prefix = fs::read(state.path()).unwrap();
    drop(writer);
    let mut writer = state.writer();
    assert_eq!(writer.sequence().as_str(), "2");
    assert_eq!(
        writer.append(vec![event("turn_completed")]).unwrap()[0]["seq"],
        3
    );
    let bytes = fs::read(state.path()).unwrap();
    assert!(bytes.starts_with(&prefix));
    assert_eq!(
        bytes
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .count(),
        3
    );
}

#[test]
fn recovery_repairs_only_a_proven_crash_tail() {
    for tail in [b"{\"seq\":".as_slice(), b"{\"text\":\"\xe4\xb8".as_slice()] {
        let state = State::new();
        let prefix = line(1);
        let bytes = [prefix.as_slice(), tail].concat();
        state.fixture(&bytes);
        let mut writer = state.writer();
        assert_eq!(writer.sequence().as_str(), "1");
        assert_eq!(fs::read(state.path()).unwrap(), prefix);
        assert_eq!(
            writer.append(vec![event("turn_completed")]).unwrap()[0]["seq"],
            2
        );
    }
    let state = State::new();
    let mut bytes = line(1);
    bytes.pop();
    state.fixture(&bytes);
    assert_eq!(state.writer().sequence().as_str(), "1");
    assert_eq!(fs::read(state.path()).unwrap(), line(1));
}

#[test]
fn corruption_wrong_owner_and_sequence_conflicts_preserve_bytes() {
    for bytes in [
        b"not-json".to_vec(),
        b"{broken}\n".to_vec(),
        line(2),
        line(1).into_iter().chain(line(1)).collect(),
        String::from_utf8(line(1))
            .unwrap()
            .replace("\"chat\"", "\"foreign\"")
            .into_bytes(),
    ] {
        let state = State::new();
        state.fixture(&bytes);
        assert!(Writer::open(state.owner.clone(), "chat").is_err());
        assert_eq!(fs::read(state.path()).unwrap(), bytes);
    }
}

#[test]
fn replacement_symlink_hardlink_and_in_place_mutation_never_receive_an_append() {
    for mode in ["replacement", "symlink", "hardlink", "mutation"] {
        let state = State::new();
        let mut writer = state.writer();
        writer.append(vec![event("turn_started")]).unwrap();
        let path = state.path();
        let original = fs::read(&path).unwrap();
        let target = state.root.path().join("preserved");
        fs::write(&target, &original).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        if mode == "mutation" {
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            file.write_all(b"{}").unwrap();
        } else {
            fs::remove_file(&path).unwrap();
            match mode {
                "replacement" => {
                    fs::copy(&target, &path).unwrap();
                }
                "symlink" => symlink(&target, &path).unwrap(),
                "hardlink" => fs::hard_link(&target, &path).unwrap(),
                _ => unreachable!(),
            }
        }
        let before = fs::read(&path).unwrap();
        assert!(writer.append(vec![event("assistant_text")]).is_err());
        assert!(writer.append(vec![event("turn_completed")]).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(fs::read(&target).unwrap(), original);
    }
}

#[test]
fn rejected_payloads_are_bounded_and_cannot_override_envelopes_or_advance_sequence() {
    let state = State::new();
    let mut writer = state.writer();
    for bad in [
        json!({"id":"e","ts":"t","type":"assistant_text","seq":2}),
        json!({"id":"e","ts":"t","type":"assistant_text","session_id":"foreign"}),
        json!({"id":"e","ts":"t","type":"assistant_text","text":"x".repeat(16*1024*1024)}),
        json!({}),
    ] {
        assert!(writer.append(vec![bad]).is_err());
        assert_eq!(writer.sequence().as_str(), "0");
        assert!(fs::read(state.path()).unwrap().is_empty());
    }
    assert_eq!(
        writer.append(vec![event("turn_started")]).unwrap()[0]["seq"],
        1
    );
}

#[test]
fn opening_unsafe_leaves_never_writes_or_blocks_on_fifo() {
    for mode in ["fifo", "permissions", "symlink", "hardlink"] {
        let state = State::new();
        state.fixture(&line(1));
        let path = state.path();
        let target = state.root.path().join("untouched");
        fs::write(&target, line(1)).unwrap();
        fs::set_permissions(&target, fs::Permissions::from_mode(0o600)).unwrap();
        if mode == "permissions" {
            fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
            match mode {
                "fifo" => {
                    use std::os::unix::ffi::OsStrExt;
                    let name = std::ffi::CString::new(path.as_os_str().as_bytes()).unwrap();
                    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
                }
                "symlink" => symlink(&target, &path).unwrap(),
                "hardlink" => fs::hard_link(&target, &path).unwrap(),
                _ => unreachable!(),
            }
        }
        assert!(Writer::open(state.owner.clone(), "chat").is_err());
        assert_eq!(fs::read(target).unwrap(), line(1));
    }
}
