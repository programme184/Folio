//! Exact original archive-state replay, ancestors before descendants. Native
//! unarchive may recursively affect negative selections; per-id acks are unsafe.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
pub(super) fn plan(parent: &str, restored: &[Value], archived: Vec<Value>) -> Result<Value> {
    let mut remaining = BTreeMap::new();
    for (rows, state) in [(restored.to_vec(), false), (archived, true)] {
        for row in rows {
            let id = row["id"]
                .as_str()
                .ok_or_else(|| error(503, "native tree identity is unverified"))?;
            let ancestor = row["source"]["subAgent"]["thread_spawn"]["parent_thread_id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| error(503, "native tree parent is unverified"))?;
            let entry = json!({"id":id,"parent":ancestor,"archived":state});
            if id == parent
                || remaining
                    .insert(id.to_owned(), entry.clone())
                    .is_some_and(|old| old != entry)
            {
                return Err(error(503, "native tree snapshot is inconsistent"));
            }
        }
    }
    let mut steps = vec![json!({"id":parent,"parent":null,"archived":false})];
    let mut known = BTreeSet::from([parent.to_owned()]);
    while !remaining.is_empty() {
        let next = remaining
            .iter()
            .find(|(_, step)| step["parent"].as_str().is_some_and(|p| known.contains(p)))
            .map(|(id, _)| id.clone())
            .ok_or_else(|| error(503, "native tree ancestry is unverified"))?;
        known.insert(next.clone());
        steps.push(remaining.remove(&next).expect("selected tree node"));
    }
    Ok(json!({"version":1,"parent":parent,"steps":steps}))
}
impl Writers {
    pub(super) async fn replay_tree(
        &self,
        session: &mut state::Session,
        context: &WriterContext,
    ) -> Result<Value> {
        let tree = session.tree.clone();
        let parent = tree["parent"]
            .as_str()
            .ok_or_else(|| error(503, "native tree parent is unverified"))?;
        if session.parent.as_deref() != Some(parent) {
            return Err(error(409, "native tree owner changed"));
        }
        let mut failure = None;
        for step in tree["steps"].as_array().expect("validated tree") {
            let thread = step["id"].as_str().expect("validated identity");
            let result = if step["archived"] == true {
                protocol::rearchive(context, thread).await
            } else {
                protocol::restore(context, Some(parent), thread).await
            };
            match result {
                Ok(()) => self.checkpoint(WriterStage::Restored, thread),
                Err(error) => {
                    if failure.is_none() {
                        failure = Some(error);
                    }
                }
            }
        }
        if let Some(error) = failure {
            return Err(error);
        }
        self.persist(session, &[]).await?;
        Ok(
            json!({"released":true,"restored":tree["steps"].as_array().expect("validated tree").iter().filter(|s|s["archived"]==false).count()}),
        )
    }
}
