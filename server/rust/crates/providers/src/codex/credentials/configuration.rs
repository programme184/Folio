//! Explicit configuration and secret isolation; no SDK start or login discovery.
use super::{Resolved, Selection};
use crate::codex::Config;
use serde_json::{Value, json};
pub const ENV_KEY: &str = "AGENTSDOCK_CODEX_PROVIDER_API_KEY";
pub const PROTECTED_ENVIRONMENT_KEYS: [&str; 4] = [
    ENV_KEY,
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "OPENAI_AUTH_TOKEN",
];
pub const PROVIDER: &str = "agentsdock_custom";
pub(super) fn native_config(base_url: &str, model: Option<&str>) -> Value {
    let mut config = json!({"model_provider":PROVIDER,"model_reasoning_summary":"none","model_providers":{PROVIDER:{"name":"AgentsDock custom endpoint","base_url":base_url,"env_key":ENV_KEY,"requires_openai_auth":false,"wire_api":"responses","supports_websockets":false}},"shell_environment_policy.exclude":[ENV_KEY,"OPENAI_API_KEY","CODEX_API_KEY","OPENAI_AUTH_TOKEN"]});
    if let Some(model) = model {
        config["model"] = json!(model);
    }
    config
}
pub(super) fn configure(
    mut config: Config,
    base_url: &str,
    model: Option<&str>,
    key: &str,
) -> Config {
    config.environment.retain(|key, _| {
        !key.to_str().is_some_and(|key| {
            [
                "OPENAI_API_KEY",
                "CODEX_API_KEY",
                "OPENAI_AUTH_TOKEN",
                "OPENAI_BASE_URL",
                "OPENAI_API_BASE",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
                "NO_PROXY",
                ENV_KEY,
            ]
            .contains(&key.to_uppercase().as_str())
        })
    });
    config
        .environment
        .insert(ENV_KEY.into(), key.to_owned().into());
    config.environment.insert("RUST_LOG".into(), "off".into());
    config.sensitive_values.push(key.to_owned());
    fn add(config: &mut Config, key: String, value: &Value) {
        if let Some(map) = value.as_object() {
            for (child, value) in map {
                add(config, format!("{key}.{child}"), value);
            }
        } else {
            config.app_server_args.push("-c".into());
            config.app_server_args.push(format!("{key}={value}").into());
        }
    }
    for (key, value) in native_config(base_url, model)
        .as_object()
        .expect("native config schema")
    {
        add(&mut config, key.clone(), value);
    }
    add(
        &mut config,
        "cli_auth_credentials_store".into(),
        &json!("ephemeral"),
    );
    config
}
impl Selection {
    pub fn native_config(&self) -> Value {
        native_config(&self.base_url, self.model.as_deref())
    }
    pub fn configure(&self, config: Config) -> Config {
        configure(config, &self.base_url, self.model.as_deref(), &self.key)
    }
}
impl Resolved {
    pub fn configure(&self, config: Config) -> Config {
        match &self.selection {
            Some(selection) => selection.configure(config),
            None => config,
        }
    }
}
