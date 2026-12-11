//! Test-only JSON-lines driver. Not a production endpoint or provider helper.
//! One connection owns raw fixture SQL and native mailbox operations, allowing
//! unchanged Python contract tests to exercise Rust SQLite transactions.
use agentsdock_mailbox::{Error, Mailbox, ReadRequest, Result};
use rusqlite::{
    Connection, params_from_iter,
    types::{Value as SqlValue, ValueRef},
};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};

fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .ok_or(Error::Invalid("Expected string argument"))
}
fn integer(args: &Value, key: &str, default: i64) -> Result<i64> {
    if args[key].is_null() {
        Ok(default)
    } else {
        args[key]
            .as_i64()
            .ok_or(Error::Invalid("Expected integer argument"))
    }
}
fn pairs(args: &Value) -> Result<Vec<String>> {
    args["allowed_pair_ids"]
        .as_array()
        .ok_or(Error::Invalid("Expected current authorized pairs"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or(Error::Invalid("Invalid authorized pair"))
        })
        .collect()
}
fn sql(connection: &Connection, args: &Value) -> Result<Value> {
    let values = args["params"]
        .as_array()
        .ok_or(Error::Invalid("Expected SQL arguments"))?
        .iter()
        .map(|v| match v {
            Value::Null => Ok(SqlValue::Null),
            Value::Bool(b) => Ok(SqlValue::Integer(i64::from(*b))),
            Value::Number(n) if n.is_i64() => Ok(SqlValue::Integer(n.as_i64().unwrap())),
            Value::Number(n) => n
                .as_f64()
                .map(SqlValue::Real)
                .ok_or(Error::Invalid("Invalid SQL number")),
            Value::String(s) => Ok(SqlValue::Text(s.clone())),
            _ => Err(Error::Invalid("Invalid SQL value")),
        })
        .collect::<Result<Vec<_>>>()?;
    let mut statement = connection.prepare(text(args, "sql")?)?;
    let columns: Vec<String> = statement.column_names().map(|v| v.into()).collect();
    if columns.is_empty() {
        let count = statement.execute(params_from_iter(values))?;
        Ok(json!({"columns":[],"rows":[],"rowcount":count}))
    } else {
        let rows = statement
            .query_map(params_from_iter(values), |r| {
                (0..columns.len())
                    .map(|i| {
                        Ok(match r.get_ref(i)? {
                            ValueRef::Null => Value::Null,
                            ValueRef::Integer(n) => Value::from(n),
                            ValueRef::Real(n) => Value::from(n),
                            ValueRef::Text(_) => Value::String(r.get(i)?),
                            ValueRef::Blob(_) => {
                                return Err(rusqlite::Error::InvalidColumnType(
                                    i,
                                    columns[i].clone(),
                                    rusqlite::types::Type::Blob,
                                ));
                            }
                        })
                    })
                    .collect::<rusqlite::Result<Vec<_>>>()
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(json!({"columns":columns,"rows":rows,"rowcount":-1}))
    }
}
fn dispatch(connection: &Connection, request: &Value) -> Result<Value> {
    let operation = text(request, "op")?;
    let a = &request["args"];
    let box_ = Mailbox::new(connection);
    let now = || text(a, "now");
    let target = || text(a, "target_session_id");
    let limit = || integer(a, "limit", 25);
    let after = || integer(a, "after_seq", 0);
    match operation {
        "sql" => sql(connection, a),
        "commit" | "rollback" => {
            if !connection.is_autocommit() {
                connection.execute_batch(if operation == "commit" {
                    "COMMIT"
                } else {
                    "ROLLBACK"
                })?;
            }
            Ok(Value::Null)
        }
        "initialize" => {
            box_.initialize()?;
            Ok(Value::Null)
        }
        "store_message" => box_.store_message(
            text(a, "message_id")?,
            now()?,
            a["in_reply_to_message_id"].as_str(),
        ),
        "list_senders" => box_.list_senders(
            target()?,
            &pairs(a)?,
            a["after_sender"].as_str().unwrap_or(""),
            limit()?,
            a["unread_only"].as_bool().unwrap_or(false),
        ),
        "list_messages" => box_.list_messages(
            target()?,
            a["source_session_id"].as_str(),
            &pairs(a)?,
            after()?,
            limit()?,
            a["unread_only"].as_bool().unwrap_or(false),
        ),
        "read_sender" => box_.read_sender(ReadRequest {
            target: target()?,
            source: text(a, "source_session_id")?,
            reader_run: text(a, "reader_run_id")?,
            request_id: text(a, "request_id")?,
            pairs: &pairs(a)?,
            now: now()?,
            after: after()?,
            limit: limit()?,
        }),
        "exclude_message" => Ok(Value::Bool(box_.exclude_message(
            text(a, "message_id")?,
            target()?,
            text(a, "reason")?,
            now()?,
        )?)),
        "cancel_message" => Ok(Value::Bool(
            box_.cancel_message(text(a, "message_id")?, now()?)?,
        )),
        "exclude_pair" => Ok(Value::from(box_.exclude_pair(text(a, "pair_id")?, now()?)?)),
        "exclude_session" => Ok(Value::from(
            box_.exclude_session(text(a, "session_id")?, now()?)?,
        )),
        "pending_read_events" => Ok(Value::Array(box_.pending_read_events(limit()?)?)),
        "unread_targets" => Ok(json!(box_.unread_targets()?)),
        "mark_read_event_published" => Ok(Value::Bool(
            box_.mark_read_event_published(text(a, "message_id")?)?,
        )),
        "claim_wake" => Ok(box_
            .claim_wake(target()?, &pairs(a)?, now()?)?
            .unwrap_or(Value::Null)),
        "admit_wake" => Ok(Value::Bool(box_.admit_wake(
            target()?,
            text(a, "claim_id")?,
            text(a, "run_id")?,
            &pairs(a)?,
            now()?,
        )?)),
        "release_wake" => Ok(Value::Bool(
            box_.release_wake(target()?, text(a, "claim_id")?)?,
        )),
        "suppress_wake" => Ok(Value::from(box_.suppress_wake(target()?, now()?)?)),
        "recover_wakes" => Ok(Value::from(box_.recover_wakes()?)),
        _ => Err(Error::Invalid("Unknown test operation")),
    }
}
fn main() -> std::result::Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args_os()
        .nth(1)
        .ok_or("Explicit disposable database required")?;
    let connection = Connection::open(path)?;
    connection.busy_timeout(std::time::Duration::from_secs(30))?;
    connection.execute_batch("PRAGMA foreign_keys=ON;")?;
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();
    for line in stdin.lock().lines() {
        let request: Value = agentsdock_contracts::json::parse(&line?)?;
        let response = match dispatch(&connection, &request) {
            Ok(value) => json!({"ok":value}),
            Err(error) => {
                let kind = match error {
                    Error::Conflict(_) => "conflict",
                    Error::Invalid(_) => "invalid",
                    Error::TransactionRequired => "transaction",
                    _ => "storage",
                };
                json!({"error":{"kind":kind,"message":error.to_string()}})
            }
        };
        writeln!(stdout, "{}", serde_json::to_string(&response)?)?;
        stdout.flush()?;
    }
    Ok(())
}
