//! Strict value codec: arbitrary integers and literal object keys keep their
//! syntax types. Do not deserialize untrusted generic values through serde's
//! private arbitrary-precision map tokens.
use serde_json::{Number, Value};
#[derive(Debug)]
pub enum Error {
    Json(serde_json::Error),
    Syntax {
        offset: usize,
        message: &'static str,
    },
}
impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Self::Json(e)
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(e) => e.fmt(f),
            Self::Syntax { offset, message } => write!(f, "{message} at byte {offset}"),
        }
    }
}
impl std::error::Error for Error {}
pub fn parse(text: &str) -> Result<Value, Error> {
    let mut parser = Parser { text, position: 0 };
    let value = parser.value(0)?;
    parser.whitespace();
    if parser.position != text.len() {
        return Err(parser.error("Trailing JSON data"));
    }
    Ok(value)
}
/// Retain source entry order at a registry boundary without changing the
/// generic Value map ordering used by existing protocol/signature code.
/// Consumers insert duplicate keys with last-value/first-position semantics.
pub fn parse_object_entries(text: &str) -> Result<Vec<(String, Value)>, Error> {
    let mut parser = Parser { text, position: 0 };
    let entries = parser.object_entries(0)?;
    parser.whitespace();
    if parser.position != text.len() {
        return Err(parser.error("Trailing JSON data"));
    }
    Ok(entries)
}
/// Preserve one named member's entry order without enabling serde's private
/// RawValue tokens or changing generic Value ordering. Duplicate outer members
/// use their last value; inner entries keep source positions for the caller's
/// last-value/first-position insertion policy.
pub fn parse_object_field_entries(
    text: &str,
    field: &str,
) -> Result<Option<Vec<(String, Value)>>, Error> {
    let mut parser = Parser { text, position: 0 };
    parser.whitespace();
    if !parser.consume(b'{') {
        return Err(parser.error("Expected JSON object"));
    }
    let mut result = None;
    parser.whitespace();
    if !parser.consume(b'}') {
        loop {
            parser.whitespace();
            let key = parser.string()?;
            parser.whitespace();
            if !parser.consume(b':') {
                return Err(parser.error("Expected JSON colon"));
            }
            parser.whitespace();
            let start = parser.position;
            let value = parser.value(1)?;
            if key == field {
                result = if value.is_object() {
                    Some(parse_object_entries(&text[start..parser.position])?)
                } else {
                    None
                };
            }
            parser.whitespace();
            if parser.consume(b'}') {
                break;
            }
            if !parser.consume(b',') {
                return Err(parser.error("Expected JSON object delimiter"));
            }
        }
    }
    parser.whitespace();
    if parser.position != text.len() {
        return Err(parser.error("Trailing JSON data"));
    }
    Ok(result)
}
struct Parser<'a> {
    text: &'a str,
    position: usize,
}
impl Parser<'_> {
    fn error(&self, message: &'static str) -> Error {
        Error::Syntax {
            offset: self.position,
            message,
        }
    }
    fn byte(&self) -> Option<u8> {
        self.text.as_bytes().get(self.position).copied()
    }
    fn whitespace(&mut self) {
        while matches!(self.byte(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.position += 1;
        }
    }
    fn consume(&mut self, wanted: u8) -> bool {
        if self.byte() == Some(wanted) {
            self.position += 1;
            true
        } else {
            false
        }
    }
    fn string(&mut self) -> Result<String, Error> {
        let start = self.position;
        if !self.consume(b'"') {
            return Err(self.error("Expected JSON string"));
        }
        loop {
            match self.byte() {
                Some(b'"') => {
                    self.position += 1;
                    return Ok(serde_json::from_str::<String>(
                        &self.text[start..self.position],
                    )?);
                }
                Some(b'\\') => {
                    self.position += 1;
                    if self.byte().is_none() {
                        return Err(self.error("Unterminated JSON escape"));
                    }
                    self.position += 1;
                }
                Some(_) => self.position += 1,
                None => return Err(self.error("Unterminated JSON string")),
            }
        }
    }
    fn value(&mut self, depth: usize) -> Result<Value, Error> {
        if depth > 128 {
            return Err(self.error("JSON nesting limit exceeded"));
        }
        self.whitespace();
        match self.byte() {
            Some(b'{') => Ok(Value::Object(
                self.object_entries(depth)?.into_iter().collect(),
            )),
            Some(b'[') => {
                self.position += 1;
                let mut values = vec![];
                self.whitespace();
                if self.consume(b']') {
                    return Ok(Value::Array(values));
                }
                loop {
                    values.push(self.value(depth + 1)?);
                    self.whitespace();
                    if self.consume(b']') {
                        break;
                    }
                    if !self.consume(b',') {
                        return Err(self.error("Expected JSON array delimiter"));
                    }
                }
                Ok(Value::Array(values))
            }
            Some(b'"') => Ok(Value::String(self.string()?)),
            Some(b't') => self.literal("true", Value::Bool(true)),
            Some(b'f') => self.literal("false", Value::Bool(false)),
            Some(b'n') => self.literal("null", Value::Null),
            Some(b'-' | b'0'..=b'9') => {
                let start = self.position;
                while matches!(
                    self.byte(),
                    Some(b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
                ) {
                    self.position += 1;
                }
                Ok(Value::Number(
                    self.text[start..self.position].parse::<Number>()?,
                ))
            }
            _ => Err(self.error("Invalid JSON value")),
        }
    }
    fn object_entries(&mut self, depth: usize) -> Result<Vec<(String, Value)>, Error> {
        self.whitespace();
        if !self.consume(b'{') {
            return Err(self.error("Expected JSON object"));
        }
        let mut entries = vec![];
        self.whitespace();
        if self.consume(b'}') {
            return Ok(entries);
        }
        loop {
            self.whitespace();
            let key = self.string()?;
            self.whitespace();
            if !self.consume(b':') {
                return Err(self.error("Expected JSON colon"));
            }
            entries.push((key, self.value(depth + 1)?));
            self.whitespace();
            if self.consume(b'}') {
                break;
            }
            if !self.consume(b',') {
                return Err(self.error("Expected JSON object delimiter"));
            }
        }
        Ok(entries)
    }
    fn literal(&mut self, text: &str, value: Value) -> Result<Value, Error> {
        if self.text[self.position..].starts_with(text) {
            self.position += text.len();
            Ok(value)
        } else {
            Err(self.error("Invalid JSON literal"))
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn member_entry_decoder_keeps_literal_keys_and_last_outer_object_order() {
        let text = r#"{"models":null,"other":{"models":{"ignore":true}},"models":{"z":true,"a":false,"z":false,"$serde_json::private::RawValue":true}}"#;
        let entries = parse_object_field_entries(text, "models").unwrap().unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            ["z", "a", "z", "$serde_json::private::RawValue"]
        );
        assert_eq!(entries[2].1, false);
        assert!(
            parse_object_field_entries(r#"{"models":{"a":true},"models":[]}"#, "models")
                .unwrap()
                .is_none()
        );
        assert!(parse_object_field_entries(r#"{"models":{}} trailing"#, "models").is_err());
    }
    #[test]
    fn numeric_tokens_and_lookalike_object_keys_remain_distinct() {
        let raw = r#"{"$serde_json::private::Number":"123"}"#;
        let object = parse(raw).unwrap();
        assert!(object.is_object());
        assert_eq!(object["$serde_json::private::Number"], "123");
        let raw = r#"{"outer":[{"$serde_json::private::RawValue":"true"},{"$serde_json::private::Number":"-7"}]}"#;
        let object = parse(raw).unwrap();
        assert!(object["outer"][0].is_object());
        assert!(object["outer"][1].is_object());
        let number = "123456789012345678901234567890123456789";
        assert!(parse(number).unwrap().is_number());
        assert_eq!(parse(number).unwrap().to_string(), number);
        assert_eq!(
            parse(r#"{"duplicate":1,"duplicate":2}"#).unwrap()["duplicate"],
            2
        );
    }
    #[test]
    fn registry_entry_decoder_retains_order_and_duplicate_positions() {
        let entries =
            parse_object_entries(r#"{"z":{"$serde_json::private::Number":"123"},"a":2,"z":3}"#)
                .unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|(key, _)| key.as_str())
                .collect::<Vec<_>>(),
            vec!["z", "a", "z"]
        );
        assert!(entries[0].1.is_object());
        assert!(parse_object_entries("[]").is_err());
        assert!(parse_object_entries("{} trailing").is_err());
    }
    #[test]
    fn malformed_and_excessively_nested_values_are_rejected() {
        for raw in [
            "NaN", "Infinity", "[1,]", "{\"a\":}", "01", "-01", "1e", "truex", r#""\q""#,
        ] {
            assert!(parse(raw).is_err(), "{raw}");
        }
        let raw = "[".repeat(1000) + "0" + &"]".repeat(1000);
        assert!(parse(&raw).is_err());
    }
}
