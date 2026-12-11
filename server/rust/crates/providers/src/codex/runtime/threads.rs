//! Thread metadata/load ownership. No provider history is copied or invented.
use super::super::{Error, ErrorKind};
use super::{Runtime, protocol};
use serde_json::{Value, json};
impl Runtime {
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
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        if state.closed {
            return Err(protocol::bad(
                "native generation closed after thread creation",
            ));
        }
        state.cache_name(&thread);
        state.loaded.insert(id.clone());
        state.known.insert(id.clone());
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
        self.inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .known
            .insert(id.into());
        params["threadId"] = json!(id);
        params
            .as_object_mut()
            .expect("checked params")
            .entry("excludeTurns")
            .or_insert(json!(true));
        let thread = protocol::thread(
            self.request(
                "thread/resume",
                params,
                Some(self.inner.options.lifecycle_timeout),
                None,
                None,
            )
            .await?
            .value,
            Some(id),
        )?;
        let mut state = self.inner.owned.state.lock().expect("native ownership");
        if state.closed {
            return Err(protocol::bad(
                "native generation closed after thread resume",
            ));
        }
        state.cache_name(&thread);
        state.loaded.insert(id.into());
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
        self.inner
            .owned
            .state
            .lock()
            .expect("native ownership")
            .known
            .insert(id.into());
        let thread = protocol::thread(
            self.request(
                "thread/read",
                json!({"threadId":id,"includeTurns":include_turns}),
                None,
                None,
                None,
            )
            .await?
            .value,
            Some(id),
        )?;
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
        state.known.remove(id);
        Ok(())
    }
    pub async fn compact_thread(&self, id: &str) -> Result<(), Error> {
        protocol::nonempty(id)?;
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
