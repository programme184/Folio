use super::*;
pub(super) struct Worker {
    pub writer: Writer,
    pub input: mpsc::Receiver<Batch>,
    pub shared: Weak<Shared>,
    pub events: broadcast::Sender<Events>,
    pub tip: watch::Sender<Sequence>,
    pub done: watch::Sender<Option<Result<()>>>,
    pub slot: OwnedSemaphorePermit,
    pub stopping: watch::Receiver<bool>,
}
pub(super) async fn run(job: Worker) {
    let Worker {
        mut writer,
        mut input,
        shared,
        events,
        tip,
        done,
        slot,
        mut stopping,
    } = job;

    let mut draining = false;
    loop {
        let batch = if draining {
            // Accepted sends preceded the close fence under admission's lock.
            // Unadmitted reservations cannot append later or delay this drain.
            input.close();
            match input.try_recv() {
                Ok(batch) => batch,
                Err(_) => break,
            }
        } else {
            tokio::select! {biased;
                _=stopping.wait_for(|closed|*closed)=>{draining=true;continue;},
                batch=input.recv()=>match batch {Some(batch)=>batch,None=>break},
            }
        };
        let outcome = tokio::task::spawn_blocking(move || {
            let start = writer.origin().end;
            let result = writer.append(batch.events);
            (writer, result, batch.reply, batch.credit, start)
        })
        .await;
        match outcome {
            Ok((next, Ok(published), reply, credit, start)) => {
                writer = next;
                let published =
                    Arc::new(Publication::new(published, credit, writer.origin(), start));
                tip.send_replace(writer.sequence().clone());
                if let Some(shared) = shared.upgrade()
                    && let Some(observer) =
                        shared.observer.lock().expect("journal observer").clone()
                {
                    for event in published.iter() {
                        observer(event);
                    }
                }
                let _ = events.send(published.clone());
                let _ = reply.send(Ok(published));
            }
            other => {
                // No event is broadcast on uncertain publication. Preserve
                // bytes, fail every queued request and require explicit reopen.
                if let Ok((next, _, reply, credit, _)) = other {
                    drop(next);
                    drop(credit);
                    let _ = reply.send(Err(Error::Storage));
                }
                input.close();
                if let Some(shared) = shared.upgrade() {
                    shared.fence();
                }
                while let Ok(batch) = input.try_recv() {
                    let _ = batch.reply.send(Err(Error::Storage));
                }
                drop(slot);
                drop(input);
                drop(events);
                done.send_replace(Some(Err(Error::Storage)));
                return;
            }
        }
    }
    drop(writer);
    drop(slot);
    drop(input);
    drop(events);
    done.send_replace(Some(Ok(())));
}
