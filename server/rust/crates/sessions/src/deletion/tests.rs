use super::*;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};
static NEXT: AtomicU64 = AtomicU64::new(0);
pub(crate) struct Root(pub(crate) PathBuf);
impl Root {
    pub(crate) fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "native-deletion-{}-{}",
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
}
impl Drop for Root {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
pub(crate) fn deleted_routes() -> Vec<Value> {
    vec![
        json!({"route_id":format!("route_{}","1".repeat(32)),"pair_id":format!("pair_{}","1".repeat(32)),"paired_route_id":format!("route_{}","2".repeat(32)),"target_session_id":"peer","alias":"peer","revision":format!("rev_{}","a".repeat(32)),"actions":["instruction"]}),
    ]
}
pub(crate) fn peer_observations() -> Value {
    json!({"peer":{"routes":[{"route_id":format!("route_{}","2".repeat(32)),"pair_id":format!("pair_{}","1".repeat(32)),"paired_route_id":format!("route_{}","1".repeat(32)),"target_session_id":"deleted","alias":"deleted","revision":format!("rev_{}","a".repeat(32)),"actions":["instruction"]}],"revoked":[],"audit":[]}})
}
pub(crate) fn request() -> pairs::Request {
    pairs::Request {
        audits: [(
            "peer".into(),
            pairs::AuditObservation {
                stored: Value::Null,
                normalized: vec![],
            },
        )]
        .into_iter()
        .collect(),
        audit_ids: vec![json!(format!("audit_{}", "f".repeat(32)))],
        now: "now".into(),
        audit_limit: 64,
    }
}
#[test]
fn exact_pair_is_retired_and_an_unrelated_reverse_route_is_preserved() {
    let input = request();
    let mut peers = peer_observations();
    peers["peer"]["routes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"route_id":"unrelated","target_session_id":"other"}));
    let members = pairs::discover(&deleted_routes(), "deleted", &peers).unwrap();
    let changes = pairs::plan(
        &members,
        &peers,
        &input.audit_ids,
        &input.now,
        input.audit_limit,
    )
    .unwrap();
    let mut peer = json!({"private":"retain"});
    changes["peer"].apply(&mut peer).unwrap();
    assert_eq!(
        peer["provider_cross_chat_routes"],
        json!([{"route_id":"unrelated","target_session_id":"other"}])
    );
    assert_eq!(
        peer["_revoked_provider_cross_chat_route_ids"],
        json!([format!("route_{}", "2".repeat(32))])
    );
    assert_eq!(
        peer["provider_cross_chat_route_audit"][0]["event"],
        "deleted"
    );
    assert_eq!(peer["private"], "retain");
    peers["peer"]["routes"][0]["pair_id"] = json!(format!("pair_{}", "9".repeat(32)));
    assert!(
        pairs::discover(&deleted_routes(), "deleted", &peers)
            .unwrap()
            .is_empty()
    );
}
#[test]
fn invalid_journal_and_audit_allocation_fail_before_effects() {
    let mut peers = peer_observations();
    peers["peer"]["revoked"] = Value::Null;
    assert!(matches!(
        pairs::discover(&deleted_routes(), "deleted", &peers),
        Err(crate::Error::Rule(503, _))
    ));
    let peers = peer_observations();
    let members = pairs::discover(&deleted_routes(), "deleted", &peers).unwrap();
    assert!(pairs::plan(&members, &peers, &[], "now", 64).is_err());
    assert!(pairs::plan(&members, &peers, &[json!("bad-audit")], "now", 64).is_err());
}
#[cfg(unix)]
#[test]
fn rooted_cleanup_never_follows_directory_or_metadata_symlinks() {
    use std::os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    };
    let root = Root::new();
    let files_root = root.0.join("files");
    fs::create_dir(&files_root).unwrap();
    fs::set_permissions(&files_root, fs::Permissions::from_mode(0o700)).unwrap();
    let outside = root.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "preserve").unwrap();
    for (key, owner) in [("owned", "deleted"), ("other", "peer"), ("ownerless", "")] {
        let entry = files_root.join(key);
        fs::create_dir(&entry).unwrap();
        fs::write(
            entry.join("meta.json"),
            json!({"session_id":owner}).to_string(),
        )
        .unwrap();
        fs::write(entry.join("body"), "data").unwrap();
    }
    symlink(&outside, files_root.join("linked")).unwrap();
    symlink(&outside, files_root.join("owned/external")).unwrap();
    let ambiguous = files_root.join("metadata-link");
    fs::create_dir(&ambiguous).unwrap();
    fs::write(
        outside.join("meta.json"),
        json!({"session_id":"deleted"}).to_string(),
    )
    .unwrap();
    symlink(outside.join("meta.json"), ambiguous.join("meta.json")).unwrap();
    let fifo = files_root.join("fifo");
    fs::create_dir(&fifo).unwrap();
    let fifo_path = std::ffi::CString::new(fifo.join("meta.json").as_os_str().as_bytes()).unwrap();
    // SAFETY: a terminated disposable fixture path, with no existing file.
    assert_eq!(unsafe { libc::mkfifo(fifo_path.as_ptr(), 0o600) }, 0);
    let report = files::owned_files(&files_root, "deleted").unwrap();
    assert_eq!(report.removed, 1);
    assert!(report.failures.is_empty());
    assert_eq!(
        fs::read_to_string(outside.join("keep")).unwrap(),
        "preserve"
    );
    assert!(ambiguous.exists());
    assert!(fifo.exists());
    assert!(files_root.join("other/body").exists());
    assert!(files_root.join("ownerless/body").exists());
    assert!(files_root.join("linked").is_symlink());
    assert_eq!(
        files::owned_files(&files_root, "deleted").unwrap().removed,
        0
    );
    assert!(files::owned_files(&files_root, "../outside").is_err());
}
#[cfg(unix)]
#[test]
fn local_roots_remove_only_the_named_chat_and_keep_external_targets() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let root = Root::new();
    let outside = root.0.join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "preserve").unwrap();
    for category in ["sessions", "code_diffs"] {
        let parent = root.0.join(category);
        fs::create_dir(&parent).unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o700)).unwrap();
        for id in ["deleted", "peer"] {
            let path = parent.join(id);
            fs::create_dir(&path).unwrap();
            fs::write(path.join("body"), "data").unwrap();
        }
        symlink(&outside, parent.join("deleted/link")).unwrap();
    }
    assert_eq!(files::local_roots(&root.0, "deleted").unwrap().removed, 2);
    assert_eq!(files::local_roots(&root.0, "deleted").unwrap().removed, 0);
    assert!(root.0.join("sessions/peer/body").exists());
    assert!(root.0.join("code_diffs/peer/body").exists());
    assert!(outside.join("keep").exists());
    assert!(files::local_roots(&root.0, "..").is_err());
}
