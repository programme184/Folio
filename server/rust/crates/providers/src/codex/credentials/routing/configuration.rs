//! Built-in provider IDs cannot be overridden. Use native openai_base_url and
//! ephemeral native API-key login, leaving provider identity and policy intact.
use super::*;
use serde_json::json;
pub(super) fn custom_openai(
    mut config: Config,
    url: &str,
    model: Option<&str>,
    key: &str,
) -> Result<Config> {
    config.environment.retain(|key, _| {
        !key.to_str().is_some_and(|key| {
            [
                "OPENAI_API_KEY",
                "CODEX_API_KEY",
                "OPENAI_AUTH_TOKEN",
                "OPENAI_BASE_URL",
                "OPENAI_API_BASE",
                "OPENAI_ORGANIZATION",
                "OPENAI_PROJECT",
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
                "NO_PROXY",
                super::super::configuration::ENV_KEY,
            ]
            .contains(&key.to_uppercase().as_str())
        })
    });
    config.sensitive_values.push(key.to_owned());
    config.environment.insert("RUST_LOG".into(), "off".into());
    for (field, value) in [
        ("model_provider", json!("openai")),
        ("openai_base_url", json!(url)),
        ("cli_auth_credentials_store", json!("ephemeral")),
        ("model_reasoning_summary", json!("none")),
    ] {
        config
            .app_server_args
            .extend(["-c".into(), format!("{field}={value}").into()]);
    }
    if let Some(model) = model {
        config
            .app_server_args
            .extend(["-c".into(), format!("model={}", json!(model)).into()]);
    }
    Ok(config)
}
pub(super) fn append(config: &mut Config, field: &str, value: &serde_json::Value) {
    config
        .app_server_args
        .extend(["-c".into(), format!("{field}={value}").into()]);
}
pub(super) fn append_tree(
    config: &mut Config,
    path: &str,
    value: &serde_json::Value,
) -> Result<()> {
    if let Some(fields) = value.as_object() {
        for (key, value) in fields {
            if !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                return Err(Error {
                    status: 409,
                    message: "The native route configuration field cannot be safely projected.",
                });
            }
            append_tree(config, &format!("{path}.{key}"), value)?;
        }
    } else if !value.is_null() {
        append(config, path, value);
    }
    Ok(())
}
