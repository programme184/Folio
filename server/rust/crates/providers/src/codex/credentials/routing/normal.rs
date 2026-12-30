//! Capture native provider identity from the SDK, never client request JSON.
//! The normal SDK performs its own configuration/auth discovery. No native
//! rollout, session database or login file is edited by this bridge.
use super::*;
use serde_json::{Value, json};
pub struct NativeSnapshot {
    config: Config,
    thread: String,
    saved: String,
    normal: String,
    definition: Value,
    version: String,
    configured_saved: bool,
}
fn unsupported() -> Error {
    Error {
        status: 409,
        message: "The saved native provider route is not supported by this bridge.",
    }
}
impl NativeSnapshot {
    pub async fn capture(config: Config, thread: &str) -> Result<Self> {
        if thread.is_empty() || thread.len() > 512 {
            return Err(unsupported());
        }
        let client = Client::start(config.clone())
            .await
            .map_err(|_| unsupported())?;
        let result=async {
            let metadata=client.request("thread/read",json!({"threadId":thread,"includeTurns":false})).await.map_err(|_|unsupported())?.value;
            let record=&metadata["thread"];
            if record["id"]!=thread{return Err(unsupported());}
            let saved=record["modelProvider"].as_str().filter(|id|valid_id(id)).ok_or_else(unsupported)?.to_owned();
            let response=client.request("config/read",json!({"includeLayers":false})).await.map_err(|_|unsupported())?.value;
            let effective=response.get("config").filter(|value|value.is_object()).ok_or_else(unsupported)?;
            let providers=client.request("modelProvider/list",json!({})).await.map_err(|_|unsupported())?.value;
            let normal=providers["defaultProviderId"].as_str().filter(|id|valid_id(id)).ok_or_else(unsupported)?.to_owned();
            let init=client.initialize_result().ok_or_else(unsupported)?;
            let version=init["userAgent"].as_str().and_then(|value|value.split_whitespace().next())
                .and_then(|value|value.split_once('/')).map(|(_,version)|version.to_owned()).ok_or_else(unsupported)?;
            let definition=if normal=="openai" && version=="0.177.1" {
                // Independent config data matching pinned native configurable defaults. The
                // SDK still owns auth, residency, policy and model execution.
                // Reference: codex-rs/model-provider-info/src/lib.rs at
                // openai/codex rust-v0.177.1 (Apache-2.0).
                let mut definition=json!({"name":"OpenAI","wire_api":"responses","requires_openai_auth":true,
                    "supports_websockets":true,"supports_standalone_web_search":true,
                    "http_headers":{"version":version},"env_http_headers":{"OpenAI-Organization":"OPENAI_ORGANIZATION","OpenAI-Project":"OPENAI_PROJECT"}});
                if let Some(base)=effective.get("openai_base_url").filter(|v|!v.is_null()) {
                    if !base.is_string(){return Err(unsupported());}definition["base_url"]=base.clone();
                }
                if let Some(catalog)=effective["model_providers"]["openai"].get("model_catalog_url").filter(|v|!v.is_null()){
                    if !catalog.is_string(){return Err(unsupported());}definition["model_catalog_url"]=catalog.clone();
                }
                definition
            }else{Value::Null};
            Ok((saved,normal,definition,version,effective["model_providers"].get(record["modelProvider"].as_str().expect("checked ID")).is_some()))
        }.await;
        client.close().await;
        let (saved, normal, definition, version, configured_saved) = result?;
        Ok(Self {
            config,
            thread: thread.into(),
            saved,
            normal,
            definition,
            version,
            configured_saved,
        })
    }
    pub fn provider(&self) -> &str {
        &self.saved
    }
    pub fn thread(&self) -> &str {
        &self.thread
    }
    pub fn prepare(self, selected: &Resolved) -> Result<PreparedRoute> {
        let authority = selected.authority().clone();
        if let Some(selection) = selected.selection() {
            let mut prepared = if self.saved == "openai" {
                selection.prepare_openai_route(self.config)?
            } else if self.saved == super::super::configuration::PROVIDER && !self.configured_saved
            {
                let config = selection.configure(self.config);
                PreparedRoute {
                    config,
                    expected: Expected::Custom {
                        provider: self.saved.clone(),
                        base: selection.base_url.clone(),
                    },
                    auth: Authentication::Environment,
                    authority: authority.clone(),
                    identity: selection.route_identity(),
                    thread: None,
                    provider: self.saved.clone(),
                    version: None,
                }
            } else {
                return Err(unsupported());
            };
            prepared.authority = authority;
            prepared.thread = Some(self.thread);
            prepared.version = Some(self.version);
            Ok(prepared)
        } else {
            let mut config = self.config;
            configuration::append(&mut config, "model_provider", &json!(self.saved));
            let expected = if self.saved == self.normal {
                Expected::Normal {
                    provider: self.saved.clone(),
                    definition: None,
                }
            } else if self.saved == super::super::configuration::PROVIDER
                && self.normal == "openai"
                // Only the alias bridge needs a pinned copy of the built-in definition.
                && self.definition.is_object()
                && !self.configured_saved
            {
                configuration::append(&mut config, "model_provider", &json!(self.saved));
                configuration::append_tree(
                    &mut config,
                    &format!("model_providers.{}", self.saved),
                    &self.definition,
                )?;
                Expected::Normal {
                    provider: self.saved.clone(),
                    definition: Some(self.definition),
                }
            } else {
                return Err(unsupported());
            };
            Ok(PreparedRoute {
                config,
                expected,
                auth: Authentication::Native,
                authority,
                identity: None,
                thread: Some(self.thread),
                provider: self.saved,
                version: Some(self.version),
            })
        }
    }
}
pub(super) fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}
