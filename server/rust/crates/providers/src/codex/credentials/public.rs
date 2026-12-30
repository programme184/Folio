//! Secret-free settings, catalog and per-chat control projections. These are
//! synchronous application-worker ports; reading them never probes a provider.
use super::{
    Error, Result, Selection, Store,
    capabilities::Subject,
    store::{read, selection},
};
use serde_json::{Value, json};

impl Store {
    pub fn status(&self, available: bool) -> Result<Value> {
        self.ledger.provider_store(|root| {
            let selected=selection(root,None)?;
            let metadata=read(root,"settings.json")?.unwrap_or_else(|| json!({}));
            let public=selected.as_ref().map(Selection::public).unwrap_or(Value::Null);
            let mut status=json!({"available":available,"configured":selected.is_some(),
                "base_url":public["base_url"],"model":public["model"],"credential_id":public["credential_id"],
                "has_api_key":selected.is_some(),"wire_api":"responses"});
            if selected.is_some() && metadata["credential_id"]==public["credential_id"] && metadata["connection_verified"]==true {
                status["connection_verified"]=json!(true);
            }
            Ok(status)
        })
    }

    pub fn for_session(&self, session: &Value, now: f64) -> Result<Option<Selection>> {
        if session["codex_provider"] != "custom" {
            return Ok(None);
        }
        let unavailable = || Error {
            status: 409,
            message: "Configure the custom Codex endpoint before using this chat.",
        };
        if session["_codex_provider_removed"] == true {
            return Err(unavailable());
        }
        let revision = session["codex_provider_revision"]
            .as_str()
            .filter(|revision| !revision.is_empty());
        let mut selected = self.selection(revision)?.ok_or_else(unavailable)?;
        if !session["codex_provider_binding"].is_null()
            && session["codex_provider_binding"] != selected.fingerprint()
            && selected
                .legacy_fingerprint()
                .is_none_or(|legacy| session["codex_provider_binding"] != legacy)
        {
            return Err(Error {
                status: 409,
                message: "This conversation belongs to another Codex endpoint. Start a new Codex chat, or restore its original endpoint.",
            });
        }
        let subject = Subject::saved(&selected);
        let model = session["model"]
            .as_str()
            .filter(|model| !model.is_empty())
            .map(str::to_owned)
            .or_else(|| selected.model.clone());
        let model = if model.is_none() {
            self.cached_catalog(Some(&subject), now)?["default_model"]
                .as_str()
                .filter(|model| !model.is_empty())
                .map(str::to_owned)
        } else {
            model
        };
        if let Some(model) = model {
            selected.model = Some(super::endpoint::model(&json!(model))?);
        }
        Ok(Some(selected))
    }

    pub fn catalog(
        &self,
        available: bool,
        session: Option<&Value>,
        summary: bool,
        now: f64,
    ) -> Result<Value> {
        let selected = match session {
            Some(session) => self.for_session(session, now),
            None => self.selection(None),
        }
        .unwrap_or(None);
        // The picker catalog describes the immutable saved revision's default
        // model; an individual chat's model override remains on its session.
        let selected = selected
            .map(|selected| self.selection(Some(selected.credential_id())))
            .transpose()?
            .flatten();
        let subject = selected.as_ref().map(Subject::saved);
        let catalog = if selected.is_some() {
            self.cached_catalog(subject.as_ref(), now)?
        } else {
            json!({"models":[],"efforts":[],"model_efforts":{},"model_capabilities":{},"default_model":"","default_effort":""})
        };
        let mut result = catalog;
        let public = selected
            .as_ref()
            .map(Selection::public)
            .unwrap_or(Value::Null);
        result["configured"] = json!(selected.is_some());
        result["available"] = json!(available && selected.is_some());
        for key in ["base_url", "model", "credential_id"] {
            result[key] = public[key].clone();
        }
        if summary {
            for key in ["models", "model_efforts", "model_capabilities"] {
                result.as_object_mut().expect("catalog object").remove(key);
            }
        }
        Ok(result)
    }

    pub fn control(
        &self,
        session: &Value,
        available: bool,
        summary: bool,
        now: f64,
    ) -> Result<Value> {
        let mut requested = session.clone();
        let pending = session["_codex_provider_pending"].as_object();
        if let Some(pending) = pending {
            requested
                .as_object_mut()
                .ok_or_else(super::unavailable)?
                .extend(pending.clone());
        }
        let choice = |row: &Value| {
            if row["codex_provider"] == "custom" {
                "custom"
            } else {
                "default"
            }
        };
        let endpoint = |row: &Value| {
            self.for_session(row, now)
                .ok()
                .flatten()
                .map(|selected| selected.public()["base_url"].clone())
                .unwrap_or(Value::Null)
        };
        Ok(
            json!({"pending":pending.is_some(),"pending_reason":if pending.is_some() {session["_codex_provider_pending_reason"].clone()} else {Value::Null},
            "requested_provider":choice(&requested),"active_provider":choice(session),
            "requested_model":requested["model"],"requested_effort":requested["effort"],
            "requested_catalog":if pending.is_some() && choice(&requested)=="custom" {self.catalog(available,Some(&requested),summary,now)?} else {Value::Null},
            "requested_base_url":endpoint(&requested),"active_base_url":endpoint(session)}),
        )
    }
}

impl Selection {
    pub fn with_model(mut self, model: &str) -> Result<Self> {
        self.model = Some(super::endpoint::model(&json!(model))?);
        Ok(self)
    }
    pub fn request_selection(&self) -> super::NewSelection {
        self.input()
    }
    pub fn endpoint_target(
        &self,
        protocol: crate::endpoint::Protocol,
        auth: crate::endpoint::Authentication,
    ) -> std::result::Result<crate::endpoint::Target, crate::codex::Error> {
        crate::endpoint::Target::new(self.input(), protocol, auth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codex::persistence::{Binding, ForkLedger};
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    struct Root(std::path::PathBuf);
    impl Drop for Root {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    #[tokio::test]
    async fn generation_persistence_accepts_frozen_aliases_and_canonicalizes_children() {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).unwrap();
        let root = Root(std::env::temp_dir().join(format!(
            "native-generation-persistence-{}",
            uuid::Uuid::from_bytes(nonce).simple()
        )));
        std::fs::create_dir(&root.0).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&root.0, std::fs::Permissions::from_mode(0o700)).unwrap();
        let owner = Arc::new(agentsdock_lifecycle::ProcessOwnership::acquire(&root.0).unwrap());
        let ledger = ForkLedger::open(owner).unwrap();
        let store = Store::new(ledger.clone());
        store.save(super::super::NewSelection::parse(&json!({"base_url":"https://example.invalid/v1","api_key":"synthetic-original-key","model":"model"})).unwrap(),false).unwrap();
        let selected = store.selection(None).unwrap().unwrap();
        let canonical = selected.binding();
        let resolved = store.for_binding(&canonical).unwrap();
        let port = store.runtime_persistence(&resolved).unwrap();
        let mut parents = vec![];
        for (index, alias) in resolved.aliases().iter().enumerate() {
            let parent = format!("source-{index}");
            ledger.record_created(&parent, alias).unwrap();
            ledger.resolve(&parent, alias).unwrap();
            port.validate_source(&parent).await.unwrap();
            parents.push(parent);
        }
        port.created("child").await.unwrap();
        assert!(ledger.is_pending("child"));
        assert_eq!(ledger.binding("child").unwrap(), Some(canonical.record()));
        assert!(port.validate_source("child").await.is_err());
        ledger.resolve("child", &canonical).unwrap();
        port.validate_source("child").await.unwrap();
        let foreign = Binding::custom("f".repeat(64), None).unwrap();
        ledger.record_created("foreign", &foreign).unwrap();
        ledger.resolve("foreign", &foreign).unwrap();
        assert!(port.validate_source("foreign").await.is_err());
        let failure = port.created("foreign").await.unwrap_err();
        assert!(!failure.allow_retire);
        assert_eq!(ledger.binding("foreign").unwrap(), Some(foreign.record()));
        store.reset().unwrap();
        assert!(store.runtime_persistence(&resolved).is_err());
        for parent in parents {
            port.validate_source(&parent).await.unwrap();
        }
    }
}
