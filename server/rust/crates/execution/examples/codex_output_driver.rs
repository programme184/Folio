//! Pure native output differential fixture; no filesystem, provider or HTTP.
use agentsdock_execution::codex::output::{Projector, text, tools};
use serde_json::json;
use std::io::{self, BufRead, Write};
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut projector = Projector::new("run".into(), "thread".into())?;
    for line in io::stdin().lock().lines() {
        let op = agentsdock_contracts::json::parse(&line?)?;
        let result = match op["op"].as_str().unwrap_or("") {
            "helpers" => {
                let item = &op["item"];
                json!({"summary":text::summary(item),"plaintext":text::plaintext(item),"plan":text::plan(item),
                "tool":tools::describe(item),"result":tools::result(item,op["delta"].as_str().unwrap_or("")),"receivers":tools::receivers(item),
                "error":text::error(&op["error"]),"retry":text::retry(&op["params"],op["message"].as_str().unwrap_or("")),
                "clean":text::clean(op["text"].as_str().unwrap_or(""))})
            }
            "reset" => {
                projector = Projector::new("run".into(), "thread".into())?;
                json!({})
            }
            "push" => match projector.push(
                op["sequence"].as_u64().ok_or("sequence")?,
                &op["notice"],
                op["stopped"] == true,
                op.get("after").cloned().unwrap_or(json!(10)),
                "2030-01-01T00:00:00Z",
            ) {
                Ok(effects) => {
                    json!({"events":effects.durable,"live_changed":effects.live_changed,"items":projector.snapshot(),"terminal":effects.terminal})
                }
                Err(e) => json!({"error":e.message,"status":e.status}),
            },
            _ => return Err("unknown output fixture operation".into()),
        };
        println!("{result}");
        io::stdout().flush()?;
    }
    Ok(())
}
