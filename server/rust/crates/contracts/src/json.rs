//! Strict value codec: arbitrary integers and literal object keys keep their
//! syntax types. Do not deserialize untrusted generic values through serde's
//! private arbitrary-precision map tokens.
use serde_json::{Map, Number, Value};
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
            Some(b'{') => {
                self.position += 1;
                let mut map = Map::new();
                self.whitespace();
                if self.consume(b'}') {
                    return Ok(Value::Object(map));
                }
                loop {
                    self.whitespace();
                    let key = self.string()?;
                    self.whitespace();
                    if !self.consume(b':') {
                        return Err(self.error("Expected JSON colon"));
                    }
                    map.insert(key, self.value(depth + 1)?);
                    self.whitespace();
                    if self.consume(b'}') {
                        break;
                    }
                    if !self.consume(b',') {
                        return Err(self.error("Expected JSON object delimiter"));
                    }
                }
                Ok(Value::Object(map))
            }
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
