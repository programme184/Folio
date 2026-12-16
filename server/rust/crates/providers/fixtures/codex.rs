//! Test-only real stdio peer. Not an installed service or provider substitute.
use serde_json::{Value, json};
mod runtime;
use std::{
    io::{BufRead, Write},
    sync::{Arc, Mutex},
    time::Duration,
};
fn emit(output: &Arc<Mutex<std::io::Stdout>>, value: Value) {
    let mut output = output.lock().unwrap();
    writeln!(output, "{value}").unwrap();
    output.flush().unwrap();
}
fn main() {
    assert!(
        std::env::var_os("AGENTSDOCK_CODEX_RPC_FIXTURE").is_some(),
        "fixture requires explicit test environment"
    );
    if let Some(path) = std::env::var_os("AGENTSDOCK_CODEX_RPC_PID_FILE") {
        std::fs::write(path, std::process::id().to_string()).unwrap();
    }
    if std::env::args().any(|arg| arg == "--descendant") {
        #[cfg(unix)]
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
        std::thread::sleep(Duration::from_secs(60));
        return;
    }
    let output = Arc::new(Mutex::new(std::io::stdout()));
    let mut initialized = false;
    let mut scenario = runtime::Scenario::default();
    for line in std::io::stdin().lock().lines() {
        let message = agentsdock_contracts::json::parse(&line.unwrap()).unwrap();
        let gated_config = message["method"] == "config/read"
            && std::env::var_os("AGENTSDOCK_CODEX_RPC_CONFIG_GATE").is_some();
        if gated_config {
            let entered = std::env::var_os("AGENTSDOCK_CODEX_RPC_CONFIG_ENTERED").unwrap();
            std::fs::write(entered, b"entered").unwrap();
            let gate = std::env::var_os("AGENTSDOCK_CODEX_RPC_CONFIG_GATE").unwrap();
            let _ = std::fs::read(gate).unwrap();
        }
        let id = message["id"].clone();
        let params = &message["params"];
        if scenario.handle(&message, &output) {
            if gated_config {
                let completed = std::env::var_os("AGENTSDOCK_CODEX_RPC_CONFIG_COMPLETED").unwrap();
                std::fs::write(completed, b"completed").unwrap();
            }
            continue;
        }
        match message["method"].as_str().unwrap_or("") {
            "initialize" if params["fixture"] == "gate" => {
                use std::io::Read;
                let mut signal = [0];
                std::fs::File::open(params["gate"].as_str().unwrap())
                    .unwrap()
                    .read_exact(&mut signal)
                    .unwrap();
                emit(
                    &output,
                    json!({"id":id,"result":{"userAgent":"native-fixture"}}),
                );
            }
            "initialize" if params["fixture"] == "hang" => (),
            "initialize" if params["fixture"] == "scalar" => {
                emit(&output, json!({"id":id,"result":false}))
            }
            "initialize" => emit(
                &output,
                json!({"id":id,"result":{"userAgent":"native-fixture"}}),
            ),
            "initialized" => initialized = true,
            "echo" => {
                assert!(initialized);
                emit(&output, json!({"id":id,"result":params}));
            }
            "environment" => emit(
                &output,
                json!({"id":id,"result":std::env::vars().collect::<std::collections::BTreeMap<_,_>>()}),
            ),
            "stderr-partial" => {
                eprint!("partial diagnostic");
                std::io::stderr().flush().unwrap();
                #[cfg(unix)]
                unsafe {
                    libc::close(libc::STDERR_FILENO);
                }
                emit(&output, json!({"id":id,"result":{}}));
            }
            "reject" => emit(
                &output,
                json!({"id":id,"error":{"code":-32000,"message":"fixture rejected"}}),
            ),
            "account/reject" => {
                eprintln!("private upstream diagnostic");
                emit(
                    &output,
                    json!({"id":id,"error":{"code":-32000,"message":"private account metadata"}}),
                );
            }
            "account/change" => {
                emit(
                    &output,
                    json!({"method":"account/updated","params":{"private":"account identity"}}),
                );
                emit(&output, json!({"id":id,"result":{}}));
            }
            "delayed" => {
                let out = output.clone();
                let delay = params["ms"].as_u64().unwrap_or(10);
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(delay));
                    emit(&out, json!({"id":id,"result":{"delayed":true}}));
                });
            }
            "hang" => (),
            "stall-pipe" => {
                emit(&output, json!({"id":id,"result":{}}));
                std::thread::sleep(Duration::from_secs(60));
            }
            "crash" => std::process::exit(19),
            "oversize" => {
                let mut out = output.lock().unwrap();
                out.write_all(&vec![
                    b'x';
                    params["bytes"].as_u64().unwrap_or(2048) as usize
                ])
                .unwrap();
                out.flush().unwrap();
            }
            "partial" => {
                print!("{{\"id\":");
                std::io::stdout().flush().unwrap();
                std::process::exit(0);
            }
            "emit" => {
                for event in params["events"].as_array().unwrap() {
                    emit(&output, event.clone());
                }
                emit(&output, json!({"id":id,"result":{}}));
            }
            "approve" => {
                emit(
                    &output,
                    json!({"id":params.get("requestId").cloned().unwrap_or(json!("approval-1")),"method":params["method"],"params":{"threadId":"a","turnId":"turn-a"}}),
                );
                emit(&output, json!({"id":id,"result":{}}));
            }
            "descendant" => {
                // Keep an owned group member alive after the leader exits;
                // stdout stays inherited so EOF cannot supervise this case.
                #[cfg(unix)]
                {
                    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                        .arg("--descendant")
                        .env("AGENTSDOCK_CODEX_RPC_FIXTURE", "1")
                        .spawn()
                        .unwrap();
                    let child_id = child.id();
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                    emit(&output, json!({"id":id,"result":{"pid":child_id}}));
                    if params["holdLeader"] != true {
                        std::process::exit(0);
                    }
                }
            }
            "" if !id.is_null() => emit(
                &output,
                json!({"method":"fixture/response","params":{"response":message}}),
            ),
            _ => emit(&output, json!({"id":id,"result":{}})),
        }
    }
}
