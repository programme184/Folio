//! Local composer grants require structured user intent and durable turn acceptance.
use super::*;
pub(crate) fn revision(routes: &[Value]) -> Value {
    if routes.is_empty() {
        return Value::Null;
    }
    let identities = routes
        .iter()
        .map(|r| json!([r["route_id"], r["revision"], r["pair_id"]]))
        .collect::<Vec<_>>();
    json!(format!(
        "{:x}",
        Sha256::digest(json!(identities).to_string())
    ))
}
use agentsdock_sessions::registry::Command;

#[derive(Default)]
pub(crate) struct Plan {
    pub selected: Vec<Value>,
    changes: Vec<(String, Value, Command)>,
}

fn guard(row: &Value) -> Value {
    json!([
        row["backend"],
        row["_native_text_send"],
        row["title"],
        row["created_at"],
        row["archived"],
        row["_fork_initializing"],
        row["provider_cross_chat_routes"],
        row["provider_cross_chat_route_audit"],
        row["_revoked_provider_cross_chat_route_ids"],
        row["_pending_provider_cross_chat_route_grant"]
    ])
}

impl Plan {
    // A failed admission drops the plan. Never retry a stale grant over a concurrent revocation.
    pub async fn commit(self, s: &ServiceState) -> Result<()> {
        if self.changes.is_empty() {
            return Ok(());
        }
        use agentsdock_sessions::registry::CommittedStep;
        s.sessions
            .committed_workflow(Box::new(move |snap| {
                Box::pin(async move {
                    let mut ops = Vec::new();
                    for (owner, before, cmd) in self.changes {
                        if !snap
                            .records
                            .get(&owner)
                            .is_some_and(|r| guard(r) == before && r["_native_text_send"] == 1)
                        {
                            return Err(error(
                                409,
                                "Chat changed during admission. Select the chat again.",
                            ));
                        }
                        ops.push(cmd);
                    }
                    Ok(CommittedStep::Commit {
                        command: Command::Batch(ops),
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

fn member(target: &str, ts: &str, pair: &str, key: &str, reverse: &str) -> Value {
    json!({"target_session_id":target,"created_at":ts,"updated_at":ts,"actions":["instruction","request_reply"],
    "alias":format!("chat_{}",&key[6..22]),"route_id":key,"paired_route_id":reverse,"pair_id":pair,"revision":policy::tagged("rev")})
}

pub(crate) async fn plan(
    s: &ServiceState,
    id: &str,
    request: &Value,
    allow_new: bool,
) -> Result<Plan> {
    let Some(refs) = request["chat_references"]
        .as_array()
        .filter(|r| !r.is_empty())
    else {
        return Ok(Plan::default());
    };
    if s.token.is_empty() {
        return Err(error(503, "Authenticated server required for @Chat"));
    }
    let invalid = || error(422, "Invalid local @Chat reference");
    let denied = || error(409, "Select a chat with an active reciprocal route");
    if refs.len() > 16 || !request["purpose"].is_null() || !request["job_id"].is_null() {
        return Err(invalid());
    }
    let text = request["prompt"]
        .as_str()
        .ok_or_else(invalid)?
        .encode_utf16()
        .collect::<Vec<_>>();
    let rows = s.sessions.snapshot().await?.records;
    let source = rows.get(id).ok_or_else(denied)?;
    if source["backend"] != "codex" || truth(&source["archived"]) {
        return Err(denied());
    }
    let pairs = peers(&rows, id);
    let routes = grants(source);
    let mut selected: Vec<Value> = Vec::new();
    let mut changes = Vec::new();
    let mut staged = source.as_ref().clone();
    let ts = crate::session_creation::timestamp()?;
    let consent = allow_new
        && request["type"].is_null()
        && request["client_capabilities"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "agent_cross_chat_routes_v2"));
    let mut ranges = Vec::new();
    for item in refs {
        if item.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "session_id"
                        | "display_title_snapshot"
                        | "source_text_start"
                        | "source_text_end"
                        | "action"
                        | "grant_intent"
                )
            })
        }) || !matches!(item["action"].as_str(), Some("route" | "direct_message"))
            || (!item["grant_intent"].is_null() && item["grant_intent"] != true)
        {
            return Err(invalid());
        }
        // Existing reciprocal routes require no new grant. Only the creation
        // branch below may consume a v2 client capability and explicit intent.
        if item["grant_intent"] == true && item["action"] != "route" {
            return Err(invalid());
        }
        let peer = item["session_id"].as_str().ok_or_else(invalid)?;
        let title = item["display_title_snapshot"]
            .as_str()
            .filter(|t| {
                !t.trim().is_empty()
                    && !t.starts_with('@')
                    && t.chars().count() <= 240
                    && !t.chars().any(char::is_control)
            })
            .ok_or_else(invalid)?;
        let offset = |k: &str| {
            item[k]
                .as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or_else(invalid)
        };
        let start = offset("source_text_start")?;
        let end = offset("source_text_end")?;
        let adjacent = |n: usize| text.get(n).and_then(|c| char::from_u32(*c as u32));
        if !text
            .get(start..end)
            .is_some_and(|part| part.iter().copied().eq(format!("@{title}").encode_utf16()))
            || start > 0
                && !adjacent(start - 1).is_some_and(|c| c.is_whitespace() || "([{".contains(c))
            || end < text.len() && !adjacent(end).is_some_and(char::is_whitespace)
            || ranges.iter().any(|&(a, b)| start < b && end > a)
        {
            return Err(invalid());
        }
        ranges.push((start, end));
        let target = rows.get(peer).ok_or_else(denied)?;
        if peer == id
            || target["backend"] != "codex"
            || truth(&source["_fork_initializing"])
            || truth(&target["_fork_initializing"])
            || truth(&target["archived"])
            || !crate::native_turn_events::enabled(s, target)
            || target["title"]
                .as_str()
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or(peer)
                != title
        {
            return Err(denied());
        }
        let route = routes.iter().find(|r| {
            r["target_session_id"] == peer
                && r["pair_id"]
                    .as_str()
                    .and_then(|p| pairs.get(p))
                    .is_some_and(|t| t == peer)
        });
        if selected.iter().any(|r| r["target_session_id"] == peer) {
            return Err(invalid());
        }
        if let Some(route) = route {
            selected.push(route.clone());
            continue;
        }
        if !consent
            || item["action"] != "route"
            || item["grant_intent"] != true
            || configured(source)
                .iter()
                .any(|r| r["target_session_id"] == peer)
            || configured(target)
                .iter()
                .any(|r| r["target_session_id"] == id)
        {
            return Err(denied());
        }
        if configured(&staged).len() >= 16 || configured(target).len() >= 16 {
            return Err(error(
                409,
                "Chat route limit reached. Revoke an existing route first.",
            ));
        }
        let pair = policy::tagged("pair");
        let a = policy::tagged("route");
        let b = policy::tagged("route");
        let forward = member(peer, &ts, &pair, &a, &b);
        let reverse = member(id, &ts, &pair, &b, &a);
        for (owner, row, r) in [(peer, target.as_ref(), &reverse), (id, &staged, &forward)] {
            let cmd = policy::change(owner, row, r, "created", &ts)?;
            let Command::Patch { mutation, .. } = &cmd else {
                return Err(denied());
            };
            let mut next = row.clone();
            next.as_object_mut()
                .ok_or_else(denied)?
                .extend(mutation.set.clone());
            if !grants(&next).contains(r) {
                return Err(denied());
            }
            changes.push((owner.to_owned(), guard(&rows[owner]), cmd));
        }
        if let Some((_, _, Command::Patch { mutation, .. })) = changes.last() {
            staged
                .as_object_mut()
                .ok_or_else(denied)?
                .extend(mutation.set.clone());
        }
        selected.push(forward);
    }
    if request["type"] == "turn_queued" && request["chat_route_revision"] != revision(&selected) {
        return Err(error(
            409,
            "A selected chat route changed. Review the queued mention before sending.",
        ));
    }
    Ok(Plan { selected, changes })
}
