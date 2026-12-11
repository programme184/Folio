//! Native subagent continuation without inserting a user message.
use super::super::{Error, ErrorKind, SendGuard};
use super::{protocol, turns::Turn};
use serde_json::{Value, json};
impl Turn {
    pub async fn continue_after_subagents(
        &self,
        message_id: Option<&str>,
        metadata: Option<Value>,
        external: SendGuard,
    ) -> Result<Option<String>, Error> {
        let snapshot = self.snapshot()?;
        if !snapshot.retained
            || !snapshot.completed
            || snapshot.closed
            || snapshot.turn_id.is_empty()
        {
            return Ok(None);
        }
        let guard = self.guard(Some(snapshot.turn_id.clone()), true, Some(external));
        if !guard() {
            return Ok(None);
        }
        let mut params = json!({"threadId":snapshot.thread_id,"input":[]});
        if let Some(id) = message_id {
            protocol::nonempty(id)?;
            params["clientUserMessageId"] = json!(id);
        }
        if let Some(metadata) = metadata {
            params["responsesapiClientMetadata"] = metadata;
        }
        let reply = match self
            .runtime()
            .request("turn/start", params, None, None, Some(guard))
            .await
        {
            Err(error) if error.kind == ErrorKind::Ownership && !error.request_sent() => {
                return Ok(None);
            }
            other => other?,
        };
        let accepted = reply.value["turn"]["id"]
            .as_str()
            .filter(|id| !id.is_empty() && *id != snapshot.turn_id)
            .ok_or_else(|| protocol::bad("native child continuation did not return a new turn"))?;
        let mut state = self
            .runtime()
            .inner
            .owned
            .state
            .lock()
            .expect("native ownership");
        if state.active.get(&snapshot.thread_id) != Some(&self.token()) {
            return Err(protocol::bad(
                "native continuation owner changed after delivery",
            ));
        }
        let entry = state
            .turns
            .get_mut(&self.token())
            .filter(|e| !e.closed)
            .ok_or_else(|| protocol::bad("native continuation owner closed after delivery"))?;
        if entry.current == snapshot.turn_id {
            entry.current = accepted.into();
            entry.completed = false;
        } else if entry.current != accepted && !entry.completed_ids.contains(accepted) {
            return Err(protocol::bad(
                "native continuation response disagreed with early notifications",
            ));
        }
        Ok(Some(accepted.into()))
    }
}
