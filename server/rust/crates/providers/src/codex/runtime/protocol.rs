use super::super::{Delivery, Error, ErrorKind};
use serde_json::Value;
pub fn bad(message: &'static str) -> Error {
    Error {
        kind: ErrorKind::Protocol,
        message,
        delivery: Delivery::Sent,
        upstream: None,
    }
}
pub fn nonempty(text: &str) -> Result<(), Error> {
    if text
        .chars()
        .all(|c| c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c))
    {
        Err(Error::local(
            ErrorKind::Protocol,
            "native identity must be nonempty",
        ))
    } else {
        Ok(())
    }
}
pub fn object(value: Value) -> Result<Value, Error> {
    if value.is_object() {
        Ok(value)
    } else {
        Err(bad("native response must be an object"))
    }
}
pub fn acknowledgement(value: Value) -> Result<(), Error> {
    // The maintained client's nominal empty-object acknowledgement accepts
    // unknown response fields. Preserve forward protocol compatibility.
    object(value).map(|_| ())
}
pub fn thread(value: Value, expected: Option<&str>) -> Result<Value, Error> {
    let thread = value
        .get("thread")
        .filter(|t| t.is_object())
        .ok_or_else(|| bad("native response did not include a thread"))?;
    let id = thread["id"]
        .as_str()
        .ok_or_else(|| bad("native thread identity is invalid"))?;
    nonempty(id).map_err(|_| bad("native thread identity is invalid"))?;
    if expected.is_some_and(|expected| expected != id) {
        return Err(bad("native response returned a different thread"));
    }
    Ok(thread.clone())
}
pub fn strings(value: &Value) -> Result<Vec<String>, Error> {
    if value.is_null() || value == false || value == 0 || value == "" {
        return Ok(vec![]);
    }
    value
        .as_array()
        .ok_or_else(|| {
            Error::local(
                ErrorKind::Protocol,
                "native shell environment exclusions could not be verified",
            )
        })?
        .iter()
        .map(|v| {
            v.as_str().map(str::to_owned).ok_or_else(|| {
                Error::local(
                    ErrorKind::Protocol,
                    "native shell environment exclusions could not be verified",
                )
            })
        })
        .collect()
}
pub fn integer(value: &Value) -> bool {
    value
        .as_number()
        .is_some_and(|n| !n.to_string().contains(['.', 'e', 'E']))
}
