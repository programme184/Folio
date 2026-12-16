use super::*;
use std::{future::Future, pin::Pin};

type Interrupt = Pin<Box<dyn Future<Output = ()> + Send>>;
pub(super) async fn consume(
    runtime: &agentsdock_providers::codex::runtime::Runtime,
    thread: &str,
    run: String,
    input: Vec<Value>,
    overrides: Value,
    journal: &Journal,
    stopped: &mut watch::Receiver<bool>,
) -> Result<Value> {
    if *stopped.borrow() {
        // No begin_turn call occurred. This is an application Stop outcome,
        // not evidence of a provider turn or acknowledged native interrupt.
        return Ok(json!({"thread":thread,"terminal":{
            "status":"interrupted","stopped":true,"error":null,"result_text":"",
            "provider_turn_id":null,"native_dispatch_skipped":true
        },"live_updates":0}));
    }
    let mut projection = Projector::new(run, thread.to_owned())?;
    let mut starting = runtime
        .begin_turn(thread, input, overrides, false, None)
        .map_err(|_| error(503, "native turn could not be admitted"))?;
    let turn = starting.turn();
    let accepting = starting.accept();
    tokio::pin!(accepting);
    let mut accepted = false;
    let mut interrupt: Option<Interrupt> = None;
    let mut interrupted = false;
    let mut deadline = None;
    let mut live_updates = 0u64;
    let mut stop_seen = false;
    loop {
        if *stopped.borrow() && !interrupted {
            let snapshot = turn
                .snapshot()
                .map_err(|_| error(503, "native stop owner requires recovery"))?;
            if !snapshot.turn_id.is_empty() && !snapshot.completed {
                let target = turn.clone();
                // Consume notifications while the interrupt response is delayed.
                // Its guarded RPC cannot target a successor turn.
                interrupt = Some(Box::pin(async move {
                    let _ = target.interrupt().await;
                }));
                interrupted = true;
            }
        }
        tokio::select! {
            result = &mut accepting, if !accepted => {
                accepted = true;
                if let Err(failure) = result {
                    if failure.safe_to_retry() {
                        return Err(error(503, "native turn was not accepted"));
                    }
                    // Unknown delivery is not permission to resend input.
                    // Existing native notifications can still prove completion.
                    deadline.get_or_insert_with(|| tokio::time::Instant::now() + Duration::from_secs(30));
                }
            }
            notice = turn.next() => {
                let notice = notice.map_err(|_| error(503, "native turn stream requires recovery"))?;
                let timestamp = timestamp()?;
                let after = serde_json::from_str(journal.tip().as_str())
                    .map_err(|_| error(503, "native run journal cursor is invalid"))?;
                let stop_requested = *stopped.borrow();
                let effects = projection.push(notice.sequence, &notice.value, stop_requested, after, &timestamp)?
                    .commit(journal, &timestamp).await?;
                if effects.live_changed { live_updates += 1; }
                if let Some(terminal) = effects.terminal {
                    // A native terminal is evidence even when turn/start ACK
                    // arrives later. Never wait for the ACK before consuming.
                    turn.close();
                    return Ok(json!({"thread":thread,"terminal":terminal,"live_updates":live_updates}));
                }
            }
            _ = stopped.changed(), if !stop_seen => { stop_seen = *stopped.borrow(); }
            _ = async { interrupt.as_mut().expect("enabled interrupt").await }, if interrupt.is_some() => {
                interrupt = None;
            }
            _ = async { tokio::time::sleep_until(deadline.expect("enabled deadline")).await }, if deadline.is_some() => {
                return Err(error(503, "native turn delivery or stop requires recovery"));
            }
        }
    }
}
