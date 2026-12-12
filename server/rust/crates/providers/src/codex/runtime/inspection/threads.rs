use super::*;
impl Runtime {
    pub async fn list_loaded_threads(&self) -> Result<Vec<String>, Error> {
        let rows = self
            .inspect_pages("thread/loaded/list", json!({"limit":100}), true, |row| {
                if row.is_string() {
                    self.inner
                        .owned
                        .state
                        .lock()
                        .expect("native ownership")
                        .known
                        .insert(row.as_str().expect("validated identity").into());
                    Ok(())
                } else {
                    Err(protocol::bad(
                        "native ownership returned an invalid thread identity",
                    ))
                }
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(|row| row.as_str().expect("validated identity").to_owned())
            .collect())
    }
    pub async fn list_descendant_threads(
        &self,
        thread: &str,
        page_size: u64,
    ) -> Result<Vec<Value>, Error> {
        self.descendant_threads(thread, page_size, false).await
    }
    pub async fn list_archived_descendant_threads(
        &self,
        thread: &str,
        page_size: u64,
    ) -> Result<Vec<Value>, Error> {
        self.descendant_threads(thread, page_size, true).await
    }
    async fn descendant_threads(
        &self,
        thread: &str,
        page_size: u64,
        archived: bool,
    ) -> Result<Vec<Value>, Error> {
        protocol::nonempty(thread)?;
        limit(Some(page_size))?;
        self.claim_thread(thread)?;
        let mut params = json!({"ancestorThreadId":thread,"limit":page_size,"useStateDbOnly":true,
            "sourceKinds":["subAgent","subAgentReview","subAgentCompact","subAgentThreadSpawn","subAgentOther"]});
        if archived {
            params["archived"] = json!(true);
        }
        let rows = self
            .inspect_pages("thread/list", params, false, |row| {
                let valid = match &row["id"] {
                    Value::String(id) => protocol::nonempty(id).is_ok(),
                    Value::Bool(value) => *value,
                    Value::Number(value) => value.as_f64() != Some(0.0),
                    Value::Array(value) => !value.is_empty(),
                    Value::Object(value) => !value.is_empty(),
                    Value::Null => false,
                };
                if !row.is_object() || !valid {
                    return Err(protocol::bad("native descendant identity is invalid"));
                }
                if let Some(id) = row["id"].as_str() {
                    let id = id.trim_matches(|c: char| {
                        c.is_whitespace() || ('\u{1c}'..='\u{1f}').contains(&c)
                    });
                    self.inner
                        .owned
                        .state
                        .lock()
                        .expect("native ownership")
                        .known
                        .insert(id.into());
                }
                Ok(())
            })
            .await?;
        Ok(rows)
    }
    pub async fn list_turns(
        &self,
        thread: &str,
        limit: u64,
        items_view: &str,
        sort_direction: &str,
    ) -> Result<Vec<Value>, Error> {
        protocol::nonempty(thread)?;
        self.claim_thread(thread)?;
        let mut result=self.request("thread/turns/list",json!({"threadId":thread,"limit":limit.max(1),"itemsView":items_view,"sortDirection":sort_direction}),None,None,None).await?.value;
        let Value::Array(rows) = result
            .get_mut("data")
            .map(Value::take)
            .unwrap_or(Value::Null)
        else {
            return Err(protocol::bad("native turn history did not return a list"));
        };
        Ok(rows.into_iter().filter(Value::is_object).collect())
    }
    /// Unsubscribe alone does not relinquish the native rollout writer. The
    /// application must persist descendant restoration before archive and
    /// must not call this while goals, borrowers or descendants are active.
    pub async fn archive_thread(&self, thread: &str) -> Result<(), Error> {
        protocol::nonempty(thread)?;
        self.claim_thread(thread)?;
        let (epoch, owner) = {
            let state = self.inner.owned.state.lock().expect("native ownership");
            (
                state.load_epochs.get(thread).cloned(),
                state.active.get(thread).and_then(|token| {
                    state
                        .turns
                        .get(token)
                        .map(|entry| (*token, entry.current.clone()))
                }),
            )
        };
        protocol::acknowledgement(
            self.request(
                "thread/archive",
                json!({"threadId":thread}),
                Some(self.inner.options.lifecycle_timeout),
                None,
                None,
            )
            .await?
            .value,
        )?;
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        let same_load = match (epoch.as_ref(), state.load_epochs.get(thread)) {
            (Some(before), Some(after)) => std::sync::Arc::ptr_eq(before, after),
            (None, None) => true,
            _ => false,
        };
        let current = state.active.get(thread).and_then(|token| {
            state
                .turns
                .get(token)
                .map(|entry| (*token, entry.current.clone()))
        });
        if same_load && current == owner {
            state.loaded.remove(thread);
        }
        Ok(())
    }
    pub async fn unarchive_thread(&self, thread: &str) -> Result<(), Error> {
        protocol::nonempty(thread)?;
        self.claim_thread(thread)?;
        protocol::acknowledgement(
            self.request(
                "thread/unarchive",
                json!({"threadId":thread}),
                Some(self.inner.options.lifecycle_timeout),
                None,
                None,
            )
            .await?
            .value,
        )
    }
}
