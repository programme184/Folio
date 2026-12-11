//! Transport-independent projection and validation policy.
use crate::{Error, Result};
use serde_json::{Value, json};
use unicode_general_category::{GeneralCategory as Category, get_general_category};
pub const MAX_PAGE_ITEMS: i64 = 25;
pub const MAX_PAGE_BYTES: usize = 112 * 1024;
pub(crate) fn identifier(value: &str) -> Result<&str> {
    if value.is_empty()
        || value.chars().count() > 240
        || value.chars().any(|c| {
            c != ' '
                && matches!(
                    get_general_category(c),
                    Category::Control
                        | Category::Format
                        | Category::Surrogate
                        | Category::PrivateUse
                        | Category::Unassigned
                        | Category::SpaceSeparator
                        | Category::LineSeparator
                        | Category::ParagraphSeparator
                )
        })
    {
        return Err(Error::Invalid("Invalid mailbox identifier"));
    }
    Ok(value)
}
pub(crate) fn limit(value: i64) -> Result<i64> {
    if !(1..=MAX_PAGE_ITEMS).contains(&value) {
        return Err(Error::Invalid(
            "Mailbox page limit must be between 1 and 25",
        ));
    }
    Ok(value)
}
pub(crate) fn cursor(value: i64) -> Result<i64> {
    if value < 0 {
        return Err(Error::Invalid("Invalid mailbox cursor"));
    }
    Ok(value)
}
pub(crate) fn valid_pair(value: &str) -> bool {
    value.strip_prefix("pair_").is_some_and(|v| {
        v.len() == 32
            && v.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
pub(crate) fn pairs(values: &[String]) -> Result<String> {
    if values.iter().any(|v| !valid_pair(v)) {
        return Err(Error::Invalid("Invalid authorized pair"));
    }
    let clean: std::collections::BTreeSet<_> = values.iter().collect();
    Ok(serde_json::to_string(&clean)?)
}
pub(crate) fn message(row: &Value) -> Result<Value> {
    let revision = row["message_revision"]
        .as_i64()
        .ok_or(Error::Invalid("Invalid mailbox message revision"))?;
    let edited = revision > 0 && row["target_body"].is_string();
    let mut result = json!({
        "message_id":row["message_id"],"mailbox_seq":row["mailbox_seq"],
        "source_session_id":row["source_session_id"],"target_session_id":row["target_session_id"],
        "conversation_id":row["pair_id"],"body":if edited { &row["target_body"] } else { &row["original_body"] },
        "created_at":row["created_at"],"stored_at":row["stored_at"],
        "in_reply_to_message_id":row["in_reply_to_message_id"],"read_id":row["read_id"],"read_at":row["read_at"],
        "message_revision":if edited { revision } else { 0 },"message_edited_by_user":edited,
    });
    if revision == 0
        && matches!(
            row["source_user_delegation_action"].as_str(),
            Some("route" | "instruction" | "request_reply")
        )
        && row["source_user_instruction"].as_str().is_some_and(|s| {
            !s.trim_matches(|c: char| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
                .is_empty()
        })
    {
        result["user_delegation"] = json!({"version":1,"source_session_id":row["source_session_id"],
            "source_run_id":row["source_run_id"],"target_session_id":row["target_session_id"],
            "reference_action":row["source_user_delegation_action"],"source_user_instruction":row["source_user_instruction"]});
    }
    Ok(result)
}
pub fn validate_message_response_size(message: &Value, now: &str) -> Result<()> {
    if !message.is_object() {
        return Err(Error::Invalid("Expected mailbox message object"));
    }
    let mut readable = message.clone();
    readable["read_id"] = Value::String(format!("mailread_{}", "0".repeat(32)));
    readable["read_at"] = Value::String(now.into());
    if 8192 + serde_json::to_vec(&readable)?.len() > MAX_PAGE_BYTES {
        return Err(Error::Conflict(
            "Message and source user instruction exceed the bounded mailbox response",
        ));
    }
    Ok(())
}

// Persisted wake cutoffs are monotonic execution guards. Never turn malformed
// database values into zero and accidentally permit another provider launch.
pub(crate) fn nonnegative_integer(row: &Value, key: &str) -> Result<i64> {
    row[key]
        .as_i64()
        .filter(|v| *v >= 0)
        .ok_or(Error::Invalid("Invalid persisted mailbox cursor"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_printability_and_identifier_boundaries() {
        assert_eq!(unicode_general_category::UNICODE_VERSION, (15, 0, 0));
        for text in ["ordinary id", "消息😀", "e\u{301}", &"😀".repeat(240)] {
            assert!(identifier(text).is_ok());
        }
        for text in [
            "",
            "line\n",
            "\u{a0}",
            "\u{200b}",
            "\u{2028}",
            "\u{e000}",
            "\u{378}",
            &"😀".repeat(241),
        ] {
            assert!(identifier(text).is_err());
        }
        assert!(valid_pair(&format!("pair_{}", "a".repeat(32))));
        assert!(!valid_pair(&format!("pair_{}", "A".repeat(32))));
        assert!(!valid_pair(&format!("pair_{}\n", "a".repeat(32))));
        assert!(cursor(-1).is_err());
        assert!(limit(0).is_err());
        assert!(limit(26).is_err());
    }
    #[test]
    fn corrupted_wake_cursors_never_reset_execution_cutoffs() {
        for value in [json!(-1), json!(1.5), json!("1"), Value::Null] {
            assert!(nonnegative_integer(&json!({"seq":value}), "seq").is_err());
        }
        assert_eq!(
            nonnegative_integer(&json!({"seq":i64::MAX}), "seq").unwrap(),
            i64::MAX
        );
    }
}
