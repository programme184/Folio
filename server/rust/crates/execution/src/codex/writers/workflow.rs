use super::*;
impl Writers {
    pub(super) async fn run(&self, id: String, context: WriterContext) -> Result<Value> {
        let Some(mut session) = self.session(id).await? else {
            return Ok(json!({"released":false}));
        };
        if !session.tree.is_null() {
            return self.replay_tree(&mut session, &context).await;
        }
        // A parent response is the same-thread barrier for any prior ambiguous
        // archive on this generation. Replacement generations require caller
        // retirement proof; this service never guesses or restarts an SDK.
        let parent = session.parent.clone();
        let mut recovery = session.recovery.clone();
        if let Some(parent) = &parent
            && recovery.contains(parent)
        {
            recovery.retain(|id| id != parent);
            recovery.insert(0, parent.clone());
        }
        for thread in &recovery {
            protocol::restore(&context, parent.as_deref(), thread).await?;
            self.acknowledge(&mut session, thread).await?;
        }
        let Some(parent) = parent else {
            return Ok(json!({"released":false}));
        };
        if !context.owned_threads.contains(&parent) && !session.recovery.contains(&parent) {
            return Ok(json!({"released":false}));
        }
        let descendants = context
            .runtime
            .list_descendant_threads(&parent, 100)
            .await
            .map_err(native)?;
        let archived_descendants = context
            .runtime
            .list_archived_descendant_threads(&parent, 100)
            .await
            .map_err(native)?;
        if !archived_descendants.is_empty() {
            let tree = tree::plan(&parent, &descendants, archived_descendants)?;
            let ids = tree["steps"]
                .as_array()
                .expect("constructed tree")
                .iter()
                .filter(|s| s["archived"] == false)
                .map(|s| s["id"].as_str().expect("constructed identity").to_owned())
                .collect::<Vec<_>>();
            self.persist_tree(&mut session, &ids, tree).await?;
            self.checkpoint(WriterStage::Prepared, &parent);
            let archived = context
                .runtime
                .archive_thread(&parent)
                .await
                .map_err(native);
            self.checkpoint(WriterStage::Archived, &parent);
            let result = self.replay_tree(&mut session, &context).await?;
            archived?;
            return Ok(result);
        }
        let mut ids = vec![parent.clone()];
        for child in descendants {
            if let Some(id) = child["id"].as_str().filter(|id| !id.is_empty())
                && !ids.iter().any(|current| current == id)
            {
                ids.push(id.to_owned());
            }
        }
        self.persist(&mut session, &ids).await?;
        self.checkpoint(WriterStage::Prepared, &parent);
        let archived = context
            .runtime
            .archive_thread(&parent)
            .await
            .map_err(native);
        self.checkpoint(WriterStage::Archived, &parent);
        let mut failure = None;
        // Always try the entire recorded tree. A missing parent barrier keeps
        // all markers even when a child request succeeds on a different queue.
        let parent_restored = match protocol::restore(&context, Some(&parent), &parent).await {
            Ok(()) => {
                if let Err(error) = self.acknowledge(&mut session, &parent).await {
                    failure = Some(error);
                }
                true
            }
            Err(error) => {
                failure = Some(error);
                false
            }
        };
        for thread in ids.iter().skip(1) {
            match protocol::restore(&context, Some(&parent), thread).await {
                Ok(()) if parent_restored => {
                    if let Err(error) = self.acknowledge(&mut session, thread).await
                        && failure.is_none()
                    {
                        failure = Some(error);
                    }
                }
                Ok(()) => {}
                Err(error) => {
                    if failure.is_none() {
                        failure = Some(error);
                    }
                }
            }
        }
        if let Some(failure) = failure {
            return Err(failure);
        }
        archived?;
        Ok(json!({"released":true,"restored":ids.len()}))
    }
}
