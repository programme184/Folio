//! Bounded, explicit connection checks. No history, tools or retries.
use super::{Protocol, Target, transport};
use reqwest::{Client, RequestBuilder, header::HeaderValue};
use serde_json::{Value, json};
use std::{collections::HashSet, time::Duration};

const FAILED: &str = "connection_failed";
const INVALID: &str = "invalid_response";
async fn send(
    request: RequestBuilder,
    gemini: bool,
    key_only: bool,
) -> Result<Value, &'static str> {
    let response = request.send().await.map_err(|_| FAILED)?;
    match response.status().as_u16() {
        200 => {}
        400 if key_only => return Err("authentication_failed"),
        401 | 403 => return Err("authentication_failed"),
        429 => return Err("rate_limited"),
        404 if !key_only => return Err("model_unavailable"),
        n if n < 500 && (!gemini || n == 400) => return Err("unsupported"),
        _ => return Err(FAILED),
    }
    let mut budget = 128 * 1024;
    transport::body(response, &mut budget)
        .await
        .map_err(|e| match e {
            transport::BodyError::Network => FAILED,
            _ => INVALID,
        })
}
fn any(items: &Value, check: impl Fn(&Value) -> bool) -> bool {
    items.as_array().is_some_and(|a| a.iter().any(check))
}
fn text(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}
impl Target {
    pub async fn probe_text(&self) -> &'static str {
        let Ok(client) = transport::client(15) else {
            return FAILED;
        };
        if self.model.is_none() {
            return super::credentials::run(&client, self)
                .await
                .status()
                .as_str();
        }
        let prompt = "Connection check. Reply with OK only.";
        let messages = json!([{"role":"user","content":prompt}]);
        let (suffix, body) = match self.protocol {
            Protocol::Responses => (
                "/responses",
                json!({"model":self.model,"input":prompt,"store":false,"max_output_tokens":256}),
            ),
            Protocol::ChatCompletions => (
                "/chat/completions",
                json!({"model":self.model,"messages":messages,"max_tokens":256}),
            ),
            Protocol::Anthropic => (
                if self.base.ends_with("/v1") {
                    "/messages"
                } else {
                    "/v1/messages"
                },
                json!({"model":self.model,"messages":messages,"max_tokens":256}),
            ),
        };
        let Ok(mut headers) = self.headers(true) else {
            return FAILED;
        };
        if self.protocol != Protocol::Anthropic {
            headers.remove("anthropic-version");
        }
        let request = client
            .post(format!("{}{suffix}", self.base))
            .headers(headers)
            .header("content-type", "application/json")
            .body(body.to_string());
        let v = match tokio::time::timeout(Duration::from_secs(20), send(request, false, false))
            .await
        {
            Ok(Ok(v)) => v,
            Ok(Err(e)) => return e,
            _ => return FAILED,
        };
        let valid = match self.protocol {
            Protocol::Anthropic => {
                v["type"] == "message"
                    && any(&v["content"], |b| b["type"] == "text" && text(&b["text"]))
            }
            Protocol::Responses => {
                v["status"] == "completed"
                    && any(&v["output"], |i| {
                        any(&i["content"], |b| {
                            b["type"] == "output_text" && text(&b["text"])
                        })
                    })
            }
            Protocol::ChatCompletions => any(&v["choices"], |i| text(&i["message"]["content"])),
        };
        if valid { "verified" } else { INVALID }
    }
}
fn model_id(id: &str) -> bool {
    id.len() <= 200
        && id.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
fn models(page: &Value) -> Option<Vec<Value>> {
    let mut out = vec![];
    for item in page["models"].as_array()? {
        if !item.is_object() {
            return None;
        }
        let Some(name) = item["name"].as_str() else {
            continue;
        };
        let id = name.strip_prefix("models/").unwrap_or(name);
        if !model_id(id)
            || !any(&item["supportedGenerationMethods"], |v| {
                v == "generateContent"
            })
            || item["outputModalities"]
                .as_array()
                .is_some_and(|a| !a.is_empty() && !a.iter().any(|v| v == "TEXT"))
            || id.split('-').any(|p| p == "tts")
            || id.starts_with("lyria-")
        {
            continue;
        }
        let label = item["displayName"]
            .as_str()
            .filter(|s| {
                !s.is_empty() && s.chars().count() <= 256 && !s.chars().any(char::is_control)
            })
            .unwrap_or(id);
        out.push(json!({"value":id,"label":label}))
    }
    Some(out)
}
pub struct Gemini {
    base: String,
    key: HeaderValue,
    model: Option<String>,
    client: Client,
}
impl Gemini {
    pub fn new(selection: crate::codex::credentials::NewSelection) -> Option<Self> {
        let (mut base, model, token) = selection.into_endpoint_parts();
        if !base.ends_with("/v1") && !base.ends_with("/v1beta") {
            base.push_str("/v1beta")
        }
        let mut key = HeaderValue::from_str(&token).ok()?;
        key.set_sensitive(true);
        Some(Self {
            base,
            key,
            model,
            client: transport::client(10).ok()?,
        })
    }
    pub async fn check(&self) -> &'static str {
        tokio::time::timeout(Duration::from_secs(20), self.probe())
            .await
            .unwrap_or(FAILED)
    }
    async fn probe(&self) -> &'static str {
        let url = format!("{}/models?pageSize=1", self.base);
        let request = if let Some(id) = &self.model {
            if !model_id(id) {
                return "unsupported";
            }
            self.client.post(format!("{}/models/{id}:generateContent",self.base)).header("content-type","application/json")
            .body(json!({"contents":[{"role":"user","parts":[{"text":"Reply OK only."}]}],"generationConfig":{"maxOutputTokens":256}}).to_string())
        } else {
            self.client.get(&url)
        };
        let v = match send(
            request.header("x-goog-api-key", self.key.clone()),
            true,
            self.model.is_none(),
        )
        .await
        {
            Ok(v) => v,
            Err(e) => return e,
        };
        if self.model.is_some() {
            return if any(&v["candidates"], |c| {
                any(&c["content"]["parts"], |p| {
                    p["thought"] != true && text(&p["text"])
                })
            }) {
                "verified"
            } else {
                INVALID
            };
        }
        if models(&v).is_none() {
            return INVALID;
        }
        match self.client.get(url).send().await {
            Ok(r) if matches!(r.status().as_u16(), 400 | 401 | 403) => "verified",
            Ok(_) => "model_required",
            Err(_) => FAILED,
        }
    }
    pub async fn catalog(&self) -> Value {
        let mut rows = vec![];
        let mut seen = HashSet::new();
        let pages = async {
            let mut token = None;
            for _ in 0..5 {
                let mut request = self
                    .client
                    .get(format!("{}/models?pageSize=100", self.base))
                    .header("x-goog-api-key", self.key.clone());
                if let Some(t) = token.take() {
                    request = request.query(&[("pageToken", t)])
                }
                let response = request.send().await.ok()?;
                match response.status().as_u16() {
                    401 | 403 => {
                        rows.clear();
                        return Some("authentication_failed");
                    }
                    200 => {}
                    _ => return None,
                }
                let mut budget = 2 * 1024 * 1024;
                let page = transport::body(response, &mut budget).await.ok()?;
                for model in models(&page)? {
                    let key = self.key.to_str().ok()?;
                    if model["value"].as_str()?.contains(key)
                        || model["label"].as_str()?.contains(key)
                    {
                        continue;
                    }
                    if rows.len() < 512 && seen.insert(model["value"].as_str()?.to_owned()) {
                        rows.push(model)
                    }
                }
                if page["nextPageToken"].is_null() || page["nextPageToken"] == "" {
                    return Some(if rows.is_empty() { "empty" } else { "ready" });
                }
                token = Some(
                    page["nextPageToken"]
                        .as_str()
                        .filter(|s| s.len() <= 4096)?
                        .to_owned(),
                );
            }
            None
        };
        let status = tokio::time::timeout(Duration::from_secs(10), pages)
            .await
            .ok()
            .flatten()
            .unwrap_or(if rows.is_empty() {
                "unavailable"
            } else {
                "partial"
            });
        json!({"models":rows,"discovery_status":status})
    }
}
