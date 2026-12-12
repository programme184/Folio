use super::*;
use agentsdock_storage::private_directory::Directory;
fn label(value: &Value, model: &str) -> String {
    value
        .as_str()
        .map(super::super::trim)
        .filter(|value| {
            !value.is_empty()
                && value.chars().count() <= 160
                && value.chars().all(|c| c as u32 >= 32 && c != '\x7f')
        })
        .unwrap_or(model)
        .into()
}
pub(super) fn models(value: &Value) -> Result<Vec<Value>> {
    let rows = value
        .as_array()
        .filter(|rows| rows.len() <= 512)
        .ok_or_else(unavailable)?;
    let mut ids = std::collections::BTreeSet::new();
    rows.iter()
        .map(|row| {
            if !row.is_object() {
                return Err(unavailable());
            }
            let model = super::super::endpoint::model(&row["value"])?;
            if !ids.insert(model.clone()) {
                return Err(unavailable());
            }
            Ok(json!({"value":model,"label":label(&row["label"],&model)}))
        })
        .collect()
}
fn load(root: &Directory, subject: &Subject) -> Result<Value> {
    let id = subject.credential_id().ok_or_else(unavailable)?;
    let Some(bytes) = codec::read(
        root,
        &format!("model-catalog-{id}.json"),
        codec::CATALOG_LIMIT,
    )?
    else {
        return Ok(json!({}));
    };
    let record = codec::object(&bytes)?;
    let catalog = &record["catalog"];
    if !codec::valid(&record, subject)
        || !catalog.is_object()
        || !catalog["model_capabilities"].is_object()
    {
        return Err(unavailable());
    }
    let models = models(&catalog["models"])?;
    let mut capabilities = serde_json::Map::new();
    for model in &models {
        let id = model["value"].as_str().expect("validated model");
        let mut capability = match catalog["model_capabilities"].get(id) {
            Some(value) => value.as_object().cloned().ok_or_else(unavailable)?,
            None => serde_json::Map::new(),
        };
        capability.insert("compatibility".into(), json!("unverified"));
        capability.insert("reasoning_summary_supported".into(), Value::Null);
        capabilities.insert(id.into(), model_capability(&Value::Object(capability)));
    }
    let default = if super::super::store::truth(&catalog["default_model"]) {
        super::super::endpoint::model(&catalog["default_model"])?
    } else {
        String::new()
    };
    let legacy = if super::super::store::truth(&catalog["legacy_default_model"]) {
        Some(super::super::endpoint::model(
            &catalog["legacy_default_model"],
        )?)
    } else {
        None
    };
    let fetched = match &catalog["fetched_at"] {
        value @ Value::Number(_) | value @ Value::Bool(_) => value.clone(),
        _ => json!(0),
    };
    Ok(
        json!({"models":models,"model_capabilities":capabilities,"default_model":default,"legacy_default_model":legacy,
        "fetched_at":fetched,"discovery_status":catalog.get("discovery_status").cloned().unwrap_or_else(||json!("unavailable"))}),
    )
}
pub(super) fn saved(root: &Directory, cache: &mut Cache, subject: &Subject) -> Value {
    let Some(id) = subject.credential_id() else {
        return json!({});
    };
    if let Some((key, value)) = cache.saved.get(id)
        && key == &subject.key()
    {
        return value.clone();
    }
    match load(root, subject) {
        Ok(value) => {
            cache
                .saved
                .insert(id.into(), (subject.key(), value.clone()));
            value
        }
        Err(_) => json!({}),
    }
}
pub(super) fn record(
    root: &Directory,
    cache: &mut Cache,
    subject: &Subject,
    input: &Value,
    now: f64,
    guard: &dyn Fn() -> std::io::Result<()>,
) -> Result<()> {
    let previous = saved(root, cache, subject);
    let legacy = if super::super::store::truth(&previous["legacy_default_model"]) {
        previous["legacy_default_model"].clone()
    } else if subject.input.model().is_none() {
        previous["default_model"].clone()
    } else {
        Value::Null
    };
    let status = input
        .get("discovery_status")
        .cloned()
        .unwrap_or_else(|| json!("ready"));
    let source = if status == "ready" || status == "empty" || status == "partial" {
        input
    } else {
        &previous
    };
    let rows = source.get("models").cloned().unwrap_or_else(|| json!([]));
    let normalized = models(&rows)?;
    let mut capabilities = serde_json::Map::new();
    for model in &normalized {
        let model = model["value"].as_str().expect("model");
        capabilities.insert(
            model.into(),
            model_capability(&source["model_capabilities"][model]),
        );
    }
    let catalog = json!({"models":rows,"fetched_at":now,"discovery_status":status,"model_capabilities":capabilities,
        "default_model":source.get("default_model").cloned().unwrap_or_else(||json!("")),"legacy_default_model":legacy});
    guard()?;
    cache.catalogs.insert(subject.key(), catalog.clone());
    if let Some(id) = subject.credential_id() {
        let mut metadata = catalog.clone();
        for capability in metadata["model_capabilities"]
            .as_object_mut()
            .expect("capabilities")
            .values_mut()
        {
            let map = capability.as_object_mut().expect("capability");
            map.remove("compatibility");
            map.remove("reasoning_summary_supported");
        }
        let record = json!({"version":1,"credential_id":id,"binding":subject.binding(),"catalog_key":subject.key(),"catalog":metadata});
        let bytes = codec::ascii(&record)?;
        if bytes.len() <= codec::CATALOG_LIMIT {
            codec::publish(
                root,
                &format!("model-catalog-{id}.json"),
                &bytes,
                codec::CATALOG_LIMIT,
                guard,
            )?;
            cache.saved.insert(id.into(), (subject.key(), metadata));
        }
    }
    let denials = normalized
        .iter()
        .filter_map(|row| {
            let model = row["value"].as_str().expect("model");
            (source["model_capabilities"][model]["reasoning_summary_supported"] == false)
                .then(|| (model.to_owned(), false))
        })
        .collect::<Vec<_>>();
    if !denials.is_empty() {
        summary::record(root, cache, subject, denials.into_iter(), guard)?;
    }
    Ok(())
}
