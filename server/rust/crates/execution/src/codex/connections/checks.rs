//! Model inventory and scoped native compatibility checks.
use super::*;

impl Connections {
    pub fn models(&self, session: Option<String>) -> Result<ConnectionRequest> {
        self.start(move |this| async move {
            let row = if let Some(id) = session {
                let snapshot = this.inner.registry.snapshot().await?;
                let row = snapshot
                    .records
                    .get(&id)
                    .ok_or_else(|| error(404, "Chat not found."))?;
                Some(requested(row))
            } else {
                None
            };
            let store = this.inner.store.clone();
            let selected = disk(move || match row {
                Some(row) => store.for_session(&row, now()),
                None => store.selection(None),
            })
            .await?
            .ok_or_else(|| error(409, "Save a custom endpoint before refreshing its models."))?;
            let target = selected
                .endpoint_target(Protocol::Responses, Authentication::Bearer)
                .map_err(native)?;
            let subject = Subject::saved(&selected);
            this.discover(target, subject).await
        })
    }
    pub fn test(&self, value: Value) -> Result<ConnectionRequest> {
        self.start(move |this| async move {
            let (selected, subject) = if value.get("base_url").is_some() {
                let (selected, _) = input(&value)?;
                let subject = Subject::unsaved(&selected);
                (selected, subject)
            } else {
                let fields = value
                    .as_object()
                    .ok_or_else(|| error(422, "request must be an object"))?;
                if fields
                    .keys()
                    .any(|key| !["model", "session_id", "credential_id"].contains(&key.as_str()))
                {
                    return Err(error(400, "invalid saved model selection"));
                }
                let model = value["model"]
                    .as_str()
                    .ok_or_else(|| error(400, "select a model before testing"))?
                    .to_owned();
                let row = if let Some(id) = value["session_id"].as_str() {
                    let snapshot = this.inner.registry.snapshot().await?;
                    Some(requested(
                        snapshot
                            .records
                            .get(id)
                            .ok_or_else(|| error(404, "Chat not found."))?,
                    ))
                } else {
                    None
                };
                let revision = value["credential_id"].as_str().map(str::to_owned);
                let store = this.inner.store.clone();
                let selected = disk(move || match row {
                    Some(row) => store.for_session(&row, now()),
                    None => store.selection(revision.as_deref()),
                })
                .await?
                .ok_or_else(|| error(409, "Save a custom endpoint before testing its models."))?;
                if value["credential_id"]
                    .as_str()
                    .is_some_and(|revision| revision != selected.credential_id())
                {
                    return Err(error(409, "saved provider selection changed"));
                }
                let selected = selected
                    .with_model(&model)
                    .map_err(|e| error(e.status, e.message))?;
                let subject = Subject::saved(&selected);
                (selected.request_selection(), subject)
            };
            if selected.model().is_none() {
                let target = Target::new(selected, Protocol::Responses, Authentication::Bearer)
                    .map_err(native)?;
                return this.discover(target, subject).await;
            }
            this.probe(selected, subject).await
        })
    }
    pub fn entered_models(&self, value: Value) -> Result<ConnectionRequest> {
        let (selected, _) = input(&value)?;
        let subject = Subject::unsaved(&selected);
        let target =
            Target::new(selected, Protocol::Responses, Authentication::Bearer).map_err(native)?;
        self.start(move |this| async move { this.discover(target, subject).await })
    }
    async fn discover(&self, target: Target, subject: Subject) -> Result<Value> {
        let result = self
            .inner
            .endpoint
            .discover(target)
            .map_err(native)?
            .wait()
            .await
            .map_err(native)?;
        let store = self.inner.store.clone();
        disk(move || {
            store.record_catalog(&subject, &result, now())?;
            let catalog = store.cached_catalog(Some(&subject), now())?;
            let mut result = result;
            result
                .as_object_mut()
                .expect("native discovery object")
                .extend(catalog.as_object().expect("catalog object").clone());
            Ok(result)
        })
        .await
    }
}
