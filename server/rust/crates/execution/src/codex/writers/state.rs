use super::*;
pub(super) struct Session {
    pub id: String,
    pub parent: Option<String>,
    pub anchor: Value,
    pub marker: Value,
    pub recovery: Vec<String>,
    pub tree: Value,
}
impl Writers {
    pub(super) async fn session(&self, id: String) -> Result<Option<Session>> {
        let snapshot = self.registry.snapshot().await?;
        let Some(row) = snapshot.records.get(&id) else {
            return Ok(None);
        };
        Ok(Some(Session {
            parent: domain::restoration_parent(row, &self.default_backend),
            anchor: domain::restoration_anchor(row),
            marker: domain::restoration_image(row),
            tree: domain::restoration_tree(row)?,
            recovery: domain::restoration_ids(row)?,
            id,
        }))
    }
    pub(super) async fn persist(&self, session: &mut Session, ids: &[String]) -> Result<()> {
        self.persist_tree(session, ids, Value::Null).await
    }
    pub(super) async fn persist_tree(
        &self,
        session: &mut Session,
        ids: &[String],
        tree: Value,
    ) -> Result<()> {
        let next = json!({"restore":if ids.is_empty(){Value::Null}else{json!(ids)},"tree":tree});
        let id = session.id.clone();
        let anchor = session.anchor.clone();
        let expected = session.marker.clone();
        let check_id = id.clone();
        let check_anchor = anchor.clone();
        let check_expected = expected.clone();
        let check_next = next.clone();
        self.registry
            .checked_workflow(
                Box::new(move |snapshot| {
                    let row = snapshot
                        .records
                        .get(&check_id)
                        .ok_or_else(|| error(409, "native writer session disappeared"))?;
                    domain::restoration_change(row, &check_anchor, &check_expected, &check_next)?;
                    Ok(None)
                }),
                Box::new(move |_| {
                    Box::pin(async move {
                        Ok(CommittedStep::Commit {
                            command: Command::RestoreCodexWriters {
                                id,
                                anchor,
                                expected,
                                next,
                            },
                            next: Box::new(|_| {
                                Box::pin(async { Ok(CommittedStep::Done(Value::Null)) })
                            }),
                        })
                    })
                }),
            )
            .await?;
        session.marker =
            json!({"restore":if ids.is_empty(){Value::Null}else{json!(ids)},"tree":tree});
        session.tree = tree;
        Ok(())
    }
    pub(super) async fn acknowledge(&self, session: &mut Session, thread: &str) -> Result<()> {
        let ids = session.marker["restore"]
            .as_array()
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|id| *id != thread)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        self.persist(session, &ids).await?;
        self.checkpoint(WriterStage::Restored, thread);
        Ok(())
    }
}
