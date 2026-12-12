use super::{Error, ErrorKind, instructions::TOOL};
use crate::codex::ServerRequests;
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};
pub(super) struct Tools {
    pub thread: Option<String>,
    pub count: u8,
    pub unexpected: bool,
    pub token: String,
}
impl Tools {
    pub fn new() -> Result<Arc<Mutex<Self>>, Error> {
        let mut nonce = [0u8; 16];
        getrandom::fill(&mut nonce).map_err(|_| {
            Error::local(
                ErrorKind::Protocol,
                "could not create connection check token",
            )
        })?;
        let token = format!("COMPATIBILITY_{}", uuid::Uuid::from_bytes(nonce).simple());
        Ok(Arc::new(Mutex::new(Self {
            thread: None,
            count: 0,
            unexpected: false,
            token,
        })))
    }
    fn response(&mut self, method: &str, params: &Value) -> Option<Value> {
        if method == "item/tool/call"
            && params["threadId"].as_str() == self.thread.as_deref()
            && self.thread.is_some()
            && params["tool"] == TOOL
            && params["arguments"] == json!({})
            && self.count == 0
        {
            self.count += 1;
            Some(json!({"success":true,"contentItems":[{"type":"inputText","text":self.token}]}))
        } else {
            self.unexpected = true;
            (method=="item/tool/call").then(||json!({"success":false,"contentItems":[{"type":"inputText","text":"Only the compatibility ping is available."}]}))
        }
    }
}
pub(super) async fn handle(mut requests: ServerRequests, tools: Arc<Mutex<Tools>>) {
    while let Some(request) = requests.next().await {
        let response = tools
            .lock()
            .expect("probe tool state")
            .response(request.method(), request.params());
        // Unknown methods take the transport's native least-privileged decline.
        if let Some(response) = response
            && request.respond(response).await.is_err()
        {
            tools.lock().expect("probe tool state").unexpected = true;
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_one_empty_ping_for_the_exact_owned_thread_can_receive_a_token() {
        for params in [
            json!({}),
            json!({"threadId":null,"tool":TOOL,"arguments":{}}),
            json!({"threadId":"other","tool":TOOL,"arguments":{}}),
            json!({"threadId":"owned","tool":"other","arguments":{}}),
            json!({"threadId":"owned","tool":TOOL,"arguments":{"bad":true}}),
            json!({"threadId":"owned","tool":TOOL,"arguments":null}),
        ] {
            let tools = Tools::new().unwrap();
            let mut tools = tools.lock().unwrap();
            tools.thread = Some("owned".into());
            let response = tools.response("item/tool/call", &params).unwrap();
            assert_eq!(response["success"], false);
            assert_eq!(tools.count, 0);
            assert!(tools.unexpected);
            assert!(!response.to_string().contains(&tools.token));
        }
        let tools = Tools::new().unwrap();
        let mut tools = tools.lock().unwrap();
        tools.thread = Some("owned".into());
        let params = json!({"threadId":"owned","tool":TOOL,"arguments":{}});
        assert_eq!(
            tools.response("item/tool/call", &params).unwrap()["contentItems"][0]["text"],
            tools.token
        );
        assert_eq!(
            tools.response("item/tool/call", &params).unwrap()["success"],
            false
        );
        assert!(tools.unexpected);
        assert_eq!(tools.count, 1);
        assert!(
            tools
                .response("item/commandExecution/requestApproval", &params)
                .is_none()
        );
    }
}
