use super::state::{Error, ErrorKind, Scope};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt};

/// `read_until` can allocate without bound before returning. Consume buffered
/// chunks instead, failing the generation as soon as its frame limit is hit.
pub async fn frame<R: AsyncBufRead + Unpin>(
    input: &mut R,
    limit: usize,
    partial_eof: bool,
) -> Result<Option<Vec<u8>>, Error> {
    let mut bytes = Vec::new();
    loop {
        let chunk = input
            .fill_buf()
            .await
            .map_err(|_| Error::local(ErrorKind::Disconnected, "native stdout read failed"))?;
        if chunk.is_empty() {
            return if bytes.is_empty() {
                Ok(None)
            } else if partial_eof {
                Ok(Some(bytes))
            } else {
                Err(Error::local(
                    ErrorKind::Protocol,
                    "native stdout ended within a frame",
                ))
            };
        }
        let size = chunk
            .iter()
            .position(|byte| *byte == b'\n')
            .map(|p| p + 1)
            .unwrap_or(chunk.len());
        if size > limit.saturating_sub(bytes.len()) {
            return Err(Error::local(
                ErrorKind::Protocol,
                "native stdout frame exceeded its safety limit",
            ));
        }
        let ended = chunk[size - 1] == b'\n';
        bytes.extend_from_slice(&chunk[..size]);
        input.consume(size);
        if ended {
            return Ok(Some(bytes));
        }
    }
}
pub fn parse(bytes: Vec<u8>) -> Option<Value> {
    let value = agentsdock_contracts::json::parse(std::str::from_utf8(&bytes).ok()?).ok()?;
    value.is_object().then_some(value)
}
pub fn redact(value: &mut Value, secrets: &[String]) {
    match value {
        Value::String(text) => {
            for secret in secrets {
                *text = text.replace(secret, "[REDACTED]");
            }
        }
        Value::Array(items) => {
            for item in items {
                redact(item, secrets);
            }
        }
        Value::Object(items) => {
            for item in items.values_mut() {
                redact(item, secrets);
            }
        }
        _ => (),
    }
}
pub fn scope(value: &Value) -> Scope {
    params_scope(&value["params"])
}
pub fn params_scope(params: &Value) -> Scope {
    Scope {
        thread: params["threadId"]
            .as_str()
            .or_else(|| params["thread"]["id"].as_str())
            .map(str::to_owned),
        turn: params["turnId"]
            .as_str()
            .or_else(|| params["turn"]["id"].as_str())
            .map(str::to_owned),
    }
}
pub fn id_key(id: &Value) -> Option<String> {
    (id.is_string() || id.as_i64().is_some() || id.as_u64().is_some()).then(|| id.to_string())
}
pub fn decline(id: Value, method: &str) -> Value {
    let result = match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => {
            json!({"decision":"decline"})
        }
        "applyPatchApproval" | "execCommandApproval" => json!({"decision":"denied"}),
        "item/tool/requestUserInput" => json!({"answers":{}}),
        "mcpServer/elicitation/request" => json!({"action":"decline"}),
        "item/permissions/requestApproval" => {
            json!({"permissions":{},"scope":"turn","strictAutoReview":false})
        }
        _ => {
            return json!({"id":id,"error":{"code":-32601,"message":"AgentsServer does not handle this server request"}});
        }
    };
    json!({"id":id,"result":result})
}
