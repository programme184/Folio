use super::*;

#[test]
fn explicit_credentials_cannot_be_sent_to_another_protocol() {
    let mut v = json!({"base_url":"https://example.invalid","model":"alpha","expected_revision":0,
        "protocol":"anthropic","auth_header":"x-api-key","api_key":"test"});
    assert!(endpoint("claude", &mut v).is_ok());
    assert!(endpoint("gemini", &mut v).is_err());
    v["protocol"] = json!("responses");
    assert!(endpoint("opencode", &mut v).is_err());
    v["protocol"] = json!("cursor");
    v["auth_header"] = json!("bearer");
    assert!(endpoint("cursor", &mut v).is_err());
    v["base_url"] = json!("https://api2.cursor.sh");
    assert!(endpoint("cursor", &mut v).is_ok());
}

#[test]
fn revision_rejects_non_integer_and_unsafe_js_numbers() {
    for invalid in [
        json!(true),
        json!(-1),
        json!(1.5),
        json!("1"),
        json!(9007199254740991u64),
    ] {
        assert!(revision(&invalid).is_err())
    }
    assert_eq!(revision(&json!(0)).ok(), Some(0));
}

#[test]
fn cached_checks_follow_only_default_changes_and_expire() {
    let mut cache = Cache::default();
    let models = json!({"discovery_status":"ready","models":[{"value":"alpha","label":"Alpha"}]});
    let offline = json!({"discovery_status":"unavailable","models":[]});
    cache.remember(1, models.clone());
    cache
        .checks
        .push_back((1, "alpha".into(), Instant::now(), "model_unavailable"));
    cache.carry(1);
    let carried = cache.remember(2, offline.clone());
    assert_eq!(carried["models"][0]["locked"], true);
    assert_eq!(carried["discovery_status"], "unavailable");
    assert!(cache.remember(3, models)["models"][0]["locked"].is_null());
    cache.checks.back_mut().unwrap().2 -= Duration::from_secs(301);
    assert!(cache.remember(2, offline)["models"][0]["locked"].is_null());
}
