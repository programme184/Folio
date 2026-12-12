//! Validated user fields, separate from trusted connectivity observations.
use super::*;
use serde_json::{Value, json};
pub struct NewSelection {
    base_url: String,
    model: Option<String>,
    key: String,
}
impl std::fmt::Debug for NewSelection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NewCodexSelection(<redacted>)")
    }
}
impl NewSelection {
    pub(crate) fn into_endpoint_parts(self) -> (String, Option<String>, String) {
        (self.base_url, self.model, self.key)
    }
    pub(super) fn snapshot(&self) -> Self {
        Self {
            base_url: self.base_url.clone(),
            key: self.key.clone(),
            model: self.model.clone(),
        }
    }
    pub(crate) fn catalog_key(&self) -> String {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(self.base_url.as_bytes());
        hash.update([0]);
        hash.update(self.key.as_bytes());
        format!("{:x}", hash.finalize())
    }
    pub(super) fn set_model(&mut self, model: Option<&str>) -> Result<()> {
        self.model = model
            .map(|model| super::endpoint::model(&json!(model)))
            .transpose()
            .map_err(|_| Error {
                status: 400,
                message: "Enter a model ID without whitespace or control characters.",
            })?;
        Ok(())
    }
    pub fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }
    pub fn base_url(&self) -> &str {
        &self.base_url
    }
    pub fn native_config(&self) -> Value {
        super::configuration::native_config(&self.base_url, self.model.as_deref())
    }
    pub fn configure(&self, config: crate::codex::Config) -> crate::codex::Config {
        super::configuration::configure(config, &self.base_url, self.model.as_deref(), &self.key)
    }
    pub(crate) fn probe_identity(&self) -> [u8; 32] {
        use sha2::{Digest, Sha256};
        Sha256::digest(
            serde_json::to_vec(&json!([self.base_url, self.key, self.model]))
                .expect("validated provider identity"),
        )
        .into()
    }
    pub fn parse(value: &Value) -> Result<Self> {
        let invalid = || Error {
            status: 400,
            message: "Provide only the endpoint, API key and optional model.",
        };
        let object = value.as_object().ok_or_else(invalid)?;
        if !object.contains_key("base_url")
            || !object.contains_key("api_key")
            || object
                .keys()
                .any(|key| !["base_url", "api_key", "model"].contains(&key.as_str()))
        {
            return Err(invalid());
        }
        let base_url = endpoint::normalize(value["base_url"].as_str().ok_or_else(invalid)?)
            .map_err(|_| Error {
                status: 400,
                message: "Enter a valid HTTPS or loopback HTTP provider base URL.",
            })?;
        let model = value
            .get("model")
            .filter(|value| !value.is_null())
            .map(endpoint::model)
            .transpose()
            .map_err(|_| Error {
                status: 400,
                message: "Enter a model ID without whitespace or control characters.",
            })?;
        let key = value["api_key"]
            .as_str()
            .filter(|key| {
                !key.is_empty() && key.len() <= 4096 && key.bytes().all(|c| (33..=126).contains(&c))
            })
            .ok_or(Error {
                status: 400,
                message: "API key must contain 1 to 4096 printable characters without whitespace.",
            })?
            .into();
        Ok(Self {
            base_url,
            model,
            key,
        })
    }
    pub(super) fn fingerprint(&self) -> String {
        super::selection::endpoint_fingerprint(&self.base_url)
    }
    pub(super) fn record(&self) -> Value {
        let mut value = json!({"base_url":self.base_url,"api_key":self.key});
        if let Some(model) = &self.model {
            value["model"] = json!(model);
        }
        value
    }
}
impl super::Selection {
    pub(super) fn input(&self) -> NewSelection {
        NewSelection {
            base_url: self.base_url.clone(),
            key: self.key.clone(),
            model: self.model.clone(),
        }
    }
}
