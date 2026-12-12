use super::*;
use agentsdock_storage::private_directory::Directory;
pub(super) fn catalog(
    root: &Directory,
    cache: &mut Cache,
    subject: Option<&Subject>,
    now: f64,
) -> Result<Value> {
    let cached = subject
        .map(|subject| {
            cache
                .catalogs
                .get(&subject.key())
                .cloned()
                .unwrap_or_else(|| catalog::saved(root, cache, subject))
        })
        .unwrap_or_else(|| json!({}));
    let mut capabilities = serde_json::Map::new();
    if let Some(rows) = cached["models"].as_array() {
        for row in rows {
            let model = row["value"].as_str().ok_or_else(unavailable)?;
            capabilities.insert(
                model.into(),
                model_capability(&cached["model_capabilities"][model]),
            );
        }
    }
    if let Some(subject) = subject {
        if let Some(observations) = cache.observations.get(&subject.key()) {
            for (model, evidence) in observations {
                let mut merged = capabilities
                    .get(model)
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                merged.extend(evidence.as_object().expect("observed capability").clone());
                capabilities.insert(model.clone(), model_capability(&Value::Object(merged)));
            }
        }
        for (model, supported) in summary::saved(root, cache, subject) {
            let mut merged = capabilities
                .get(&model)
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            merged.insert("reasoning_summary_supported".into(), json!(supported));
            capabilities.insert(model, model_capability(&Value::Object(merged)));
        }
        if let Some(model) = subject.input.model() {
            capabilities
                .entry(model)
                .or_insert_with(|| model_capability(&Value::Null));
        }
    }
    let fetched = match &cached["fetched_at"] {
        Value::Bool(value) => Some(u8::from(*value) as f64),
        Value::Number(value) => value.as_f64(),
        _ => Some(0.0),
    };
    let fresh = fetched.is_some_and(|fetched| {
        let age = now - fetched;
        (0.0..300.0).contains(&age)
    });
    let efforts = capabilities
        .iter()
        .map(|(model, capability)| {
            let efforts = policy::EFFORTS
                .iter()
                .filter(|(effort, _)| {
                    capability["reasoning_efforts"]
                        .as_array()
                        .is_some_and(|values| values.iter().any(|value| value == effort))
                })
                .map(|(value, label)| json!({"value":value,"label":label}))
                .collect::<Vec<_>>();
            (model.clone(), json!(efforts))
        })
        .collect::<serde_json::Map<_, _>>();
    Ok(
        json!({"models":cached.get("models").cloned().unwrap_or_else(||json!([])),"efforts":[],"model_efforts":efforts,"model_capabilities":capabilities,
        "default_model":subject.and_then(|subject|subject.input.model()).unwrap_or(""),"default_effort":"",
        "discovery_status":if fresh{cached.get("discovery_status").cloned().unwrap_or_else(||json!("unavailable"))}else{json!("unavailable")} }),
    )
}
