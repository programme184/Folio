//! The whole caller callback must be application-owned across every await.
//! Failed/uncertain publication cannot be retried through the advanced mapper.
use super::*;
impl Effects {
    pub async fn commit(
        self,
        journal: &agentsdock_chat::delivery::Journal,
        timestamp: &str,
    ) -> Result<Self> {
        for mut event in self.durable {
            event["id"] = json!(uuid::Uuid::new_v4().simple().to_string());
            event["ts"] = json!(timestamp);
            journal
                .append_wait(vec![event])
                .await
                .map_err(|_| error(503, "native output publication unavailable"))?
                .wait()
                .await
                .map_err(|_| error(503, "native output publication requires recovery"))?;
        }
        Ok(Self {
            durable: vec![],
            live_changed: self.live_changed,
            terminal: self.terminal,
        })
    }
}
