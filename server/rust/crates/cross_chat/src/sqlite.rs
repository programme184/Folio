//! Bounded SQL construction and row conversion; dynamic column names are
//! supplied only by the feature's explicit update allowlists.
use crate::{Error, Result};
use rusqlite::{
    Connection, Params, params_from_iter,
    types::{Value as SqlValue, ValueRef},
};
use serde_json::{Map, Value};
pub(crate) fn query(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<Value>> {
    Ok(db
        .prepare(sql)?
        .query_map(args, |row| {
            let mut map = Map::new();
            for (i, name) in row.as_ref().column_names().enumerate() {
                let value = match row.get_ref(i)? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(v) => Value::from(v),
                    ValueRef::Real(v) => Value::from(v),
                    ValueRef::Text(_) => Value::String(row.get(i)?),
                    ValueRef::Blob(_) => {
                        return Err(rusqlite::Error::InvalidColumnType(
                            i,
                            name.into(),
                            rusqlite::types::Type::Blob,
                        ));
                    }
                };
                map.insert(name.into(), value);
            }
            Ok(Value::Object(map))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}
pub(crate) fn one(db: &Connection, sql: &str, args: impl Params) -> Result<Value> {
    Ok(query(db, sql, args)?
        .into_iter()
        .next()
        .unwrap_or(Value::Null))
}
pub(crate) fn text<'a>(a: &'a Value, k: &str) -> Result<&'a str> {
    a[k].as_str()
        .ok_or(Error::Invalid("Expected a string argument"))
}
pub(crate) fn default_text<'a>(a: &'a Value, k: &str) -> &'a str {
    a[k].as_str().unwrap_or("")
}
pub(crate) fn source_instruction(a: &Value) -> Result<&str> {
    let text = match &a["source_user_instruction"] {
        Value::Null => "",
        Value::String(value) => value,
        _ => return Err(Error::Invalid("Expected source user instruction text")),
    };
    if text.chars().take(100_001).count() > 100_000 {
        return Err(Error::rule(
            413,
            "source user instruction is too large for cross-chat delivery",
        ));
    }
    Ok(text)
}
pub(crate) fn value(v: &Value) -> Result<SqlValue> {
    Ok(match v {
        Value::Null => SqlValue::Null,
        Value::Bool(v) => SqlValue::Integer(i64::from(*v)),
        Value::String(v) => SqlValue::Text(v.clone()),
        Value::Number(v) => {
            if let Some(v) = v.as_i64() {
                SqlValue::Integer(v)
            } else {
                return Err(Error::Invalid("Integer outside SQLite range"));
            }
        }
        _ => return Err(Error::Invalid("Expected a SQLite scalar")),
    })
}
pub(crate) fn identity(v: &str, prefix: &str) -> bool {
    v.strip_prefix(prefix).is_some_and(|s| {
        s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}
pub(crate) fn terminal(v: &Value) -> bool {
    matches!(v.as_str(), Some("delivered" | "failed" | "cancelled"))
}
pub(crate) fn update(
    db: &Connection,
    table: &str,
    id: &str,
    a: &Value,
    allowed: &[&str],
    now: &str,
) -> Result<Value> {
    if !a["expected"].is_null() && !a["expected"].is_array() {
        return Err(Error::Invalid("Expected a collection of prior statuses"));
    }
    let changes = a["changes"]
        .as_object()
        .ok_or(Error::Invalid("Expected update changes"))?;
    let mut patch: Map<String, Value> = changes
        .iter()
        .filter(|(k, _)| allowed.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if patch.is_empty() {
        return one(db, &format!("SELECT * FROM {table} WHERE id=?"), [id]);
    }
    if patch.get("status").is_some_and(terminal) && !patch.contains_key("lifecycle_status") {
        patch.insert("lifecycle_status".into(), Value::String(String::new()));
    }
    patch.insert("updated_at".into(), Value::String(now.into()));
    let assignments = patch
        .keys()
        .map(|k| format!("{k}=?"))
        .collect::<Vec<_>>()
        .join(",");
    let mut args = patch.values().map(value).collect::<Result<Vec<_>>>()?;
    args.push(SqlValue::Text(id.into()));
    let mut clause = "id=?".to_owned();
    if let Some(expected) = a["expected"].as_array().filter(|v| !v.is_empty()) {
        clause.push_str(" AND status IN (SELECT value FROM json_each(?))");
        args.push(SqlValue::Text(serde_json::to_string(expected)?));
    }
    if db.execute(
        &format!("UPDATE {table} SET {assignments} WHERE {clause}"),
        params_from_iter(args),
    )? == 0
    {
        return Ok(Value::Null);
    }
    one(db, &format!("SELECT * FROM {table} WHERE id=?"), [id])
}
