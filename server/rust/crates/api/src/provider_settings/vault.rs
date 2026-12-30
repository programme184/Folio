//! Same private per-backend record and immutable binding format as ConnectionStore.
use super::*;
use agentsdock_providers::codex::credentials::NewSelection;
use agentsdock_providers::endpoint::{Authentication, Gemini, Protocol, Target};
use agentsdock_storage::private_directory::Directory;

const FIELDS: [&str; 6] = [
    "base_url",
    "api_key",
    "protocol",
    "model",
    "auth_header",
    "expected_revision",
];
const EVIDENCE: [&str; 9] = [
    "verified",
    "authentication_failed",
    "rate_limited",
    "unsupported",
    "model_unavailable",
    "connection_failed",
    "invalid_response",
    "model_required",
    "cli_update_required",
];

pub(super) fn revision(v: &Value) -> Result<u64> {
    v.as_u64()
        .filter(|r| *r < 9_007_199_254_740_991)
        .ok_or_else(|| error(400, "Refresh the saved endpoint before changing it."))
}
pub(super) enum Endpoint {
    Standard(Target),
    Google(Gemini),
    Cursor(String),
}
pub(super) fn endpoint(backend: &str, v: &mut Value) -> Result<Endpoint> {
    let bad = || error(400, "Invalid endpoint settings.");
    let proto = v["protocol"].as_str().ok_or_else(bad)?.to_owned();
    let auth = v["auth_header"].as_str().ok_or_else(bad)?.to_owned();
    revision(&v["expected_revision"])?;
    if v["model"] == "" {
        v["model"] = Value::Null
    }
    if backend == "cursor" && v["model"].is_null() {
        v["model"] = json!("auto")
    }
    let selection = NewSelection::parse(
        &json!({"base_url":v["base_url"],"api_key":v["api_key"],"model":v["model"]}),
    )
    .map_err(|_| bad())?;
    if selection.base_url().to_lowercase().ends_with("/messages") {
        return Err(bad());
    }
    if backend == "cursor" && v["base_url"] != "https://api2.cursor.sh" {
        return Err(bad());
    }
    v["base_url"] = json!(selection.base_url());
    v["model"] = json!(selection.model());
    let (protocol, auth) = match (backend, proto.as_str(), auth.as_str()) {
        ("claude" | "opencode", "anthropic", "bearer") => {
            (Protocol::Anthropic, Authentication::Bearer)
        }
        ("claude" | "opencode", "anthropic", "x-api-key") => {
            (Protocol::Anthropic, Authentication::ApiKey)
        }
        ("opencode", "responses", "bearer") => (Protocol::Responses, Authentication::Bearer),
        ("opencode", "chat_completions", "bearer") => {
            (Protocol::ChatCompletions, Authentication::Bearer)
        }
        ("gemini", "gemini", "x-goog-api-key") => {
            return Gemini::new(selection)
                .map(Endpoint::Google)
                .ok_or_else(unavailable);
        }
        ("cursor", "cursor", "bearer") => {
            return Ok(Endpoint::Cursor(
                v["api_key"].as_str().ok_or_else(bad)?.to_owned(),
            ));
        }
        _ => return Err(bad()),
    };
    Target::new(selection, protocol, auth)
        .map(Endpoint::Standard)
        .map_err(|_| bad())
}

pub(super) struct Record {
    dir: Directory,
    name: String,
    original: Option<Vec<u8>>,
    pub value: Value,
}
impl Record {
    pub(super) fn read(s: &ServiceState, b: &str, id: Option<&str>) -> Result<Self> {
        s.ownership.validate().map_err(|_| unavailable())?;
        let dir = Directory::open(&s.state_directory, false)
            .and_then(|d| d.child("admin", true))
            .and_then(|d| d.child("provider-connections", true))
            .map_err(|_| unavailable())?;
        let name = match id {
            None => format!("{b}.json"),
            Some(k)
                if k.len() == 32
                    && k.bytes()
                        .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()) =>
            {
                format!("{b}-{k}.json")
            }
            _ => return Err(error(409, "Invalid chat endpoint binding.")),
        };
        let original = dir.read(&name, LIMIT).map_err(|_| unavailable())?;
        let mut value = match &original {
            Some(bytes) => serde_json::from_slice(bytes).map_err(|_| unavailable())?,
            None => json!({"revision":0,"configured":false}),
        };
        revision(&value["revision"]).map_err(|_| unavailable())?;
        if let Some(r) = value.get("revoked_through") {
            revision(r).map_err(|_| unavailable())?;
        }
        if value["configured"].as_bool().ok_or_else(unavailable)? {
            if !FIELDS.iter().all(|k| value.get(k).is_some())
                || !value["checked_at"].is_string()
                || !value["last_result"]
                    .as_str()
                    .is_some_and(|r| EVIDENCE.contains(&r))
            {
                return Err(unavailable());
            }
            endpoint(b, &mut value).map_err(|_| unavailable())?;
        }
        Ok(Self {
            dir,
            name,
            original,
            value,
        })
    }
    fn revoked(&self) -> u64 {
        let r = self.value["revoked_through"].as_u64().unwrap_or(0);
        if self.value["configured"] == true {
            r
        } else {
            r.max(self.value["revision"].as_u64().unwrap())
        }
    }
    pub(super) fn selected(
        &self,
        s: &ServiceState,
        b: &str,
        session: Option<&Value>,
    ) -> Result<Value> {
        let Some(row) = session else {
            return if self.value["configured"] == true {
                Ok(self.value.clone())
            } else {
                Err(error(409, "Connect a custom API first."))
            };
        };
        let disconnected = || {
            error(
                409,
                "Reconnect the original endpoint and key before using this chat.",
            )
        };
        if row["provider_connection"] != "custom" {
            return Err(disconnected());
        }
        let id = row["provider_connection_revision"]
            .as_str()
            .ok_or_else(disconnected)?;
        let mut copy = Self::read(s, b, Some(id))?.value;
        if copy["configured"] != true
            || copy["last_result"] != "verified"
            || self.value["configured"] != true
        {
            return Err(disconnected());
        }
        if copy["revision"].as_u64().unwrap() <= self.revoked() {
            if self.value["last_result"] != "verified"
                || ["base_url", "protocol", "auth_header"]
                    .iter()
                    .any(|&k| copy[k] != self.value[k])
                || !agentsdock_identity::token_matches(
                    copy["api_key"].as_str().unwrap(),
                    self.value["api_key"].as_str(),
                )
            {
                return Err(disconnected());
            }
        }
        if row["model"].as_str().is_some_and(|m| !m.is_empty()) {
            copy["model"] = row["model"].clone()
        }
        Ok(copy)
    }
    pub(super) fn public(&self, b: &str) -> Value {
        let v = &self.value;
        let mut result = json!({"backend":b,"scope":"per_chat","revision":v["revision"],"configured":v["configured"],"has_api_key":v["configured"]});
        for k in [
            "base_url",
            "model",
            "protocol",
            "auth_header",
            "checked_at",
            "last_result",
        ] {
            result[k] = if v["configured"] == true {
                v[k].clone()
            } else {
                Value::Null
            }
        }
        result
    }
    pub(super) fn save(
        &mut self,
        s: &ServiceState,
        b: &str,
        selected: Option<(&Value, &str, &str)>,
    ) -> Result<Value> {
        let old = revision(&self.value["revision"])?;
        revision(&json!(old + 1))?;
        let mut v = json!({"revision":old+1,"configured":selected.is_some(),"revoked_through":self.revoked()});
        if let Some((fields, status, checked)) = selected {
            for k in FIELDS {
                v[k] = fields[k].clone()
            }
            v["expected_revision"] = json!(old);
            endpoint(b, &mut v)?;
            if !EVIDENCE.contains(&status) {
                return Err(unavailable());
            }
            v["last_result"] = json!(status);
            v["checked_at"] = json!(checked);
        } else {
            v["revoked_through"] = json!(old.max(self.revoked()))
        }
        let bytes = serde_json::to_vec(&v).map_err(|_| unavailable())?;
        s.ownership.validate().map_err(|_| unavailable())?;
        self.dir
            .write(&self.name, &bytes, self.original.as_deref(), LIMIT)
            .map_err(|_| unavailable())?;
        self.original = Some(bytes);
        self.value = v;
        Ok(self.public(b))
    }
}
