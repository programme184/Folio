use super::super::persistence::Binding;
use super::{Result, endpoint, unavailable};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
/// Sensitive selection is neither serializable nor derived-Debug. Public
/// projections cannot accidentally include the key; configuration owns exposure.
pub struct Selection {
    pub(super) base_url: String,
    pub(super) model: Option<String>,
    pub(super) legacy_model: Option<String>,
    pub(super) credential: String,
    pub(super) key: String,
}
impl std::fmt::Debug for Selection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomCodexSelection(<redacted>)")
    }
}
fn hash(value: Value) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&value).expect("ASCII provider identity"))
    )
}
pub(super) fn endpoint_fingerprint(url: &str) -> String {
    hash(json!([url]))
}
impl Selection {
    pub(super) fn decode(source: &Value, record: &Value, credential: String) -> Result<Self> {
        let base_url = endpoint::normalize(source["base_url"].as_str().ok_or_else(unavailable)?)?;
        let model = source
            .get("model")
            .filter(|v| !v.is_null())
            .map(endpoint::model)
            .transpose()?;
        let legacy = record
            .get("legacy_model")
            .filter(|v| super::store::truth(v))
            .or_else(|| source.get("model"));
        let legacy_model = legacy
            .filter(|v| super::store::truth(v))
            .map(endpoint::model)
            .transpose()?;
        let key = record["api_key"]
            .as_str()
            .filter(|key| {
                !key.is_empty() && key.len() <= 4096 && key.bytes().all(|c| (33..=126).contains(&c))
            })
            .ok_or_else(unavailable)?
            .to_owned();
        let selected = Self {
            base_url,
            model,
            legacy_model,
            credential,
            key,
        };
        if record["binding"] != selected.fingerprint()
            && selected
                .legacy_fingerprint()
                .is_none_or(|fp| record["binding"] != fp)
        {
            return Err(unavailable());
        }
        Ok(selected)
    }
    pub fn fingerprint(&self) -> String {
        endpoint_fingerprint(&self.base_url)
    }
    pub fn legacy_fingerprint(&self) -> Option<String> {
        self.legacy_model
            .as_ref()
            .or(self.model.as_ref())
            .map(|model| hash(json!([self.base_url, model])))
    }
    pub fn credential_id(&self) -> &str {
        &self.credential
    }
    pub fn binding(&self) -> Binding {
        Binding::custom(self.fingerprint(), Some(self.credential.clone()))
            .expect("validated credential binding")
    }
    pub fn public(&self) -> Value {
        let mut value = json!({"base_url":self.base_url,"credential_id":self.credential});
        if let Some(model) = &self.model {
            value["model"] = json!(model);
        }
        if let Some(model) = &self.legacy_model {
            value["legacy_model"] = json!(model);
        }
        value
    }
    pub(super) fn matches(&self, binding: &Binding) -> bool {
        let record = binding.record();
        (record["binding"] == self.fingerprint()
            || self
                .legacy_fingerprint()
                .is_some_and(|fp| record["binding"] == fp))
            && (record["credential_id"].is_null() || record["credential_id"] == self.credential)
    }
}
