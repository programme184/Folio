use super::{Protocol, Target, capability, transport};
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::Instant;
#[derive(Default)]
struct Inventory {
    models: Vec<Value>,
    capabilities: serde_json::Map<String, Value>,
}
impl Inventory {
    fn result(self, target: &Target, status: &str) -> Value {
        let mut model_efforts = serde_json::Map::new();
        for (model, capability) in &self.capabilities {
            let allowed = capability["reasoning_efforts"]
                .as_array()
                .expect("normalized capability");
            let efforts = crate::codex::credentials::capabilities::EFFORTS
                .into_iter()
                .filter(|(effort, _)| allowed.contains(&json!(effort)))
                .map(|(value, label)| json!({"value":value,"label":label}))
                .collect::<Vec<_>>();
            model_efforts.insert(model.clone(), json!(efforts));
        }
        json!({"models":self.models,"model_capabilities":self.capabilities,"discovery_status":status,
            "default_model":target.model.as_deref().unwrap_or(""),"efforts":[],"default_effort":"",
            "ok":(["ready","partial","empty"].contains(&status)),"status":if ["ready","partial","empty"].contains(&status){"ready"}else if status=="authentication_failed"{"authentication_failed"}else{"failed"},
            "message":"Endpoint model inventory; model compatibility remains unverified until tested.","model_efforts":model_efforts})
    }
    fn failure(self, target: &Target) -> Value {
        let status = if self.models.is_empty() {
            "unavailable"
        } else {
            "partial"
        };
        self.result(target, status)
    }
}
pub(super) async fn run(client: &reqwest::Client, target: &Target) -> Value {
    let mut inventory = Inventory::default();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut budget = 8 * 1024 * 1024;
    let mut seen = BTreeSet::new();
    let mut after: Option<String> = None;
    for _ in 0..5 {
        if Instant::now() >= deadline {
            return inventory.result(target, "partial");
        }
        let Ok(headers) = target.headers(true) else {
            return inventory.failure(target);
        };
        let mut request = client.get(target.url(false)).headers(headers);
        let anthropic = target.protocol == Protocol::Anthropic && !target.router(false);
        if anthropic {
            request = request.query(&[("limit", "1000")]);
        }
        if let Some(after) = &after {
            request = request.query(&[(if anthropic { "after_id" } else { "after" }, after)]);
        }
        let response = match tokio::time::timeout_at(deadline, request.send()).await {
            Ok(Ok(response)) => response,
            _ => return inventory.failure(target),
        };
        match response.status().as_u16() {
            200 => {}
            401 | 403 => return Inventory::default().result(target, "authentication_failed"),
            _ => return inventory.failure(target),
        }
        let payload =
            match tokio::time::timeout_at(deadline, transport::body(response, &mut budget)).await {
                Ok(Ok(payload)) => payload,
                _ => return inventory.failure(target),
            };
        let Some(entries) = payload["data"].as_array() else {
            return inventory.failure(target);
        };
        for entry in entries.iter().take(2000) {
            let Some(model) = capability::model(&entry["id"]) else {
                continue;
            };
            let Some(capability) = capability::discovered_capability(entry, model, None) else {
                continue;
            };
            if inventory.capabilities.contains_key(model)
                || entry["capabilities"]["tools"] == false
                || entry["supports_tools"] == false
            {
                continue;
            }
            if entry["supported_parameters"]
                .as_array()
                .is_some_and(|values| !values.is_empty() && !values.contains(&json!("tools")))
            {
                continue;
            }
            let label = entry
                .get("display_name")
                .filter(|value| capability::truth(value))
                .unwrap_or(&entry["name"]);
            if target.reflects_key(model) || label.as_str().is_some_and(|v| target.reflects_key(v))
            {
                continue;
            }
            inventory
                .models
                .push(json!({"value":model,"label":capability::label(label,model)}));
            inventory.capabilities.insert(model.into(), capability);
            if inventory.models.len() >= 512 {
                return inventory.result(target, "partial");
            }
        }
        if payload["has_more"] != true {
            let status = if inventory.models.is_empty() {
                "empty"
            } else {
                "ready"
            };
            return inventory.result(target, status);
        }
        let cursor = payload
            .get("last_id")
            .filter(|value| capability::truth(value))
            .or_else(|| entries.last().and_then(|entry| entry.get("id")))
            .and_then(Value::as_str);
        let Some(cursor) = cursor.filter(|cursor| {
            !cursor.is_empty() && cursor.chars().count() <= 256 && !seen.contains(*cursor)
        }) else {
            return inventory.result(target, "partial");
        };
        seen.insert(cursor.to_owned());
        after = Some(cursor.to_owned());
    }
    inventory.result(target, "partial")
}
