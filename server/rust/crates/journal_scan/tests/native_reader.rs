//! Native stream behavior, without a Python interpreter or adapter.
use agentsdock_journal_scan::{
    ReaderInput, ScanError, ScanInput, ScanOptions, hash_record, scan_record, scan_record_details,
};
use std::io::Cursor;

#[test]
fn canonical_sequence_metadata_keeps_last_root_key_and_full_precision() {
    let cases = [
        (
            r#"{"seq":1267650600228229401496703205376}"#,
            Some("1267650600228229401496703205376"),
        ),
        (r#"{"seq":1,"seq":2}"#, Some("2")),
        (r#"{"seq":1,"seq":true}"#, None),
        (r#"{"seq":1,"seq":"2"}"#, None),
        (r#"{"seq":1,"seq":1.0}"#, None),
        (r#"{"seq":1,"seq":{"seq":9}}"#, None),
        (r#"{"seq":0}"#, None),
        (r#"{"seq":-1}"#, None),
        (r#"{"se\u0071":8,"payload":{"seq":22}}"#, Some("8")),
        (r#"{"seq":7,"tool":NaN,"raw":"\ud800"}"#, Some("7")),
        (r#"{"seq":7,"broken":[1,]}"#, None),
        (r#"[{"seq":7}]"#, None),
    ];
    for (raw, expected) in cases {
        let bytes = format!("{raw}\n").into_bytes();
        for chunk in [1, 3, 64, 65536] {
            let mut input = ReaderInput::new(Cursor::new(&bytes), || Ok(()));
            let mut options = ScanOptions::native_import(bytes.len() as u64);
            options.chunk_bytes = chunk;
            let record = scan_record_details(&mut input, options).unwrap();
            assert_eq!(record.sequence.as_deref(), expected, "{raw}, chunk {chunk}");
        }
    }
}

#[test]
fn fixed_extent_and_partial_tail_do_not_claim_later_writes() {
    let original = b"{\"seq\":1}\n";
    let mut bytes = original.to_vec();
    bytes.extend_from_slice(b"{\"seq\":2");
    let mut input = ReaderInput::new(Cursor::new(&bytes), || Ok(()));
    let first = scan_record_details(
        &mut input,
        ScanOptions::native_import(original.len() as u64),
    )
    .unwrap();
    assert_eq!(first.sequence.as_deref(), Some("1"));
    assert_eq!(input.position().unwrap(), original.len() as u64);
    let mut options = ScanOptions::native_import(bytes.len() as u64);
    options.require_newline = false;
    let partial = scan_record_details(&mut input, options).unwrap();
    assert!(!partial.complete);
    assert!(partial.malformed);
    assert!(partial.sequence.is_none());
}

#[test]
fn hash_restores_cursor_on_truncation_and_budget_failure() {
    let mut input = ReaderInput::new(Cursor::new(b"abc".to_vec()), || Ok(()));
    input.seek(1).unwrap();
    let mut receipt = Vec::new();
    assert!(
        hash_record(&mut input, 0, 8, 2, |bytes| {
            receipt.extend_from_slice(bytes);
            Ok(())
        })
        .is_err()
    );
    assert_eq!(input.position().unwrap(), 1);
    assert_eq!(receipt, b"abc");
    let mut checks = 0;
    let mut input = ReaderInput::new(Cursor::new(b"abc".to_vec()), || {
        checks += 1;
        if checks > 1 {
            Err(ScanError::Budget("cancelled".into()))
        } else {
            Ok(())
        }
    });
    input.seek(2).unwrap();
    let error = hash_record(&mut input, 0, 3, 1, |_| Ok(())).unwrap_err();
    assert!(matches!(error, ScanError::Budget(_)));
    assert_eq!(input.position().unwrap(), 2);
}

#[test]
fn opaque_projection_is_bounded_for_a_native_stream() {
    let mut bytes = b"{\"seq\":9,\"payload\":{\"output\":\"".to_vec();
    bytes.extend(std::iter::repeat_n(b'x', 4 * 1024 * 1024));
    bytes.extend_from_slice(b"\"},\"text\":\"visible\"}\n");
    let mut input = ReaderInput::new(Cursor::new(&bytes), || Ok(()));
    let mut options = ScanOptions::native_import(bytes.len() as u64);
    options.max_retained_bytes = 4096;
    let (projected, offset, complete, _, malformed) = scan_record(&mut input, options).unwrap();
    let projected = projected.unwrap();
    assert!(projected.len() < 256);
    let value: serde_json::Value = serde_json::from_slice(&projected).unwrap();
    assert!(value["payload"]["output"].is_null());
    assert_eq!(value["text"], "visible");
    assert_eq!(offset, bytes.len() as u64);
    assert!(complete);
    assert!(!malformed);
}
