use super::*;
impl Runtime {
    pub async fn list_background_terminals(
        &self,
        thread: &str,
        page_size: Option<u64>,
    ) -> Result<Vec<Value>, Error> {
        protocol::nonempty(thread)?;
        limit(page_size)?;
        self.claim_thread(thread)?;
        let mut params = json!({"threadId":thread});
        if let Some(size) = page_size {
            params["limit"] = json!(size);
        }
        self.inspect_pages("thread/backgroundTerminals/list", params, false, |row| {
            if !row.is_object()
                || ["itemId", "processId", "command", "cwd"]
                    .iter()
                    .any(|field| !row[*field].is_string())
                || ["osPid", "rssKb"]
                    .iter()
                    .any(|field| !row[*field].is_null() && !protocol::integer(&row[*field]))
                || !row["cpuPercent"].is_null() && !row["cpuPercent"].is_number()
            {
                return Err(protocol::bad(
                    "native background terminal metadata is invalid",
                ));
            }
            Ok(())
        })
        .await
    }
    pub async fn terminate_background_terminal(
        &self,
        thread: &str,
        process: &str,
    ) -> Result<bool, Error> {
        protocol::nonempty(thread)?;
        protocol::nonempty(process)?;
        self.claim_thread(thread)?;
        let result = self
            .request(
                "thread/backgroundTerminals/terminate",
                json!({"threadId":thread,"processId":process}),
                None,
                None,
                None,
            )
            .await?
            .value;
        result["terminated"]
            .as_bool()
            .ok_or_else(|| protocol::bad("native terminal termination did not return a flag"))
    }
    pub async fn clean_background_terminals(&self, thread: &str) -> Result<(), Error> {
        protocol::nonempty(thread)?;
        self.claim_thread(thread)?;
        protocol::acknowledgement(
            self.request(
                "thread/backgroundTerminals/clean",
                json!({"threadId":thread}),
                None,
                None,
                None,
            )
            .await?
            .value,
        )
    }
}
