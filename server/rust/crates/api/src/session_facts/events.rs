//! Whitelisted historical application-event egress.
use super::*;
/// Egress is a whitelist even for application-owned event journals. Historical
/// session snapshots must pass the same public projection as current rows.
pub(crate) fn public_event(event: &Value) -> Option<Value> {
    let mut public = serde_json::Map::new();
    for key in ["seq", "id", "session_id", "type", "ts"] {
        if let Some(value) = event.get(key) {
            public.insert(key.into(), value.clone());
        }
    }
    if event["type"] == "session_created" {
        if let Some(session) = event.get("session") {
            if session["id"] != event["session_id"] {
                return None;
            }
            let facts = if event["native_import"] == true {
                imported(session)?
            } else if session["codex_provider"] == "custom" {
                let mut facts = provider_base(session, Some(true))?;
                let catalog = public_catalog(&session["codex_provider_catalog"])?;
                facts["codex_provider_choice"] = json!("custom");
                facts["codex_provider_control"] = json!({"pending":false,"pending_reason":null,
                    "requested_provider":"custom","active_provider":"custom",
                    "requested_model":session["model"],"requested_effort":session["effort"],"requested_catalog":null,
                    "requested_base_url":catalog["base_url"],"active_base_url":catalog["base_url"]});
                facts["codex_provider_catalog"] = catalog;
                facts
            } else {
                pristine_summary(session, Some(true))?
            };
            let session =
                agentsdock_sessions::projection::public_session(session, &facts, false).ok()?;
            public.insert("session".into(), session);
        }
    } else if event["type"] == "_event_sequence_checkpoint" || event["_pruned_boundary"] == true {
        public.insert("type".into(), json!("_event_sequence_checkpoint"));
        // Private sequence slot. Page and stream projections omit it.
    } else if event["type"] == "history_imported" && event["pruned"] == true {
        public.insert("pruned".into(), json!(true));
        public.insert("message".into(), json!(event["message"].as_str()?));
    } else if event["imported"] == true {
        let fields: &[&str] = match event["type"].as_str()? {
            "history_imported" => &["provider_session_id", "message"],
            "turn_started" => &[
                "prompt",
                "provider_history_sanitized",
                "provider_user_authored",
            ],
            "assistant_text" | "reasoning_summary" => &["text", "phase", "item_id"],
            "turn_finished" => &["result_text", "message"],
            "provider_interruption" => &[],
            _ => return None,
        };
        for k in fields.iter().copied().chain([
            "run_id",
            "backend",
            "imported",
            "metadata_only",
            "provider_runtime_context",
        ]) {
            if let Some(v) = event.get(k) {
                if !v.is_string() && !v.is_boolean() {
                    return None;
                }
                public.insert(k.into(), v.clone());
            }
        }
    } else if event["type"] == "backend_changed" {
        public.insert("old".into(), event["old"].clone());
        public.insert("new".into(), event["new"].clone());
    } else {
        return None;
    }
    Some(Value::Object(public))
}

fn public_catalog(raw: &Value) -> Option<Value> {
    let mut public = serde_json::Map::new();
    raw.as_object()?;
    for key in [
        "configured",
        "available",
        "model",
        "base_url",
        "credential_id",
        "default_model",
        "default_effort",
        "discovery_status",
    ] {
        if let Some(value) = raw.get(key) {
            if if ["configured", "available"].contains(&key) {
                !value.is_boolean()
            } else {
                !value.is_null() && !value.is_string()
            } {
                return None;
            }
            public.insert(key.into(), value.clone());
        }
    }
    let options = |raw: &Value| -> Option<Value> {
        Some(Value::Array(
            raw.as_array()?
                .iter()
                .map(|row| {
                    Some(json!({"value":row["value"].as_str()?,"label":row["label"].as_str()?}))
                })
                .collect::<Option<Vec<_>>>()?,
        ))
    };
    for key in ["models", "efforts"] {
        if let Some(raw) = raw.get(key) {
            public.insert(key.into(), options(raw)?);
        }
    }
    for key in ["model_efforts", "model_capabilities"] {
        if let Some(rows) = raw.get(key) {
            let mut map = serde_json::Map::new();
            for (model, raw) in rows.as_object()? {
                let value = if key == "model_efforts" {
                    options(raw)?
                } else {
                    let mut capability = serde_json::Map::new();
                    for key in [
                        "kind",
                        "compatibility",
                        "reasoning_supported",
                        "reasoning_summary_supported",
                    ] {
                        if let Some(value) = raw.get(key) {
                            if if ["kind", "compatibility"].contains(&key) {
                                !value.is_string()
                            } else {
                                !value.is_null() && !value.is_boolean()
                            } {
                                return None;
                            }
                            capability.insert(key.into(), value.clone());
                        }
                    }
                    if let Some(efforts) = raw.get("reasoning_efforts") {
                        let efforts = efforts
                            .as_array()?
                            .iter()
                            .map(|value| value.as_str().map(str::to_owned))
                            .collect::<Option<Vec<_>>>()?;
                        capability.insert("reasoning_efforts".into(), json!(efforts));
                    }
                    Value::Object(capability)
                };
                map.insert(model.clone(), value);
            }
            public.insert(key.into(), Value::Object(map));
        }
    }
    Some(Value::Object(public))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn historical_custom_catalog_is_whitelisted_at_every_metadata_level() {
        let event = json!({"seq":1,"id":"evt_fixture","session_id":"chat","type":"session_created",
            "_private_authority":"must-not-leak","session":{
                "id":"chat","backend":"codex","codex_provider":"custom","title":"New chat","sort_order":1000,
                "latest_event_seq":1,"latest_event_type":"session_created","_private_authority":"must-not-leak",
                "codex_provider_catalog":{"configured":true,"available":true,"base_url":"https://example.invalid/v1",
                    "model":"model","credential_id":"0123456789abcdef0123456789abcdef","api_key":"must-not-leak",
                    "models":[{"value":"model","label":"Model","api_key":"must-not-leak"}],"efforts":[],
                    "model_efforts":{"model":[{"value":"high","label":"High","api_key":"must-not-leak"}]},
                    "model_capabilities":{"model":{"kind":"chat","compatibility":"verified","reasoning_supported":true,
                        "reasoning_efforts":["high"],"api_key":"must-not-leak"}}},
                "codex_provider_control":{"api_key":"must-not-leak"}}});
        let public = public_event(&event).unwrap();
        assert!(!public.to_string().contains("must-not-leak"));
        assert_eq!(public["session"]["codex_provider"], "custom");
        assert_eq!(
            public["session"]["codex_provider_catalog"]["models"][0],
            json!({"value":"model","label":"Model"})
        );
        assert_eq!(
            public["session"]["codex_provider_control"]["active_base_url"],
            "https://example.invalid/v1"
        );
        let mut malformed = event;
        malformed["session"]["codex_provider_catalog"]["models"][0]["value"] =
            json!({"api_key":"must-not-leak"});
        assert!(public_event(&malformed).is_none());
    }
}
