//! Affirmative inventory metadata only: unfamiliar model IDs stay usable.
use crate::codex::credentials::capabilities::model_capability;
use serde_json::{Value, json};
const CHAT: &[&str] = &[
    "chat",
    "chat-completion",
    "chat-completions",
    "text-generation",
    "responses",
    "conversation",
    "llm",
];
const NON_CHAT: &[&str] = &[
    "embedding",
    "embeddings",
    "rerank",
    "reranking",
    "moderation",
    "image-generation",
    "text-to-image",
    "image",
    "text-to-speech",
    "speech-to-text",
    "transcription",
    "tts",
    "video-generation",
];
pub fn discovered_capability(
    entry: &Value,
    model: &str,
    native_models: Option<&Value>,
) -> Option<Value> {
    let declared = ["type", "task", "kind"].map(|key| {
        entry[key]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .replace('_', "-")
    });
    let chat = declared.iter().any(|value| CHAT.contains(&value.as_str()));
    if !chat
        && declared
            .iter()
            .any(|value| NON_CHAT.contains(&value.as_str()))
    {
        return None;
    }
    let name = model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase();
    let excluded = [
        "text-embedding",
        "omni-moderation",
        "text-moderation",
        "moderation",
        "dall-e",
        "gpt-image",
        "whisper",
        "tts",
        "text-rerank",
        "rerank",
        "sora",
    ];
    if !chat
        && excluded.iter().any(|prefix| {
            name == *prefix
                || name
                    .strip_prefix(prefix)
                    .is_some_and(|tail| tail.starts_with('-'))
        })
    {
        return None;
    }
    let capabilities = object(&entry["capabilities"]);
    let reasoning = object(&entry["reasoning"]);
    let architecture = object(&entry["architecture"]);
    let outputs = entry
        .get("output_modalities")
        .or_else(|| architecture.get("output_modalities"));
    if !chat
        && outputs.and_then(Value::as_array).is_some_and(|outputs| {
            !outputs.is_empty()
                && outputs.iter().all(|value| {
                    value.as_str().is_some_and(|value| {
                        ["image", "audio", "video", "embedding", "embeddings"].contains(&value)
                    })
                })
        })
    {
        return None;
    }
    let supported = entry
        .get("reasoning_supported")
        .or_else(|| entry.get("supports_reasoning"))
        .or_else(|| capabilities.get("reasoning"))
        .or_else(|| reasoning.get("supported"));
    let fields = [
        (entry, "supported_reasoning_efforts"),
        (entry, "reasoning_efforts"),
        (entry, "supported_reasoning_levels"),
        (capabilities, "supported_reasoning_efforts"),
        (capabilities, "reasoning_efforts"),
        (capabilities, "supported_reasoning_levels"),
        (reasoning, "efforts"),
        (reasoning, "supported_reasoning_levels"),
    ];
    let mut efforts = fields
        .iter()
        .find_map(|(source, key)| source.get(*key))
        .cloned()
        .unwrap_or(json!([]));
    let explicit = fields
        .iter()
        .any(|(source, key)| source.get(*key).is_some())
        || ["reasoning_supported", "supports_reasoning"]
            .iter()
            .any(|key| entry.get(*key).is_some())
        || capabilities.get("reasoning").is_some()
        || reasoning.get("supported").is_some();
    if !explicit
        && entry["owned_by"] == "openai"
        && entry["mode"] == "responses"
        && let Some(native) = native_models
            .and_then(|value| value["models"].as_array())
            .and_then(|models| {
                models
                    .iter()
                    .find(|value| value["slug"] == model.rsplit('/').next().unwrap_or(model))
            })
    {
        efforts = native
            .get("supported_reasoning_levels")
            .cloned()
            .unwrap_or(json!([]));
    }
    let summary = entry
        .get("reasoning_summary_supported")
        .or_else(|| entry.get("supports_reasoning_summary_parameter"))
        .or_else(|| capabilities.get("reasoning_summary"))
        .or_else(|| reasoning.get("summary_supported"));
    Some(model_capability(
        &json!({"kind":if chat {"chat"} else {"unknown"},"reasoning_supported":supported,"reasoning_efforts":efforts,"reasoning_summary_supported":summary}),
    ))
}
fn object(value: &Value) -> &Value {
    if value.is_object() {
        value
    } else {
        &Value::Null
    }
}
pub(super) fn trim(value: &str) -> &str {
    value.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
}
pub(super) fn model(value: &Value) -> Option<&str> {
    let model = trim(value.as_str()?);
    (!model.is_empty() && model.len() <= 256 && model.bytes().all(|c| (33..=126).contains(&c)))
        .then_some(model)
}
pub(super) fn label<'a>(value: &'a Value, model: &'a str) -> &'a str {
    value
        .as_str()
        .filter(|value| {
            !trim(value).is_empty()
                && value.chars().count() <= 160
                && value.chars().all(|c| c as u32 >= 32 && c != '\x7f')
        })
        .map(trim)
        .unwrap_or(model)
}
pub(super) fn truth(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::Number(v) => v.as_f64() != Some(0.0),
    }
}
