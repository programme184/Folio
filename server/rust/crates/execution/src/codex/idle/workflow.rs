use super::*;
use tokio::time::{Instant, timeout_at};
fn desired_scope(row: &Value) -> Result<Binding> {
    let target = &row["_codex_provider_pending"];
    let custom = target
        .get("codex_provider")
        .unwrap_or(&row["codex_provider"])
        == "custom"
        && !agentsdock_sessions::scalar::truth(
            target
                .get("_codex_provider_removed")
                .unwrap_or(&row["_codex_provider_removed"]),
        );
    if custom {
        Binding::parse(&json!({"binding":target.get("codex_provider_binding").unwrap_or(&row["codex_provider_binding"]),"credential_id":target.get("codex_provider_revision").unwrap_or(&row["codex_provider_revision"])}))
        .map_err(|_|error(409,"native desired target scope is invalid"))
    } else {
        Ok(Binding::normal())
    }
}
impl Idle {
    async fn eligible(&self, id: &str, anchor: Option<&Value>) -> Result<Option<Value>> {
        let snapshot = self.registry.snapshot().await?;
        let Some(row) = snapshot.records.get(id) else {
            return Ok(Some(json!({"applied":false})));
        };
        if anchor.is_some_and(|before| {
            agentsdock_sessions::provider_settings::restoration_anchor(row) != *before
        }) {
            return Ok(Some(defer("native_identity_changed")));
        }
        if !row["_codex_provider_pending"].is_object() {
            return Ok(Some(json!({"applied":false})));
        }
        Ok(pending_reason(row, &Activity::default()).map(defer))
    }
    pub(super) async fn run(
        &self,
        id: &str,
        now: &str,
        config: Option<Config>,
        candidate: &mut Option<targets::StagedRoute>,
    ) -> Result<Value> {
        if let Some(result) = self.eligible(id, None).await? {
            return Ok(result);
        }
        let snapshot = self.registry.snapshot().await?;
        let Some(row) = snapshot.records.get(id) else {
            return Ok(json!({"applied":false}));
        };
        let anchor = agentsdock_sessions::provider_settings::restoration_anchor(row);
        let parent = agentsdock_sessions::provider_settings::restoration_parent(row, &self.backend);
        let ownership = ownership::Ownership::new(&snapshot, &self.backend, &self.runtime);
        if parent
            .as_ref()
            .is_some_and(|parent| ownership.ambiguous(parent, id))
        {
            return Ok(defer("native_thread_alias"));
        }
        if let Some(reason) = ownership.blocker(&self.runtime, id) {
            return Ok(defer(reason));
        }
        // A live immutable generation already owns its credentials. Compare
        // row and ledger identities without reopening a key revoked by Forget.
        let custom = row["codex_provider"] == "custom"
            && !agentsdock_sessions::scalar::truth(&row["_codex_provider_removed"]);
        let row_scope = if custom {
            Binding::parse(&json!({"binding":row["codex_provider_binding"],"credential_id":row["codex_provider_revision"]}))
            .map_err(|_|error(409,"native session provider scope is invalid"))?
        } else {
            Binding::normal()
        };
        if !self.aliases.contains(&row_scope) {
            return Ok(defer("provider_scope_changed"));
        }
        let target = &row["_codex_provider_pending"];
        let target_custom = target
            .get("codex_provider")
            .unwrap_or(&row["codex_provider"])
            == "custom"
            && !agentsdock_sessions::scalar::truth(
                target
                    .get("_codex_provider_removed")
                    .unwrap_or(&row["_codex_provider_removed"]),
            );
        if config.is_some()
            && target
                .get("codex_provider")
                .unwrap_or(&row["codex_provider"])
                == "custom"
            && agentsdock_sessions::scalar::truth(
                target
                    .get("_codex_provider_removed")
                    .unwrap_or(&row["_codex_provider_removed"]),
            )
        {
            return Ok(defer("custom_provider_removed"));
        }
        // Native 0.177.1 load_for_resume rejects changing a saved provider ID,
        // even with an explicit modelProvider override. A verified bridge is
        // still required; never publish an unusable cross-kind binding here.
        if parent.is_some() && custom != target_custom && config.is_none() {
            return Ok(defer("native_provider_change_unsupported"));
        }
        if let Some(parent) = &parent {
            let store = self.store.clone();
            let thread = parent.clone();
            let authority =
                tokio::task::spawn_blocking(move || store.thread_authority(&thread, custom))
                    .await
                    .map_err(|_| error(503, "native handoff binding reader stopped"))?
                    .map_err(|e| error(e.status, e.message))?;
            if !self.aliases.contains(&authority) {
                return Ok(defer("provider_scope_changed"));
            }
        }
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut threads = self
            .runtime
            .local_activity()
            .loaded
            .into_iter()
            .filter(|t| ownership.owns(t, id))
            .collect::<BTreeSet<_>>();
        if parent.is_some() || !threads.is_empty() {
            let loaded = match timeout_at(deadline, self.runtime.list_loaded_threads()).await {
                Ok(Ok(ids)) => ids,
                _ => return Ok(defer("thread_list_unavailable")),
            };
            threads.extend(loaded.into_iter().filter(|t| ownership.owns(t, id)));
        }
        for thread in &threads {
            if ownership.ambiguous(thread, id) {
                return Ok(defer("native_thread_alias"));
            }
            if Instant::now() >= deadline {
                return Ok(defer("ownership_deadline"));
            }
            if let Some(reason) = ownership.blocker(&self.runtime, id) {
                return Ok(defer(reason));
            }
            let bounded = deadline.min(Instant::now() + Duration::from_secs(3));
            match timeout_at(bounded, self.runtime.get_goal(thread)).await {
                Ok(Ok(Some(goal))) if goal["status"] == "active" => {
                    return Ok(defer("native_goal_active"));
                }
                Ok(Ok(_)) => {}
                Ok(Err(e))
                    if e.kind == ErrorKind::Rejected
                        && e.upstream
                            .as_ref()
                            .and_then(|v| v["code"].as_i64())
                            .is_some_and(|code| [-32600, -32601].contains(&code)) => {}
                _ => return Ok(defer("goal_state_unavailable")),
            }
            let bounded = deadline.min(Instant::now() + Duration::from_secs(3));
            match timeout_at(
                bounded,
                self.runtime.list_background_terminals(thread, None),
            )
            .await
            {
                Ok(Ok(terminals)) if !terminals.is_empty() => {
                    return Ok(defer("background_terminals"));
                }
                Ok(Ok(_)) => {}
                Ok(Err(e))
                    if e.kind == ErrorKind::Rejected
                        && e.upstream
                            .as_ref()
                            .and_then(|v| v["code"].as_i64())
                            .is_some_and(|code| [-32600, -32601].contains(&code)) => {}
                _ => return Ok(defer("terminal_state_unavailable")),
            }
            if let Some(reason) = ownership.blocker(&self.runtime, id) {
                return Ok(defer(reason));
            }
            if let Some(result) = self.eligible(id, Some(&anchor)).await? {
                return Ok(result);
            }
        }
        if let Some(config) = config
            && let Some(parent) = &parent
        {
            let desired = desired_scope(row)?;
            *candidate = Some(self.candidate(parent, desired, config).await?);
            #[cfg(feature = "fixture-tools")]
            if let Some(hook) = &self.candidate_hook {
                hook().await;
            }
        }
        if let Some(candidate) = candidate.as_ref() {
            if let Some(result) = self.eligible(id, Some(&anchor)).await? {
                return Ok(result);
            }
            let current = self.registry.snapshot().await?;
            let Some(row) = current.records.get(id) else {
                return Ok(json!({"applied":false}));
            };
            if desired_scope(row)? != *candidate.started.evidence().authority() {
                return Ok(defer("native_target_changed"));
            }
            self.validate_candidate(candidate.started.evidence().clone())
                .await?;
        }
        for thread in &threads {
            if let Some(reason) = ownership.blocker(&self.runtime, id) {
                return Ok(defer(reason));
            }
            if self.runtime.is_thread_loaded(thread)
                && (!matches!(
                    timeout_at(deadline, self.runtime.unsubscribe_thread(thread)).await,
                    Ok(Ok(_))
                ) || self.runtime.is_thread_loaded(thread))
            {
                return Ok(defer("native_unsubscribe_incomplete"));
            }
        }
        if let Some(reason) = ownership.blocker(&self.runtime, id) {
            return Ok(defer(reason));
        }
        if let Some(result) = self.eligible(id, Some(&anchor)).await? {
            return Ok(result);
        }
        self.writers
            .start(
                id,
                WriterContext {
                    runtime: self.runtime.clone(),
                    rollout_root: self.rollout_root.clone(),
                    archived_rollout_root: self.archived_root.clone(),
                    owned_threads: threads,
                },
            )?
            .wait()
            .await?;
        if let Some(result) = self.eligible(id, Some(&anchor)).await? {
            return Ok(result);
        }
        if let Some(candidate) = candidate.as_ref() {
            self.handoff
                .commit_released_route(
                    id,
                    now,
                    Activity::default(),
                    candidate.started.evidence().clone(),
                )
                .await
        } else {
            self.handoff
                .commit_released(id, now, Activity::default())
                .await
        }
    }
}
