//! Compatibility scalar policy. Unicode 15.0 matches the migration baseline.
use crate::{Error, Result};
use num_bigint::BigInt;
use num_traits::{FromPrimitive, Zero};
use serde_json::{Number, Value};
use unicode_general_category::{GeneralCategory, get_general_category};
pub fn truth(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::String(v) => !v.is_empty(),
        Value::Array(v) => !v.is_empty(),
        Value::Object(v) => !v.is_empty(),
        Value::Number(v) => v.as_f64().is_none_or(|n| n != 0.0),
    }
}
pub fn whitespace(c: char) -> bool {
    c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
}
pub fn trim(v: &str) -> &str {
    v.trim_matches(whitespace)
}
pub fn string(v: &Value) -> String {
    match v {
        Value::String(v) => v.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        _ => v.to_string(),
    }
}
pub fn or_string(v: &Value, default: &str) -> String {
    if truth(v) { string(v) } else { default.into() }
}
pub fn casefold(v: &str) -> String {
    // Do not reinterpret characters unassigned in the supported baseline when
    // the dependency's newer tables gain additional capital/lowercase pairs.
    v.chars()
        .map(|c| {
            if get_general_category(c) == GeneralCategory::Unassigned {
                c.to_string()
            } else {
                caseless::default_case_fold_str(&c.to_string())
            }
        })
        .collect()
}
fn decimal(c: char) -> Option<u32> {
    if c.is_ascii_digit() {
        return Some(c as u32 - '0' as u32);
    }
    if get_general_category(c) != GeneralCategory::DecimalNumber {
        return None;
    }
    let mut first = c as u32;
    while first > 0
        && char::from_u32(first - 1)
            .is_some_and(|p| get_general_category(p) == GeneralCategory::DecimalNumber)
    {
        first -= 1;
    }
    Some((c as u32 - first) % 10)
}
pub fn integer(v: &Value) -> Result<BigInt> {
    match v {
        Value::Null => Err(Error::Invalid("Invalid session cursor")),
        Value::Bool(v) => Ok(BigInt::from(u8::from(*v))),
        Value::Number(n) => {
            let text = n.to_string();
            if !text.contains(['.', 'e', 'E']) {
                return text
                    .parse()
                    .map_err(|_| Error::Invalid("Invalid session cursor"));
            }
            n.as_f64()
                .and_then(BigInt::from_f64)
                .ok_or(Error::Invalid("Invalid session cursor"))
        }
        Value::String(s) => {
            let text = s.trim_matches(char::is_whitespace);
            let (sign, text) = if let Some(s) = text.strip_prefix('-') {
                ("-", s)
            } else {
                ("", text.strip_prefix('+').unwrap_or(text))
            };
            let mut digits = String::new();
            let mut prior_digit = false;
            for c in text.chars() {
                if c == '_' && prior_digit {
                    prior_digit = false;
                    continue;
                }
                let d = decimal(c).ok_or(Error::Invalid("Invalid session cursor"))?;
                digits.push(char::from_digit(d, 10).unwrap());
                prior_digit = true;
            }
            if !prior_digit {
                return Err(Error::Invalid("Invalid session cursor"));
            }
            format!("{sign}{digits}")
                .parse()
                .map_err(|_| Error::Invalid("Invalid session cursor"))
        }
        _ => Err(Error::Invalid("Invalid session cursor")),
    }
}
pub fn number(v: &BigInt) -> Value {
    Value::Number(
        v.to_string()
            .parse::<Number>()
            .expect("canonical decimal integer"),
    )
}
pub fn order(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(v) => f64::from(u8::from(*v)),
        Value::Number(v) => v.as_f64().unwrap_or(0.0),
        Value::String(v) => {
            let mut text = String::new();
            for c in v.trim_matches(char::is_whitespace).chars() {
                if let Some(n) = decimal(c) {
                    text.push(char::from_digit(n, 10).unwrap());
                } else {
                    text.push(c);
                }
            }
            // Python accepts underscores only between digits.
            let chars: Vec<_> = text.chars().collect();
            if chars.iter().enumerate().any(|(i, c)| {
                *c == '_'
                    && (i == 0
                        || i + 1 == chars.len()
                        || !chars[i - 1].is_ascii_digit()
                        || !chars[i + 1].is_ascii_digit())
            }) {
                return 0.0;
            }
            text.retain(|c| c != '_');
            text.parse::<f64>().unwrap_or(0.0)
        }
        _ => 0.0,
    }
}

pub fn integer_or_zero(v: &Value) -> Result<BigInt> {
    if truth(v) {
        integer(v)
    } else {
        Ok(BigInt::zero())
    }
}
