//! Recovery accepts only the writer's narrowly scoped state transitions.
use super::codec::{credential_name, object, thread_name};
use super::*;
use crate::codex::credentials::{
    Selection,
    store::{epoch, truth},
};
use serde_json::Value;
pub(super) fn validate(
    action: &str,
    before: &Value,
    after: &Value,
    changes: &[Change],
) -> io::Result<()> {
    if action == "save" {
        let keys = [
            "base_url",
            "model",
            "credential_id",
            "connection_epoch",
            "connection_verified",
        ];
        if after
            .as_object()
            .is_none_or(|map| map.keys().any(|key| !keys.contains(&key.as_str())))
            || after.get("connection_verified").is_some_and(|v| v != true)
        {
            return Err(bad());
        }
    }
    let old = before["credential_id"].as_str();
    let mut retained = None;
    for change in changes {
        if let Some(id) = credential_name(&change.name)
            && let Some(raw) = &change.before
        {
            if Some(id) != old || retained.is_some() {
                return Err(bad());
            }
            let previous = object(raw)?;
            let selected = Selection::decode(before, &previous, id.into()).map_err(|_| bad())?;
            let mut expected = previous.clone();
            let public = selected.public();
            expected
                .as_object_mut()
                .ok_or_else(bad)?
                .extend(public.as_object().ok_or_else(bad)?.clone());
            for key in ["model", "legacy_model"] {
                if public.get(key).is_none() {
                    expected.as_object_mut().ok_or_else(bad)?.remove(key);
                }
            }
            expected["api_key"] = previous["api_key"].clone();
            expected["binding"] = Value::from(selected.fingerprint());
            expected["connection_epoch"] = Value::from(epoch(&previous, false).map_err(|_| bad())?);
            if object(&change.after)? != expected {
                return Err(bad());
            }
            retained = Some(selected);
        }
    }
    let fingerprints = retained
        .as_ref()
        .map(|selected| (selected.fingerprint(), selected.legacy_fingerprint()));
    for change in changes.iter().filter(|change| thread_name(&change.name)) {
        let selected = retained.as_ref().ok_or_else(bad)?;
        let (fingerprint, legacy) = fingerprints.as_ref().ok_or_else(bad)?;
        let mut expected = object(change.before.as_ref().ok_or_else(bad)?)?;
        if truth(&expected["credential_id"])
            || (expected["binding"] != fingerprint.as_str()
                && legacy
                    .as_ref()
                    .is_none_or(|fp| expected["binding"] != fp.as_str()))
        {
            return Err(bad());
        }
        expected["binding"] = Value::from(fingerprint.as_str());
        expected["credential_id"] = Value::from(selected.credential_id());
        if object(&change.after)? != expected {
            return Err(bad());
        }
    }
    Ok(())
}
