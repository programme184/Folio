//! Thread metadata/load ownership. No provider history is copied or invented.
use super::super::{Error, ErrorKind};
use super::{Runtime, protocol};
use serde_json::{Value, json};
impl Runtime {
    fn remember_thread_response(&self, response: &Value) {
        if let Some(id) = response["thread"]["id"]
            .as_str()
            .filter(|id| protocol::nonempty(id).is_ok())
        {
            self.inner
                .owned
                .state
                .lock()
                .expect("native ownership")
                .known
                .insert(id.into());
        }
    }

    pub async fn start_thread(&self, params: Value) -> Result<String, Error> {
        let thread = protocol::thread(
            self.request(
                "thread/start",
                params,
                Some(self.inner.options.lifecycle_timeout),
                None,
                None,
            )
            .await?
            .value,
            None,
        )?;
        let id = thread["id"].as_str().expect("validated thread").to_owned();
        self.claim_thread(&id).map_err(|mut error| {
            error.delivery = super::super::Delivery::Sent;
            error
        })?;
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        if state.closed {
            return Err(protocol::bad(
                "native generation closed after thread creation",
            ));
        }
        state.cache_name(&thread);
        state.loaded.insert(id.clone());
        state
            .load_epochs
            .insert(id.clone(), std::sync::Arc::new(()));
        state.known.insert(id.clone());
        state.claims.insert(id.clone());
        Ok(id)
    }
    pub async fn resume_thread(&self, id: &str, mut params: Value) -> Result<String, Error> {
        protocol::nonempty(id)?;
        if !params.is_object() {
            return Err(Error::local(
                ErrorKind::Protocol,
                "native resume parameters must be an object",
            ));
        }
        self.claim_thread(id)?;
        params["threadId"] = json!(id);
        params
            .as_object_mut()
            .expect("checked params")
            .entry("excludeTurns")
            .or_insert(json!(true));
        let response = self
            .request(
                "thread/resume",
                params,
                Some(self.inner.options.lifecycle_timeout),
                None,
                None,
            )
            .await?
            .value;
        self.remember_thread_response(&response);
        let thread = protocol::thread(response, Some(id))?;
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        if state.closed {
            return Err(protocol::bad(
                "native generation closed after thread resume",
            ));
        }
        state.cache_name(&thread);
        state.loaded.insert(id.into());
        state.load_epochs.insert(id.into(), std::sync::Arc::new(()));
        Ok(id.into())
    }
    pub async fn start_or_resume(
        &self,
        id: Option<&str>,
        start: Value,
        resume: Option<Value>,
    ) -> Result<String, Error> {
        if let Some(id) = id.filter(|id| !id.is_empty()) {
            self.resume_thread(id, resume.unwrap_or(start)).await
        } else {
            self.start_thread(start).await
        }
    }
    pub async fn read_thread(&self, id: &str, include_turns: bool) -> Result<Value, Error> {
        protocol::nonempty(id)?;
        self.claim_thread(id)?;
        let response = self
            .request(
                "thread/read",
                json!({"threadId":id,"includeTurns":include_turns}),
                None,
                None,
                None,
            )
            .await?
            .value;
        self.remember_thread_response(&response);
        let thread = protocol::thread(response, Some(id))?;
        self.inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .cache_name(&thread);
        Ok(thread)
    }
    pub async fn delete_thread(&self, id: &str) -> Result<(), Error> {
        protocol::nonempty(id)?;
        if let Some(port) = &self.inner.options.fork_persistence {
            // Ordinary deletion cannot bypass durable orphan authority. The
            // guarded fork-retirement path acknowledges its own exact effect.
            port.validate_source(id).await?;
        }
        protocol::acknowledgement(
            self.request(
                "thread/delete",
                json!({"threadId":id}),
                Some(self.inner.options.lifecycle_timeout),
                None,
                None,
            )
            .await?
            .value,
        )?;
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        state.loaded.remove(id);
        state.load_epochs.remove(id);
        // Keep the observed identity as negative fork evidence for this generation.
        state.claims.remove(id);
        drop(state);
        self.inner
            .forks
            .retirements
            .lock()
            .expect("native fork retirement")
            .remove(id);
        Ok(())
    }
    pub async fn compact_thread(&self, id: &str) -> Result<(), Error> {
        protocol::nonempty(id)?;
        self.claim_thread(id)?;
        protocol::acknowledgement(
            self.request(
                "thread/compact/start",
                json!({"threadId":id}),
                None,
                None,
                None,
            )
            .await?
            .value,
        )
    }
    pub async fn rollback_thread(&self, id: &str, num_turns: u64) -> Result<Value, Error> {
        protocol::nonempty(id)?;
        if num_turns == 0 {
            return Err(Error::local(
                ErrorKind::Protocol,
                "rollback count must be positive",
            ));
        }
        self.claim_thread(id)?;
        protocol::thread(
            self.request(
                "thread/rollback",
                json!({"threadId":id,"numTurns":num_turns}),
                Some(self.inner.options.lifecycle_timeout),
                None,
                None,
            )
            .await?
            .value,
            Some(id),
        )
    }
}
