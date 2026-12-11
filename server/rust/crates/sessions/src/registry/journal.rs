//! Durable registry transaction decisions and restart recovery. The intent
//! contains undo records only for changed rows, not a second complete snapshot.
//! A failed commit-decision write has an explicitly uncertain outcome; it must
//! be recovered before exposing authority or admitting another mutation.
use super::{Error, Records, Result, disk};
use crate::deletion::outbox::Ticket;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, sync::Arc};
pub(super) const NAME: &str = "session-transaction.json";
pub(super) enum Outcome {
    Committed {
        cleanup_pending: bool,
    },
    Aborted {
        error: Error,
        recovery_required: bool,
    },
    Uncertain(Error),
}
pub(super) trait Io {
    fn enqueue_cleanup(&self, effects: &[Ticket]) -> Result<()> {
        if effects.is_empty() {
            Ok(())
        } else {
            Err(Error::storage("cleanup outbox unavailable"))
        }
    }
    fn snapshot(&self) -> Result<Option<Vec<u8>>>;
    fn intent(&self) -> Result<Option<Vec<u8>>>;
    fn write_intent(&self, bytes: &[u8]) -> Result<()>;
    fn write_snapshot(&self, bytes: &[u8]) -> Result<()>;
    fn remove_snapshot(&self) -> Result<()>;
    fn clear_intent(&self) -> Result<()>;
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn encode(records: &Records) -> Result<Vec<u8>> {
    serde_json::to_vec(records).map_err(|e| Error::storage(e.to_string()))
}
fn decode(bytes: &[u8]) -> Result<Records> {
    disk::decode(
        std::str::from_utf8(bytes).map_err(|_| Error::storage("invalid registry encoding"))?,
    )
}
struct Undo {
    id: String,
    position: Option<usize>,
    before: Option<Arc<Value>>,
}
struct Intent {
    retirements: Vec<Ticket>,
    committed: bool,
    before_hash: Option<String>,
    before_canonical: String,
    after_hash: String,
    undo: Vec<Undo>,
    before_order: Vec<String>,
}
impl Intent {
    fn prepare(
        before: &Records,
        after: &Records,
        raw: Option<&[u8]>,
        after_bytes: &[u8],
    ) -> Result<Self> {
        let before_canonical = digest(&encode(before)?);
        match raw {
            Some(raw) if digest(&encode(&decode(raw)?)?) != before_canonical => {
                return Err(Error::storage(
                    "session snapshot changed outside its registry",
                ));
            }
            None if !before.is_empty() => {
                return Err(Error::storage(
                    "session snapshot disappeared outside its registry",
                ));
            }
            _ => (),
        }
        let mut undo = vec![];
        for (position, (id, row)) in before.iter().enumerate() {
            if after
                .get(id)
                .is_some_and(|next| Arc::ptr_eq(row, next) || **row == **next)
            {
                continue;
            }
            undo.push(Undo {
                id: id.clone(),
                position: Some(position),
                before: Some(row.clone()),
            });
        }
        for id in after.keys().filter(|id| !before.contains_key(*id)) {
            undo.push(Undo {
                id: id.clone(),
                position: None,
                before: None,
            });
        }
        Ok(Self {
            retirements: vec![],
            committed: false,
            before_hash: raw.map(digest),
            before_canonical,
            after_hash: digest(after_bytes),
            undo,
            before_order: before.keys().cloned().collect(),
        })
    }
    fn bytes(&self) -> Result<Vec<u8>> {
        let rows = self
            .undo
            .iter()
            .map(|row| {
                let before = row
                    .before
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|e| Error::storage(e.to_string()))?;
                Ok(json!({"id":row.id,"position":row.position,"before":before}))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut value = json!({"version":1,"phase":if self.committed {"committed"}else{"prepared"},"before_hash":self.before_hash,"before_canonical":self.before_canonical,"after_hash":self.after_hash,"undo":rows,"before_order":self.before_order});
        if !self.retirements.is_empty() {
            value["version"] = json!(2);
            value["retirements"] = json!(self.retirements);
        }
        serde_json::to_vec(&value).map_err(|e| Error::storage(e.to_string()))
    }
    fn parse(bytes: &[u8]) -> Result<Self> {
        fn bad() -> Error {
            Error::storage("invalid session transaction recovery record")
        }
        fn hash(value: &Value) -> Result<String> {
            let text = value.as_str().ok_or_else(bad)?;
            if text.len() != 64
                || !text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            {
                return Err(bad());
            }
            Ok(text.into())
        }
        let text = std::str::from_utf8(bytes).map_err(|_| bad())?;
        let value = agentsdock_contracts::json::parse(text).map_err(|_| bad())?;
        let object = value.as_object().ok_or_else(bad)?;
        let retirements = if value["version"] == 1 && object.len() == 7 {
            vec![]
        } else if value["version"] == 2 && object.len() == 8 {
            let rows = value["retirements"]
                .as_array()
                .filter(|r| !r.is_empty())
                .ok_or_else(bad)?;
            let mut ids = HashSet::new();
            let mut effects = vec![];
            for row in rows {
                let ticket = Ticket::parse(row).map_err(|_| bad())?;
                if !ids.insert(ticket.id.clone()) {
                    return Err(bad());
                }
                effects.push(ticket);
            }
            effects
        } else {
            return Err(bad());
        };
        if !object.contains_key("before_hash") {
            return Err(bad());
        }
        let committed = match value["phase"].as_str() {
            Some("committed") => true,
            Some("prepared") => false,
            _ => return Err(bad()),
        };
        let before_hash = if value["before_hash"].is_null() {
            None
        } else {
            Some(hash(&value["before_hash"])?)
        };
        let before_canonical = hash(&value["before_canonical"])?;
        let after_hash = hash(&value["after_hash"])?;
        let before_order = value["before_order"]
            .as_array()
            .ok_or_else(bad)?
            .iter()
            .map(|id| id.as_str().map(str::to_owned).ok_or_else(bad))
            .collect::<Result<Vec<_>>>()?;
        let order_index = before_order
            .iter()
            .enumerate()
            .map(|(position, id)| (id.as_str(), position))
            .collect::<std::collections::HashMap<_, _>>();
        if order_index.len() != before_order.len() {
            return Err(bad());
        }
        let mut ids = HashSet::new();
        let mut positions = HashSet::new();
        let mut undo = vec![];
        for row in value["undo"].as_array().ok_or_else(bad)? {
            if row.as_object().is_none_or(|row| {
                row.len() != 3
                    || !["id", "before", "position"]
                        .iter()
                        .all(|key| row.contains_key(*key))
            }) {
                return Err(bad());
            }
            let id = row["id"].as_str().ok_or_else(bad)?.to_owned();
            if !ids.insert(id.clone()) {
                return Err(bad());
            }
            let (position, before) = if row["before"].is_null() {
                if !row["position"].is_null() {
                    return Err(bad());
                }
                if order_index.contains_key(id.as_str()) {
                    return Err(bad());
                }
                (None, None)
            } else {
                let position = usize::try_from(row["position"].as_u64().ok_or_else(bad)?)
                    .map_err(|_| bad())?;
                if order_index.get(id.as_str()) != Some(&position) {
                    return Err(bad());
                }
                if !positions.insert(position) {
                    return Err(bad());
                }
                let before =
                    agentsdock_contracts::json::parse(row["before"].as_str().ok_or_else(bad)?)
                        .map_err(|_| bad())?;
                if !before.is_object() {
                    return Err(bad());
                }
                (Some(position), Some(Arc::new(before)))
            };
            undo.push(Undo {
                id,
                position,
                before,
            });
        }
        if before_hash.is_none() && before_canonical != digest(&encode(&Records::new())?) {
            return Err(bad());
        }
        for ticket in &retirements {
            let old = undo
                .iter()
                .find(|row| row.id == ticket.id)
                .and_then(|row| row.before.as_ref())
                .ok_or_else(bad)?;
            if Ticket::new(ticket.id.clone(), old)
                .map_err(|_| bad())?
                .generation
                != ticket.generation
            {
                return Err(bad());
            }
        }
        Ok(Self {
            retirements,
            committed,
            before_hash,
            before_canonical,
            after_hash,
            undo,
            before_order,
        })
    }
    fn restore(&self, after: &[u8]) -> Result<Records> {
        let mut records = decode(after)?;
        for row in &self.undo {
            if let Some(before) = &row.before {
                records.insert(row.id.clone(), before.clone());
            } else {
                records.swap_remove(&row.id);
            }
        }
        let mut ordered = Records::with_capacity(self.before_order.len());
        for id in &self.before_order {
            let row = records
                .swap_remove(id)
                .ok_or_else(|| Error::storage("invalid recovery record order"))?;
            ordered.insert(id.clone(), row);
        }
        if !records.is_empty() {
            return Err(Error::storage("unexpected records during recovery"));
        }
        let records = ordered;
        if digest(&encode(&records)?) != self.before_canonical {
            return Err(Error::storage(
                "recovery undo does not match original registry",
            ));
        }
        Ok(records)
    }
}
pub(super) fn recover(io: &dyn Io) -> Result<()> {
    let Some(bytes) = io.intent()? else {
        return io.clear_intent();
    };
    let intent = Intent::parse(&bytes)?;
    let current = io.snapshot()?;
    let hash = current.as_deref().map(digest);
    if intent.committed {
        if hash.as_deref() != Some(intent.after_hash.as_str()) {
            return Err(Error::storage(
                "committed session snapshot conflicts with recovery record",
            ));
        }
        let records = decode(current.as_deref().expect("validated committed snapshot"))?;
        if intent
            .retirements
            .iter()
            .any(|ticket| records.contains_key(&ticket.id))
        {
            return Err(Error::storage(
                "committed retirement still has a live record",
            ));
        }
        io.enqueue_cleanup(&intent.retirements)?;
    } else if intent.before_hash.is_none() && current.is_some() {
        let bytes = current
            .as_deref()
            .filter(|_| hash.as_deref() == Some(intent.after_hash.as_str()))
            .ok_or_else(|| Error::storage("session snapshot conflicts with recovery record"))?;
        if !intent.restore(bytes)?.is_empty() {
            return Err(Error::storage("invalid absent registry recovery"));
        }
        io.remove_snapshot()?;
    } else if hash != intent.before_hash
        && hash.as_deref() != Some(intent.before_canonical.as_str())
    {
        let bytes = current
            .as_deref()
            .filter(|_| hash.as_deref() == Some(intent.after_hash.as_str()))
            .ok_or_else(|| Error::storage("session snapshot conflicts with recovery record"))?;
        let restored = intent.restore(bytes)?;
        if intent.before_hash.is_none() {
            io.remove_snapshot()?;
        } else {
            io.write_snapshot(&encode(&restored)?)?;
        }
    }
    io.clear_intent()
}
pub(super) fn transact(io: &dyn Io, before: &Records, after: &Records) -> Outcome {
    transact_cleanup(io, before, after, &[])
}
pub(super) fn transact_cleanup(
    io: &dyn Io,
    before: &Records,
    after: &Records,
    retired: &[String],
) -> Outcome {
    let prepared = (|| {
        if io.intent()?.is_some() {
            return Err(Error::ownership(
                "native transaction recovery required".into(),
            ));
        }
        let bytes = encode(after)?;
        let original = io.snapshot()?;
        let mut intent = Intent::prepare(before, after, original.as_deref(), &bytes)?;
        let mut ids = HashSet::new();
        for id in retired {
            if !ids.insert(id) {
                continue;
            }
            if let Some(row) = before.get(id) {
                if after.contains_key(id) {
                    return Err(Error::storage("retirement cannot recreate its identity"));
                }
                intent
                    .retirements
                    .push(Ticket::new(id.clone(), row).map_err(|e| Error::storage(e.to_string()))?);
            }
        }
        io.write_intent(&intent.bytes()?)?;
        Ok((intent, bytes))
    })();
    let (mut intent, bytes) = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            return Outcome::Aborted {
                error,
                recovery_required: io.intent().map_or(true, |v| v.is_some()),
            };
        }
    };
    if let Err(error) = io.write_snapshot(&bytes) {
        return Outcome::Aborted {
            error,
            recovery_required: recover(io).is_err(),
        };
    }
    intent.committed = true;
    if let Err(error) = io.write_intent(&match intent.bytes() {
        Ok(bytes) => bytes,
        Err(error) => return Outcome::Uncertain(error),
    }) {
        return Outcome::Uncertain(Error::ownership(format!(
            "transaction commit outcome requires recovery: {error}"
        )));
    }
    Outcome::Committed {
        cleanup_pending: io
            .enqueue_cleanup(&intent.retirements)
            .and_then(|()| io.clear_intent())
            .is_err(),
    }
}
#[cfg(test)]
mod tests;
