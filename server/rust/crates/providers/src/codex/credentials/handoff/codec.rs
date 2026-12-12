use super::*;
pub(super) fn value(bytes: &[u8]) -> Result<Value> {
    agentsdock_contracts::json::parse(std::str::from_utf8(bytes).map_err(|_| unavailable())?)
        .map_err(|_| unavailable())
}
fn bytes(value: &Value) -> Result<Option<Vec<u8>>> {
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_array()
        .filter(|value| value.len() <= super::super::store::LIMIT)
        .ok_or_else(unavailable)?
        .iter()
        .map(|value| {
            value
                .as_u64()
                .and_then(|value| u8::try_from(value).ok())
                .ok_or_else(unavailable)
        })
        .collect::<Result<Vec<_>>>()
        .map(Some)
}
impl PendingHandoff {
    pub(super) fn encode(&self) -> Result<Vec<u8>> {
        let value = json!({"version":1,"committed":self.committed,"thread":self.thread,"before":self.before,"after":self.after,
            "checkpoint":self.checkpoint,"settings":self.settings,"authority":self.authority.record(),"credential":self.credential.as_ref().map(|(name,bytes)|json!({"name":name,"bytes":bytes}))});
        let bytes = serde_json::to_vec(&value).map_err(|_| unavailable())?;
        if bytes.len() > LIMIT {
            return Err(unavailable());
        }
        Ok(bytes)
    }
    pub(super) fn decode(raw: Vec<u8>) -> Result<Self> {
        let record = value(&raw)?;
        let keys = [
            "version",
            "committed",
            "thread",
            "before",
            "after",
            "checkpoint",
            "settings",
            "credential",
            "authority",
        ];
        if raw.len() > LIMIT
            || record.as_object().is_none_or(|map| {
                map.len() != keys.len() || keys.iter().any(|key| !map.contains_key(*key))
            })
            || record["version"] != 1
            || !record["checkpoint"].is_object()
        {
            return Err(unavailable());
        }
        let committed = record["committed"].as_bool().ok_or_else(unavailable)?;
        let thread = if record["thread"].is_null() {
            None
        } else {
            Some(
                record["thread"]
                    .as_str()
                    .filter(|id| {
                        !id.is_empty()
                            && id.len() <= 512
                            && trim(id) == *id
                            && !id.chars().any(char::is_control)
                    })
                    .ok_or_else(unavailable)?
                    .to_owned(),
            )
        };
        let before = bytes(&record["before"])?;
        let after = bytes(&record["after"])?;
        if thread.is_none() && (before.is_some() || after.is_some())
            || thread.is_some() && after.is_none()
        {
            return Err(unavailable());
        }
        for bytes in [&before, &after].into_iter().flatten() {
            Binding::parse(&value(bytes)?)?;
        }
        let settings = bytes(&record["settings"])?;
        let authority = Binding::parse(&record["authority"])?;
        if let Some(after) = &after
            && Binding::parse(&value(after)?)? != authority
        {
            return Err(unavailable());
        }
        let credential = if record["credential"].is_null() {
            None
        } else {
            let credential = &record["credential"];
            let name = credential["name"].as_str().ok_or_else(unavailable)?;
            let id = name
                .strip_prefix("credential-")
                .and_then(|value| value.strip_suffix(".json"))
                .filter(|id| super::super::store::revision(id))
                .ok_or_else(unavailable)?;
            if credential.as_object().is_none_or(|value| value.len() != 2) || id.len() != 32 {
                return Err(unavailable());
            }
            Some((
                name.to_owned(),
                bytes(&credential["bytes"])?.ok_or_else(unavailable)?,
            ))
        };
        Ok(Self {
            bytes: raw,
            committed,
            thread,
            before,
            after,
            checkpoint: record["checkpoint"].clone(),
            settings,
            credential,
            authority,
        })
    }
}
