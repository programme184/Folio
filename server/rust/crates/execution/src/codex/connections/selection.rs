//! Key-free runtime selection and placeholder provider observations.
use super::*;

impl Connections {
    /// Key-free facts for an already-proven unbound chat. Does not acquire a
    /// runtime lease, start an SDK or discover models on a list/detail read.
    pub async fn provider_facts(&self, row: Value, summary: bool) -> Result<Value> {
        let store = self.inner.store.clone();
        let available = self.inner.options.executable.is_some();
        disk(move || {
            let mut facts=json!({"codex_provider_choice":if row["codex_provider"]=="custom" {"custom"} else {"default"},
                "codex_provider_control":store.control(&row,available,summary,now())?});
            if row["codex_provider"]=="custom" {facts["codex_provider_catalog"]=store.catalog(available,Some(&row),summary,now())?;}
            Ok(facts)
        }).await
    }
    /// Validate and capture the selected immutable revision while the caller
    /// owns registry admission. This value contains no API key.
    pub async fn preview(&self, session: Value, patch: Value) -> Result<Value> {
        let store = self.inner.store.clone();
        disk(move || {
            let mut row = requested(&session);
            let current = row["backend"].as_str().unwrap_or("codex").to_owned();
            let backend = patch["backend"].as_str().unwrap_or(&current).to_lowercase();
            let backend_changed = backend != current;
            let old_provider = if row["codex_provider"] == "custom" {
                "custom"
            } else {
                "default"
            };
            let provider = patch
                .get("codex_provider")
                .map(|value| {
                    if value == "custom" {
                        "custom"
                    } else {
                        "default"
                    }
                })
                .unwrap_or(if backend_changed {
                    "default"
                } else {
                    old_provider
                });
            if provider == "custom" && backend != "codex" {
                return Err(agentsdock_providers::codex::credentials::Error {
                    status: 400,
                    message: "A custom Codex provider requires the Codex backend.",
                });
            }
            let changed = backend_changed || provider != old_provider;
            row["backend"] = json!(backend);
            row["codex_provider"] = json!(provider);
            row["provider_connection"] = json!("default");
            if changed || provider == "default" {
                for key in [
                    "codex_provider_binding",
                    "codex_provider_revision",
                    "_codex_provider_removed",
                ] {
                    row.as_object_mut().expect("session object").remove(key);
                }
            }
            let old_model = row["model"].clone();
            let model = match patch.get("model") {
                Some(value) => value
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(|text| json!(text))
                    .unwrap_or(Value::Null),
                None if changed => Value::Null,
                None => old_model.clone(),
            };
            row["model"] = model;
            row["effort"] = patch.get("effort").cloned().unwrap_or_else(|| {
                if changed || row["model"] != old_model {
                    Value::Null
                } else {
                    row["effort"].clone()
                }
            });
            if provider == "custom"
                && ["backend", "codex_provider", "model", "effort"]
                    .iter()
                    .any(|key| patch.get(*key).is_some())
            {
                let selected = store.for_session(&row, now())?.ok_or(
                    agentsdock_providers::codex::credentials::Error {
                        status: 409,
                        message: "Configure the custom Codex endpoint before using this chat.",
                    },
                )?;
                let catalog = store.cached_catalog(Some(&Subject::saved(&selected)), now())?;
                let public = selected.public();
                row["model"] = public["model"].clone();
                let options =
                    agentsdock_providers::codex::credentials::capabilities::runtime_options(
                        row["model"].as_str(),
                        &catalog,
                        &row["effort"],
                    );
                row["effort"] = options["effort"]
                    .as_str()
                    .filter(|text| !text.is_empty())
                    .map(|text| json!(text))
                    .unwrap_or(Value::Null);
                row["codex_provider_binding"] = json!(selected.fingerprint());
                row["codex_provider_revision"] = json!(selected.credential_id());
            }
            Ok(row)
        })
        .await
    }
}
