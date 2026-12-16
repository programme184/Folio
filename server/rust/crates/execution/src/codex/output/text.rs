//! Read only provider-exposed channels. Encrypted content is never inspected.
use agentsdock_sessions::scalar::{or_string, trim, truth};
use regex::Regex;
use serde_json::Value;
use std::sync::LazyLock;
static DECORATION: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?m)^[ \t]*(?:(?::[A-Za-z0-9_+\-]+:|[\x{1F300}-\x{1FAFF}\x{2600}-\x{27BF}]\x{FE0F}?)[ \t]*)+"
).expect("native decoration pattern")
});
static RECONNECT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^Reconnecting\.\.\.\s+\d+/\d+\b").expect("native reconnect pattern")
});
pub fn clean(text: &str) -> String {
    trim(&DECORATION.replace_all(text, "")).into()
}
pub fn summary(item: &Value) -> String {
    item["summary"]
        .as_array()
        .map(|parts| {
            parts
                .iter()
                .filter_map(|part| {
                    let text = if part.is_object() {
                        or_string(
                            if truth(&part["text"]) {
                                &part["text"]
                            } else {
                                &part["summary_text"]
                            },
                            "",
                        )
                    } else {
                        part.as_str()?.into()
                    };
                    let text = trim(&text);
                    (!text.is_empty()).then(|| text.to_owned())
                })
                .collect::<Vec<_>>()
                .join("\n")
        })
        .unwrap_or_default()
}
pub fn plaintext(item: &Value) -> String {
    if let Some(text) = item["text"].as_str() {
        return trim(text).into();
    }
    let parts = if let Some(parts) = item["text"].as_array() {
        parts
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<Vec<_>>()
    } else if let Some(parts) = item["content"].as_array() {
        parts
            .iter()
            .filter_map(|part| {
                part.as_str().or_else(|| {
                    (part["type"] == "reasoning_text")
                        .then(|| part["text"].as_str())
                        .flatten()
                })
            })
            .map(str::to_owned)
            .collect()
    } else {
        return String::new();
    };
    parts
        .iter()
        .map(|text| trim(text))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}
pub fn plan(item: &Value) -> String {
    let text = if let Some(parts) = item["text"].as_array().filter(|parts| !parts.is_empty()) {
        // The maintained generic plan fallback stringifies legacy text arrays
        // using Python repr, while plaintext extraction joins their sections.
        format!(
            "[{}]",
            parts.iter().map(python_repr).collect::<Vec<_>>().join(", ")
        )
    } else {
        or_string(&item["text"], "")
    };
    if !trim(&text).is_empty() {
        trim(&text).into()
    } else {
        summary(item)
    }
}
fn python_repr(value: &Value) -> String {
    match value {
        Value::String(text) => {
            let quote = if text.contains('\'') && !text.contains('"') {
                '"'
            } else {
                '\''
            };
            let mut result = String::new();
            result.push(quote);
            for c in text.chars() {
                match c {
                    '\n' => result.push_str("\\n"),
                    '\r' => result.push_str("\\r"),
                    '\t' => result.push_str("\\t"),
                    c if c == quote || c == '\\' => {
                        result.push('\\');
                        result.push(c);
                    }
                    c if c.is_control() && (c as u32) <= 255 => {
                        result.push_str(&format!("\\x{:02x}", c as u32))
                    }
                    c => result.push(c),
                }
            }
            result.push(quote);
            result
        }
        Value::Array(values) => format!(
            "[{}]",
            values
                .iter()
                .map(python_repr)
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::Object(values) => format!(
            "{{{}}}",
            values
                .iter()
                .map(|(key, value)| format!(
                    "{}: {}",
                    python_repr(&Value::String(key.clone())),
                    python_repr(value)
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        value => agentsdock_sessions::scalar::string(value),
    }
}
pub fn error(value: &Value) -> String {
    error_at(value, 0)
}
fn error_at(value: &Value, depth: usize) -> String {
    if depth > 32 {
        return "Unknown error".into();
    }
    match value {
        Value::Null => "Unknown error".into(),
        Value::String(text) => {
            let text = trim(text);
            if let Ok(parsed) = agentsdock_contracts::json::parse(text) {
                error_at(&parsed, depth + 1)
            } else if text.is_empty() {
                "Unknown error".into()
            } else {
                text.into()
            }
        }
        Value::Object(map) if map.contains_key("error") => {
            let message = error_at(&value["error"], depth + 1);
            let status = or_string(&value["status"], "");
            if !status.is_empty() && !message.to_lowercase().contains(&format!("status {status}")) {
                format!("{message} (status {status})")
            } else {
                message
            }
        }
        Value::Object(_) => {
            let message = or_string(
                if truth(&value["message"]) {
                    &value["message"]
                } else {
                    &value["detail"]
                },
                "",
            );
            let code = or_string(
                if truth(&value["code"]) {
                    &value["code"]
                } else {
                    &value["type"]
                },
                "",
            );
            match (trim(&message), trim(&code)) {
                ("", "") => {
                    let raw = value.to_string();
                    if raw.chars().count() > 4000 {
                        format!(
                            "{}\n[trimmed]",
                            trim(&raw.chars().take(4000).collect::<String>())
                        )
                    } else {
                        raw
                    }
                }
                (message, "") => message.into(),
                ("", code) => code.into(),
                (message, code) => format!("{message} ({code})"),
            }
        }
        value => agentsdock_sessions::scalar::string(value),
    }
}
pub fn retry(params: &Value, message: &str) -> bool {
    params["willRetry"] == true || params["willRetry"] != false && RECONNECT.is_match(trim(message))
}
