use super::*;
use crate::codex::credentials::{
    Selection,
    store::{epoch, revision},
};
use serde_json::{Value, json};
use std::collections::BTreeSet;
pub(super) fn object(bytes: &[u8]) -> io::Result<Value> {
    if bytes.len() > super::super::store::LIMIT {
        return Err(bad());
    }
    let value = agentsdock_contracts::json::parse(std::str::from_utf8(bytes).map_err(|_| bad())?)
        .map_err(|_| bad())?;
    if !value.is_object() {
        return Err(bad());
    }
    Ok(value)
}
pub(super) fn credential_name(name: &str) -> Option<&str> {
    name.strip_prefix("credential-")
        .and_then(|name| name.strip_suffix(".json"))
        .filter(|id| revision(id))
}
pub(in crate::codex::credentials) fn thread_name(name: &str) -> bool {
    name.strip_prefix("thread-")
        .and_then(|name| name.strip_suffix(".json"))
        .is_some_and(|fp| {
            fp.len() == 64
                && fp
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        })
}
fn raw(value: &Value) -> io::Result<Option<Vec<u8>>> {
    if value.is_null() {
        Ok(None)
    } else {
        let bytes = value.as_str().ok_or_else(bad)?.as_bytes().to_vec();
        object(&bytes)?;
        Ok(Some(bytes))
    }
}
fn text(bytes: Option<&[u8]>) -> io::Result<Value> {
    bytes
        .map(|bytes| {
            std::str::from_utf8(bytes)
                .map(|text| json!(text))
                .map_err(|_| bad())
        })
        .transpose()
        .map(|value| value.unwrap_or(Value::Null))
}
impl Intent {
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut changes = Vec::new();
        for change in &self.changes {
            changes.push(json!({"name":change.name,"before":text(change.before.as_deref())?,"after":text(Some(&change.after))?}));
        }
        let bytes=serde_json::to_vec(&json!({"version":1,"phase":if self.committed{"committed"}else{"prepared"},"action":self.action,"before":text(self.before.as_deref())?,"after":text(self.after.as_deref())?,"changes":changes})).map_err(|_|bad())?;
        if bytes.len() > LIMIT {
            return Err(bad());
        }
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > LIMIT {
            return Err(bad());
        }
        let value =
            agentsdock_contracts::json::parse(std::str::from_utf8(bytes).map_err(|_| bad())?)
                .map_err(|_| bad())?;
        let keys = ["version", "phase", "action", "before", "after", "changes"];
        if value.as_object().is_none_or(|map| {
            map.len() != keys.len() || keys.iter().any(|key| !map.contains_key(*key))
        }) || value["version"] != 1
        {
            return Err(bad());
        }
        let committed = match value["phase"].as_str() {
            Some("prepared") => false,
            Some("committed") => true,
            _ => return Err(bad()),
        };
        let action = value["action"]
            .as_str()
            .filter(|value| ["save", "reset", "retain"].contains(value))
            .ok_or_else(bad)?
            .to_owned();
        let before = raw(&value["before"])?;
        let after = raw(&value["after"])?;
        let before_meta = before
            .as_ref()
            .map(|bytes| object(bytes))
            .transpose()?
            .unwrap_or_else(|| json!({}));
        let after_meta = after
            .as_ref()
            .map(|bytes| object(bytes))
            .transpose()?
            .unwrap_or_else(|| json!({}));
        let old_epoch = epoch(&before_meta, true).map_err(|_| bad())?;
        let rows = value["changes"]
            .as_array()
            .filter(|rows| rows.len() <= MAX_CHANGES)
            .ok_or_else(bad)?;
        let mut changes = Vec::new();
        let mut names = BTreeSet::new();
        for row in rows {
            if row.as_object().is_none_or(|map| {
                map.len() != 3
                    || !["name", "before", "after"]
                        .iter()
                        .all(|key| map.contains_key(*key))
            }) {
                return Err(bad());
            }
            let name = row["name"].as_str().ok_or_else(bad)?.to_owned();
            if (!thread_name(&name) && credential_name(&name).is_none())
                || !names.insert(name.clone())
            {
                return Err(bad());
            }
            let before = raw(&row["before"])?;
            let after = raw(&row["after"])?.ok_or_else(bad)?;
            let record = object(&after)?;
            if let Some(id) = credential_name(&name) {
                Selection::decode(&record, &record, id.into()).map_err(|_| bad())?;
                epoch(&record, false).map_err(|_| bad())?;
            } else {
                crate::codex::persistence::Binding::parse(&record)?;
            }
            changes.push(Change {
                name,
                before,
                after,
            });
        }
        match action.as_str() {
            "retain" => {
                if before != after || changes.iter().any(|change| change.before.is_none()) {
                    return Err(bad());
                }
            }
            "reset" => {
                if after_meta != json!({"connection_epoch":old_epoch+1})
                    || changes.iter().any(|change| change.before.is_none())
                {
                    return Err(bad());
                }
            }
            "save" => {
                let id = after_meta["credential_id"]
                    .as_str()
                    .filter(|id| revision(id))
                    .ok_or_else(bad)?;
                if before_meta["credential_id"] == id
                    || epoch(&after_meta, true).map_err(|_| bad())? != old_epoch
                    || after_meta.get("api_key").is_some()
                {
                    return Err(bad());
                }
                let change = changes
                    .iter()
                    .find(|change| {
                        change.name == format!("credential-{id}.json") && change.before.is_none()
                    })
                    .ok_or_else(bad)?;
                let record = object(&change.after)?;
                Selection::decode(&after_meta, &record, id.into()).map_err(|_| bad())?;
                if epoch(&record, false).map_err(|_| bad())? != old_epoch
                    || changes
                        .iter()
                        .filter(|change| change.before.is_none())
                        .count()
                        != 1
                {
                    return Err(bad());
                }
            }
            _ => unreachable!(),
        }
        super::contract::validate(&action, &before_meta, &after_meta, &changes)?;
        Ok(Self {
            action,
            committed,
            before,
            after,
            changes,
        })
    }
}
