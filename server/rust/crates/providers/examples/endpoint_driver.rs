//! Feature-only fixture. Explicit input/target, never a public HTTP interface.
use agentsdock_providers::{
    codex::credentials::NewSelection,
    endpoint::{Authentication, Protocol, Service, Target},
};
use serde_json::json;
use std::io::{self, Read};
#[tokio::main]
async fn main() {
    let mut text = String::new();
    io::stdin()
        .take(64 * 1024)
        .read_to_string(&mut text)
        .unwrap();
    let input = agentsdock_contracts::json::parse(&text).unwrap();
    if input["op"] == "capability" {
        println!(
            "{}",
            json!({"result":agentsdock_providers::endpoint::discovered_capability(&input["entry"],input["model"].as_str().unwrap(),input.get("native_models"))})
        );
        return;
    }
    let protocol = match input["protocol"].as_str().unwrap_or("responses") {
        "responses" => Protocol::Responses,
        "anthropic" => Protocol::Anthropic,
        "chat_completions" => Protocol::ChatCompletions,
        _ => panic!("unknown fixture protocol"),
    };
    let auth = match input["auth_header"].as_str().unwrap_or("bearer") {
        "bearer" => Authentication::Bearer,
        "x-api-key" => Authentication::ApiKey,
        _ => panic!("unknown fixture authentication"),
    };
    let target = Target::new(
        NewSelection::parse(&input["selection"]).unwrap(),
        protocol,
        auth,
    )
    .unwrap();
    let service = Service::new(16).unwrap();
    let result = if input["op"] == "credentials" || input["op"] == "credentials_proof" {
        service
            .check_credentials(target)
            .unwrap()
            .wait()
            .await
            .map(|report| if input["op"] == "credentials_proof" {
                let claimed=NewSelection::parse(&input["claim"]).unwrap();
                json!({"status":report.status().as_str(),"verifies":report.verifies_codex(&claimed)})
            } else { json!(report.status().as_str()) })
    } else {
        service.discover(target).unwrap().wait().await
    };
    service.shutdown().await.unwrap();
    println!(
        "{}",
        match result {
            Ok(value) => json!({"result":value}),
            Err(_) => json!({"error":"endpoint operation failed"}),
        }
    );
}
