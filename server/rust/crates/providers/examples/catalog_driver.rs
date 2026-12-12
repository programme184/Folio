//! Fixture-only key-free catalog/protocol policy and owned offline CLI checks.
use agentsdock_providers::{codex::catalog, command::Runner};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{self, BufRead},
    path::Path,
};
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line)?;
    let input = agentsdock_contracts::json::parse(&line)?;
    let output = match input["op"].as_str().unwrap_or("") {
        "models" => catalog::models_without_reasoning_defaults(&input["payload"]),
        "isolation" => Ok(catalog::isolated_config()),
        "arguments" => catalog::arguments(&input["config"]).map(|arguments| {
            json!(
                arguments
                    .into_iter()
                    .map(|value| value
                        .into_string()
                        .expect("JSON override arguments are Unicode"))
                    .collect::<Vec<_>>()
            )
        }),
        "protocol" => Ok(
            json!({"fork":catalog::supports_native_side_chat(&input["schema"]),"empty_environments":catalog::supports_empty_turn_environments(&input["schema"])}),
        ),
        "offline" => {
            let workspace = catalog::Workspace::open(Path::new(
                input["workspace"].as_str().ok_or("workspace")?,
            ))?;
            let runner = Runner::new(1)?;
            let environment = input["environment"]
                .as_object()
                .ok_or("complete environment")?
                .iter()
                .map(|(key, value)| {
                    Ok((
                        key.into(),
                        value.as_str().ok_or("environment value")?.into(),
                    ))
                })
                .collect::<Result<BTreeMap<_, _>, Box<dyn std::error::Error>>>()?;
            let executable = Path::new(input["executable"].as_str().ok_or("explicit executable")?);
            workspace
                .verify_protocol(&runner, executable, &environment, true)
                .await?;
            let path = workspace
                .prepare_models(&runner, executable, &environment)
                .await?;
            runner.shutdown().await?;
            Ok(
                json!({"protocol_verified":true,"catalog":serde_json::from_slice::<Value>(&std::fs::read(path)?)?}),
            )
        }
        _ => return Err("unknown fixture operation".into()),
    };
    println!(
        "{}",
        match output {
            Ok(output) => json!({"result":output}),
            Err(error) => json!({"error":format!("{:?}",error.kind)}),
        }
    );
    Ok(())
}
