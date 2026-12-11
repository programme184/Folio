use agentsdock_chat::{
    journal::{NativeSequenceDecoder, last_sequence, repair_tail},
    sequence::Sequence,
};
use agentsdock_journal_scan::ScanOptions;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
static NEXT: AtomicU64 = AtomicU64::new(0);
struct Journal {
    root: PathBuf,
    path: PathBuf,
}
impl Journal {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!(
            "agentsdock-journal-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&root).unwrap();
        let path = root.join("events.jsonl");
        Self { root, path }
    }
}
impl Drop for Journal {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}
fn decoder() -> NativeSequenceDecoder {
    NativeSequenceDecoder {
        options: ScanOptions::native_import(0),
    }
}

#[test]
fn reverse_scan_and_repair_preserve_complete_records() {
    let file = Journal::new();
    let mut decoder = decoder();
    assert_eq!(
        last_sequence(&file.path, &mut decoder).unwrap(),
        Sequence::zero()
    );
    fs::write(&file.path, b"{\"seq\":8}\n{bad}\n{\"seq\":true}\n").unwrap();
    assert_eq!(
        last_sequence(&file.path, &mut decoder).unwrap().as_str(),
        "8"
    );
    let prefix = b"{\"seq\":8}\n";
    let mut raw = prefix.to_vec();
    raw.extend_from_slice(b"{\"seq\":9");
    fs::write(&file.path, &raw).unwrap();
    fs::write(file.path.with_extension("idx"), b"stale").unwrap();
    assert_eq!(repair_tail(&file.path, &mut decoder).unwrap().as_str(), "8");
    assert_eq!(fs::read(&file.path).unwrap(), prefix);
    assert!(!file.path.with_extension("idx").exists());
    fs::write(&file.path, b"{\"seq\":1267650600228229401496703205376}").unwrap();
    assert_eq!(
        repair_tail(&file.path, &mut decoder).unwrap().as_str(),
        "1267650600228229401496703205376"
    );
    assert!(fs::read(&file.path).unwrap().ends_with(b"\n"));
}

#[test]
fn reverse_scan_handles_a_record_larger_than_its_read_chunk() {
    let file = Journal::new();
    let mut raw = b"{\"seq\":17,\"payload\":{\"output\":\"".to_vec();
    raw.extend(std::iter::repeat_n(b'x', 2 * 1024 * 1024));
    raw.extend_from_slice(b"\"}}\n{bad}\n");
    fs::write(&file.path, &raw).unwrap();
    assert_eq!(
        last_sequence(&file.path, &mut decoder()).unwrap().as_str(),
        "17"
    );
}

#[test]
fn exhausted_native_budget_never_truncates_the_source() {
    let file = Journal::new();
    let raw = b"{\"seq\":7,\"text\":\"retained body\"}";
    fs::write(&file.path, raw).unwrap();
    let mut decoder = decoder();
    decoder.options.max_retained_bytes = 8;
    assert!(repair_tail(&file.path, &mut decoder).is_err());
    assert_eq!(fs::read(&file.path).unwrap(), raw);
}
