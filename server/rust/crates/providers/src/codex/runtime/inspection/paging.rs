use super::*;
use std::collections::BTreeSet;
/// Retain page order, duplicate entries and unknown fields. Pagination belongs
/// to one method/generation and never accepts a repeated/invalid cursor.
impl Runtime {
    pub(super) async fn inspect_pages(
        &self,
        method: &str,
        mut params: Value,
        nonempty_cursor: bool,
        validate: impl Fn(&Value) -> Result<(), Error>,
    ) -> Result<Vec<Value>, Error> {
        let mut result = Vec::new();
        let mut seen = BTreeSet::new();
        loop {
            let mut page = protocol::object(
                self.request(method, params.clone(), None, None, None)
                    .await?
                    .value,
            )?;
            let Value::Array(entries) =
                page.get_mut("data").map(Value::take).unwrap_or(Value::Null)
            else {
                return Err(protocol::bad("native inspection did not return a list"));
            };
            for entry in entries {
                validate(&entry)?;
                result.push(entry);
            }
            match page.get("nextCursor") {
                None | Some(Value::Null) => return Ok(result),
                Some(Value::String(cursor)) => {
                    if nonempty_cursor && cursor.is_empty() {
                        return Err(protocol::bad("native ownership returned an empty cursor"));
                    }
                    if !seen.insert(cursor.clone()) {
                        return Err(protocol::bad(
                            "native inspection repeated a pagination cursor",
                        ));
                    }
                    params["cursor"] = json!(cursor);
                }
                _ => {
                    return Err(protocol::bad(
                        "native inspection returned an invalid cursor",
                    ));
                }
            }
        }
    }
}
