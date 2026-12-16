use super::*;
impl Journal {
    /// Backpressure before admission, with no polling or write replay. Once a
    /// receipt is returned the journal owns the write even if the waiter drops.
    /// Closing this chat wakes both byte-budget and queue-capacity waiters.
    pub async fn append_wait(&self, events: Vec<Value>) -> Result<Receipt> {
        let mut stopping = self.shared.stopping.subscribe();
        let charge = self.charge(&events)?;
        let credit = tokio::select! {biased;
            _=stopping.wait_for(|closed|*closed)=>return Err(Error::Closed),
            permit=self.shared.budget.bytes.clone().acquire_many_owned(charge as u32)=>permit.map_err(|_|Error::Closed)?,
        };
        let sender = self
            .shared
            .admission
            .lock()
            .expect("journal admission")
            .sender
            .as_ref()
            .ok_or(Error::Closed)?
            .clone();
        let slot = tokio::select! {biased;
            _=stopping.wait_for(|closed|*closed)=>return Err(Error::Closed),
            slot=sender.reserve_owned()=>slot.map_err(|_|Error::Closed)?,
        };
        let admission = self.shared.admission.lock().expect("journal admission");
        if admission.sender.is_none() {
            return Err(Error::Closed);
        }
        let (reply, result) = oneshot::channel();
        slot.send(Batch {
            events,
            reply,
            credit,
        });
        Ok(Receipt { result })
    }
}
