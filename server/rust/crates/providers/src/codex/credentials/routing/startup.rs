use super::*;
use serde_json::{Value, json};
fn failed() -> Error {
    Error {
        status: 503,
        message: "The native preserved-ID route could not be verified.",
    }
}
fn contains(actual: &Value, expected: &Value) -> bool {
    if let Some(fields) = expected.as_object() {
        let Some(values) = actual.as_object() else {
            return false;
        };
        fields
            .iter()
            .all(|(key, value)| contains(&actual[key], value))
            && values
                .iter()
                .all(|(key, value)| fields.contains_key(key) || value.is_null())
    } else {
        actual == expected
    }
}
impl PreparedRoute {
    /// Candidate startup never starts/resumes a thread. A custom target key is
    /// submitted only after native isolation/config checks. Every failed
    /// candidate is closed and joined; no request is replayed.
    pub async fn start(self) -> Result<StartedRoute> {
        let client = Client::start(self.config).await.map_err(|_| Error {
            status: 503,
            message: "The preserved-ID native process did not initialize.",
        })?;
        let result = async {
            if let Some(version) = &self.version {
                let actual = client.initialize_result().ok_or_else(failed)?;
                if actual["userAgent"]
                    .as_str()
                    .and_then(|v| v.split_whitespace().next())
                    .and_then(|v| v.split_once('/'))
                    .map(|(_, v)| v)
                    != Some(version.as_str())
                {
                    return Err(failed());
                }
            }
            let response = client
                .request("config/read", json!({"includeLayers":false}))
                .await
                .map_err(|_| failed())?
                .value;
            let config = response
                .get("config")
                .filter(|value| value.is_object())
                .ok_or_else(failed)?;
            match &self.expected {
                Expected::Builtin { base } => {
                    if config["model_provider"] != "openai"
                        || config["openai_base_url"] != *base
                        || config["cli_auth_credentials_store"] != "ephemeral"
                        || !config["model_providers"]["openai"]["model_catalog_url"].is_null()
                    {
                        return Err(failed());
                    }
                }
                Expected::Custom { provider, base } => {
                    let definition = &config["model_providers"][provider];
                    if config["model_provider"] != *provider
                        || config["cli_auth_credentials_store"] != "ephemeral"
                        || definition["base_url"] != *base
                        || definition["requires_openai_auth"] != false
                        || definition["env_key"] != super::super::configuration::ENV_KEY
                    {
                        return Err(failed());
                    }
                }
                Expected::Normal {
                    provider,
                    definition,
                } => {
                    if config["model_provider"] != *provider {
                        return Err(failed());
                    }
                    if let Some(definition) = definition
                        && !contains(&config["model_providers"][provider], definition)
                    {
                        return Err(Error {
                            status: 503,
                            message: "The preserved normal provider configuration did not match its native snapshot.",
                        });
                    }
                }
            }
            if let Authentication::ApiKey(key) = &self.auth {
                let account = client
                    .request("account/read", json!({"refreshToken":false}))
                    .await
                    .map_err(|_| failed())?
                    .value;
                if account.get("account") != Some(&Value::Null) {
                    return Err(failed());
                }
                let login = client
                    .request("account/login/start", json!({"type":"apiKey","apiKey":key}))
                    .await
                    .map_err(|_| failed())?
                    .value;
                if login["type"] != "apiKey" {
                    return Err(failed());
                }
                let account = client
                    .request("account/read", json!({"refreshToken":false}))
                    .await
                    .map_err(|_| failed())?
                    .value;
                if account["account"]["type"] != "apiKey" {
                    return Err(failed());
                }
            }
            Ok(())
        }
        .await;
        if let Err(error) = result {
            client.close().await;
            return Err(error);
        }
        Ok(StartedRoute {
            client,
            evidence: RouteEvidence {
                authority: self.authority,
                identity: self.identity,
                thread: self.thread,
                provider: self.provider,
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_defaults_may_be_null_but_unexpected_auth_or_header_fields_are_rejected() {
        let expected = json!({"requires_openai_auth":true,"http_headers":{"version":"0.177.1"}});
        assert!(contains(
            &json!({"requires_openai_auth":true,"http_headers":{"version":"0.177.1"},"env_key":null}),
            &expected
        ));
        assert!(!contains(
            &json!({"requires_openai_auth":true,"http_headers":{"version":"0.177.1","Authorization":"foreign"}}),
            &expected
        ));
        assert!(!contains(
            &json!({"requires_openai_auth":true,"http_headers":{"version":"0.177.1"},"env_key":"FOREIGN_KEY"}),
            &expected
        ));
    }
}
