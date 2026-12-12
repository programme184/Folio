use super::*;
pub const EFFORTS: [(&str, &str); 8] = [
    ("none", "None"),
    ("minimal", "Minimal"),
    ("low", "Low"),
    ("medium", "Medium"),
    ("high", "High"),
    ("xhigh", "Extra high"),
    ("max", "Max"),
    ("ultra", "Ultra"),
];
pub fn model_capability(value: &Value) -> Value {
    let supported = value["reasoning_supported"].as_bool();
    let mut efforts = Vec::new();
    if supported != Some(false)
        && let Some(items) = value["reasoning_efforts"].as_array()
    {
        for item in items {
            let effort = if item.is_object() {
                item["effort"].as_str()
            } else {
                item.as_str()
            };
            if let Some(effort) = effort
                && EFFORTS.iter().any(|(value, _)| *value == effort)
                && !efforts.contains(&effort)
            {
                efforts.push(effort);
            }
        }
    }
    json!({"kind":if value["kind"]=="chat"{"chat"}else{"unknown"},"compatibility":match value["compatibility"].as_str(){Some("verified")=>"verified",Some("unsupported")=>"unsupported",_=>"unverified"},
        "reasoning_supported":if efforts.is_empty(){supported}else{Some(true)},"reasoning_efforts":efforts,
        "reasoning_summary_supported":value["reasoning_summary_supported"].as_bool()})
}
pub fn runtime_options(model: Option<&str>, catalog: &Value, requested: &Value) -> Value {
    let capability = model_capability(
        model
            .and_then(|model| catalog["model_capabilities"].get(model))
            .unwrap_or(&Value::Null),
    );
    let effort = requested
        .as_str()
        .filter(|effort| {
            capability["reasoning_efforts"]
                .as_array()
                .is_some_and(|efforts| efforts.iter().any(|value| value == *effort))
        })
        .unwrap_or("");
    json!({"effort":effort,"summary":if capability["reasoning_summary_supported"]==true{"auto"}else{"none"}})
}
pub(super) fn observation(previous: &Value, input: &Value) -> Result<Value> {
    let mut merged = previous.as_object().cloned().unwrap_or_default();
    merged.extend(input.as_object().ok_or_else(unavailable)?.clone());
    let normalized = model_capability(&Value::Object(merged));
    Ok(Value::Object(
        normalized
            .as_object()
            .expect("capability")
            .iter()
            .filter(|(key, _)| {
                key.as_str() != "reasoning_summary_supported"
                    && (previous.get(*key).is_some() || input.get(*key).is_some())
            })
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
    ))
}
