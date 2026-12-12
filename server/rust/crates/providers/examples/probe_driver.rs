//! Private fixture: native probe report and scoped proof, never raw credentials.
use agentsdock_providers::codex::{
    credentials::NewSelection,
    probe::{self, Service, Spec},
};
use serde_json::json;
use std::{collections::BTreeMap, path::PathBuf, time::Duration};
use tokio::io::{AsyncBufReadExt, BufReader};
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let input = agentsdock_contracts::json::parse(&lines.next_line().await?.ok_or("input")?)?;
    if input["op"] == "contract" {
        println!("{}", probe::fixture_contract());
        return Ok(());
    }
    if input["op"] == "classify" {
        let status = probe::classify_failure(&input["error"]);
        println!(
            "{}",
            json!({"status":status.name(),"message":status.message()})
        );
        return Ok(());
    }
    if input["op"] == "overrides" {
        println!(
            "{}",
            probe::turn_overrides(
                input["model"].as_str().unwrap_or(""),
                input["effort"].as_str().unwrap_or(""),
                input["summary"].as_str().unwrap_or("none")
            )
        );
        return Ok(());
    }
    let selected = NewSelection::parse(&input["selection"])?;
    let mut service = Service::new(1)?;
    if let Some(total) = input["total_ms"].as_u64() {
        service = service.with_fixture_timeouts(
            Duration::from_millis(total),
            Duration::from_millis(input["summary_ms"].as_u64().unwrap_or(10000)),
        );
    }
    let environment = input["environment"]
        .as_object()
        .ok_or("environment")?
        .iter()
        .map(|(key, value)| {
            Ok((
                key.into(),
                value.as_str().ok_or("environment value")?.into(),
            ))
        })
        .collect::<Result<BTreeMap<_, _>, Box<dyn std::error::Error>>>()?;
    let job = service.start(
        Spec {
            executable: PathBuf::from(input["executable"].as_str().ok_or("executable")?),
            workspace: PathBuf::from(input["workspace"].as_str().ok_or("workspace")?),
            environment,
        },
        selected,
    )?;
    let mut completion = job.completion();
    let mut waiting = Box::pin(job.wait());
    let result = if input["controlled"] == true {
        tokio::select! {result=&mut waiting=>result,_=lines.next_line()=>{
            if input["drop_caller"]==true {
                drop(waiting);completion.wait_for(|done|*done).await?;
                Err(agentsdock_providers::codex::Error {kind:agentsdock_providers::codex::ErrorKind::Closed,message:"fixture caller dropped",delivery:agentsdock_providers::codex::Delivery::Queued,upstream:None})
            }else{service.shutdown().await?;waiting.await}
        }}
    } else {
        waiting.await
    };
    service.shutdown().await?;
    let value = match result {
        Ok(report) => {
            let same = NewSelection::parse(&input["selection"])?;
            let others = input["candidates"]
                .as_array()
                .map(|candidates| {
                    candidates
                        .iter()
                        .map(|value| {
                            NewSelection::parse(value).map(|candidate| report.verifies(&candidate))
                        })
                        .collect::<Result<Vec<_>, _>>()
                })
                .transpose()?;
            json!({"report":report.public(),"verifies_same":report.verifies(&same),"verifies_candidates":others,"debug":format!("{report:?}")})
        }
        Err(error) => json!({"error":format!("{:?}",error.kind)}),
    };
    println!("{value}");
    Ok(())
}
