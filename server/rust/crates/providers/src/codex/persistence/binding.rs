//! Opaque provider generation identity; never credentials or endpoint discovery.
use serde_json::{Value, json};
use std::io;
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Binding {
    binding: Option<String>,
    credential: Option<String>,
}
impl Binding {
    pub fn normal() -> Self {
        Self {
            binding: None,
            credential: None,
        }
    }
    pub fn custom(binding: String, credential: Option<String>) -> io::Result<Self> {
        if binding.len() != 64
            || !binding
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            || credential.as_ref().is_some_and(|s| {
                s.is_empty() || s.len() > 512 || s.chars().any(char::is_whitespace)
            })
        {
            return Err(io::Error::other("invalid provider binding identity"));
        }
        Ok(Self {
            binding: Some(binding),
            credential,
        })
    }
    pub fn parse(record: &Value) -> io::Result<Self> {
        if !record.is_object() {
            return Err(io::Error::other("invalid provider binding record"));
        }
        match (&record["binding"], &record["credential_id"]) {
            (Value::Null, Value::Null) => Ok(Self::normal()),
            (Value::String(binding), Value::Null) => Self::custom(binding.clone(), None),
            (Value::String(binding), Value::String(credential)) => {
                Self::custom(binding.clone(), Some(credential.clone()))
            }
            _ => Err(io::Error::other("invalid provider binding record")),
        }
    }
    pub fn record(&self) -> Value {
        json!({"binding":self.binding,"credential_id":self.credential})
    }
}
