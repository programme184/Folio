//! First native identity publication, followed by a whole leased task. Native
//! I/O never runs under the global registry mutation barrier.
use super::*;
use agentsdock_sessions::{
    Mutation,
    registry::{Command, CommittedStep},
};
use serde_json::{Value, json};
use std::future::Future;

impl Manager {
    /// Trusted application adapter. The caller prepares native permission,
    /// cwd/model/config parameters; this is not a parser for public turn input.
    /// The manager owns creation, publication and the complete callback even
    /// when its original waiter disappears. Existing identities are resumed,
    /// never replaced with a new transcript/thread on an upstream failure.
    pub async fn start_with_thread<T, F, Fut>(
        &self,
        id: &str,
        params: Value,
        work: F,
    ) -> Result<OwnedWork<T>>
    where
        T: Send + 'static,
        F: FnOnce(Lease, String) -> Fut + Send + 'static,
        Fut: Future<Output = Result<T>> + Send + 'static,
    {
        if !params.is_object() || params.get("ephemeral").is_some_and(|v| v != false) {
            return Err(error(400, "native application threads must be persistent"));
        }
        let this = self.clone();
        let gate = self.gate(id)?;
        self.start_owned(id, BorrowKind::Turn, move |lease| async move {
            let thread = this.prepare_thread(&lease, params, gate).await?;
            work(lease, thread).await
        })
        .await
    }

    async fn prepare_thread(
        &self,
        lease: &Lease,
        params: Value,
        gate: Arc<AsyncMutex<()>>,
    ) -> Result<String> {
        let _gate = gate.lock().await;
        let before = self.row(lease.session()).await?;
        let registered = {
            let state = self.shared.state.lock().expect("native manager");
            let owner = state
                .owners
                .get(lease.session())
                .ok_or_else(|| error(409, "native creation owner is absent"))?;
            if owner.anchor != routing::anchor(&before)
                || owner.generation != lease.generation.id
                || state
                    .generations
                    .get(&owner.generation)
                    .is_none_or(|g| !Arc::ptr_eq(g, &lease.generation))
            {
                return Err(error(
                    409,
                    "native thread preparation requires its registered owner",
                ));
            }
            lease.generation.clone()
        };
        if !registered.idle.scope_matches(&routing::scope(&before)?) {
            return Err(error(409, "native creation scope changed"));
        }
        let runtime = lease.runtime()?;
        if agentsdock_sessions::scalar::truth(&before["_codex_creation_pending"]) {
            return Err(error(409, "native creation requires recovery before retry"));
        }
        if let Some(thread) = routing::thread(&before, &self.shared.options.default_backend) {
            if !runtime.is_thread_loaded(&thread) {
                runtime
                    .resume_thread(&thread, params)
                    .await
                    .map_err(|_| error(503, "native thread could not be resumed"))?;
            }
            return Ok(thread);
        }
        if agentsdock_sessions::scalar::truth(&before["_fork_initializing"]) {
            return Err(error(409, "native fork initialization has not settled"));
        }
        // Fence retries before SDK I/O. Unknown delivery/crash must never
        // silently create a second native identity for this application chat.
        let mut intent = Mutation::default();
        intent
            .set
            .insert("_codex_creation_pending".into(), json!(true));
        self.creation_patch(lease.session(), &before, intent)
            .await?;
        let mut before = (*before).clone();
        before["_codex_creation_pending"] = json!(true);
        let thread = match runtime.start_persistent_thread(params).await {
            Ok(thread) => thread,
            Err(failure) => {
                if failure.delivery == agentsdock_providers::codex::Delivery::Queued
                    || failure.kind == agentsdock_providers::codex::ErrorKind::Rejected
                {
                    let mut clear = Mutation::default();
                    clear.remove.push("_codex_creation_pending");
                    self.creation_patch(lease.session(), &before, clear).await?;
                }
                return Err(error(
                    503,
                    "native thread creation failed; recovery may be required",
                ));
            }
        };
        // Keep the creation fence on uncertain delivery. Never inject a second
        // copy on resume, or expose an unseeded thread to the next user turn.
        let seeded = before["memory_seed"]
            .as_str()
            .filter(|v| !v.trim().is_empty() && before["memory_seed_used"] != true);
        if let Some(memory) = seeded {
            runtime.inject_memory(&thread, memory).await.map_err(|_| {
                error(
                    503,
                    "Native handoff failed. Check the new thread before retrying.",
                )
            })?;
        }
        let used_memory = seeded.is_some();
        let store = self.shared.store.clone();
        let created = thread.clone();
        let scope = tokio::task::spawn_blocking(move || store.thread_authority(&created, true))
            .await
            .map_err(|_| error(503, "native creation binding worker stopped"))?
            .map_err(|e| error(e.status, e.message))?;
        if !registered.idle.scope_matches(&scope) {
            return Err(error(
                409,
                "native creation binding differs from its generation",
            ));
        }
        let session = lease.session().to_owned();
        let created = thread.clone();
        let default = self.shared.options.default_backend.clone();
        let committed_scope = scope.clone();
        self.shared
            .registry
            .committed_workflow(Box::new(move |snapshot| {
                Box::pin(async move {
                    let row = snapshot
                        .records
                        .get(&session)
                        .ok_or_else(|| error(404, "native creation session disappeared"))?;
                    if preparation_anchor(row) != preparation_anchor(&before)
                        || snapshot.records.iter().any(|(id, other)| {
                            id != &session
                                && agentsdock_sessions::references::codex(other, &created, &default)
                        })
                    {
                        return Err(error(
                            409,
                            "native creation owner changed before publication",
                        ));
                    }
                    let mut mutation = Mutation::default();
                    mutation.set.insert("session_id".into(), json!(created));
                    mutation.set.insert("backend_locked".into(), json!(true));
                    if used_memory {
                        mutation.set.insert("memory_seed_used".into(), json!(true));
                    }
                    // A legacy/unpinned alias may share this SDK, but a fresh identity
                    // always gets the exact canonical revision attached at startup.
                    mutation.remove.push("_codex_creation_pending");
                    if committed_scope
                        != agentsdock_providers::codex::persistence::Binding::normal()
                    {
                        mutation.set.insert(
                            "codex_provider_binding".into(),
                            committed_scope.record()["binding"].clone(),
                        );
                        mutation.set.insert(
                            "codex_provider_revision".into(),
                            committed_scope.record()["credential_id"].clone(),
                        );
                    }
                    Ok(CommittedStep::Commit {
                        command: Command::Patch {
                            id: session,
                            mutation,
                        },
                        next: Box::new(|_| {
                            Box::pin(async { Ok(CommittedStep::Done(Value::Null)) })
                        }),
                    })
                })
            }))
            .await?;
        // Resolve only after the registry's durable decision. Crash recovery
        // preserves a committed owner if this acknowledgement is interrupted.
        self.shared
            .forks
            .adopt(lease.session(), &thread, scope)
            .await?;
        self.acknowledge_created_identity_owned(lease).await?;
        Ok(thread)
    }

    async fn creation_patch(
        &self,
        session: &str,
        expected: &Value,
        mutation: Mutation,
    ) -> Result<()> {
        let session = session.to_owned();
        let anchor = preparation_anchor(expected);
        self.shared
            .registry
            .committed_workflow(Box::new(move |snapshot| {
                Box::pin(async move {
                    let row = snapshot
                        .records
                        .get(&session)
                        .ok_or_else(|| error(404, "native creation session disappeared"))?;
                    if preparation_anchor(row) != anchor {
                        return Err(error(409, "native creation owner changed"));
                    }
                    Ok(CommittedStep::Commit {
                        command: Command::Patch {
                            id: session,
                            mutation,
                        },
                        next: Box::new(|_| {
                            Box::pin(async { Ok(CommittedStep::Done(Value::Null)) })
                        }),
                    })
                })
            }))
            .await?;
        Ok(())
    }
}

fn preparation_anchor(row: &Value) -> Value {
    json!([
        routing::anchor(row),
        row["cwd"],
        row["model"],
        row["effort"],
        row["system_prompt"],
        row["codex_permission_profile"],
        row["_fork_initializing"],
        row["_codex_creation_pending"],
        row["memory_seed"],
        row["memory_seed_used"]
    ])
}
