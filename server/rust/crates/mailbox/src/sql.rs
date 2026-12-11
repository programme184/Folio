//! Borrowed SQLite adapter; does not open, commit or allocate another connection.
use crate::{Result, model};
use rusqlite::{
    Connection, Params, Row,
    types::{Value as SqlValue, ValueRef},
};
use serde_json::{Map, Value};
pub(crate) const JOIN: &str =
    "chat_mailbox_messages m JOIN cross_chat_envelopes e ON e.id=m.message_id";
pub(crate) const VALID: &str = "m.excluded_at IS NULL AND e.status='stored' AND e.delivery_mode='mailbox' AND e.kind='instruction' AND e.authorization_kind='configured_route' AND e.source_session_id=m.source_session_id AND e.target_session_id=m.target_session_id AND e.authorization_pair_id=m.pair_id";
pub(crate) const COLUMNS: &str = "m.*, e.body AS original_body, e.target_body, e.message_revision, e.created_at, e.source_run_id, e.source_user_instruction, e.source_user_delegation_action";
pub(crate) fn row(row: &Row<'_>) -> rusqlite::Result<Value> {
    let mut object = Map::new();
    for (i, name) in row.as_ref().column_names().enumerate() {
        let value = match row.get_ref(i)? {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(n) => Value::from(n),
            ValueRef::Real(n) => Value::from(n),
            ValueRef::Text(_) => Value::String(row.get::<_, String>(i)?),
            ValueRef::Blob(_) => {
                return Err(rusqlite::Error::InvalidColumnType(
                    i,
                    name.into(),
                    rusqlite::types::Type::Blob,
                ));
            }
        };
        object.insert(name.into(), value);
    }
    Ok(Value::Object(object))
}
pub(crate) fn query(db: &Connection, sql: &str, args: impl Params) -> Result<Vec<Value>> {
    Ok(db
        .prepare(sql)?
        .query_map(args, row)?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}
pub(crate) fn one(db: &Connection, sql: &str, args: impl Params) -> Result<Option<Value>> {
    let mut statement = db.prepare(sql)?;
    let mut rows = statement.query(args)?;
    Ok(rows.next()?.map(row).transpose()?)
}
pub(crate) fn scope(
    target: &str,
    source: Option<&str>,
    pairs: &[String],
) -> Result<(String, Vec<SqlValue>)> {
    let mut clause = format!(
        "{VALID} AND m.target_session_id=? AND m.pair_id IN (SELECT value FROM json_each(?))"
    );
    let mut args = vec![
        SqlValue::Text(model::identifier(target)?.into()),
        SqlValue::Text(model::pairs(pairs)?),
    ];
    if let Some(source) = source.filter(|s| !s.is_empty()) {
        clause.push_str(" AND m.source_session_id=?");
        args.push(SqlValue::Text(model::identifier(source)?.into()));
    }
    Ok((clause, args))
}
