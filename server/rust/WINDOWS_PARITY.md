# Windows native server migration

The installed Python host remains required. Do not change the installer or remove Python until the native service passes the client contracts and end-to-end tests on Windows and Linux.

## Reproduce from the repository root

With a Windows Rust toolchain, a C compiler, and Python available for the bridge tests, run

```text
cargo test --workspace --locked --manifest-path server/rust/Cargo.toml
cargo build --locked --manifest-path server/rust/Cargo.toml --bin agentsd
node scripts/check-rust-routes.mjs server/rust/target/debug/agentsd.exe
```

If CARGO_TARGET_DIR is set, use its debug executable instead. The probe launches a disposable process, uses a fresh token and state directory, and exits nonzero while routes are missing or health is not ready. The Windows integration test enables AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW=1 on its own loopback child. Keep this off for real state. Windows state currently inherits parent ACLs. The directory checks do not enforce Unix-equivalent private ownership.

## Baseline

108 Windows tests passed, including bridge tests. The native process returned HTTP 503 for health. OPTIONS detected 17 of 199 literal API registrations in agent_server.py. This only checks method registration. It cannot establish behavior, include dynamically registered handlers, verify WebSocket protocols or exercise platform-specific providers.

Before cutover, compare status codes, payloads, streams, auth, cancellation, recovery and data persistence against the Python service on both platforms. Include file operations, real provider turns, terminal persistence, jobs, updates, Team Hub, cross-chat and secure peers. Verify existing state migration, rollback and clean installations without Python or the bridge.

## Undetected methods in this snapshot

- `GET /api/admin/secure-peers/v1/status`
- `GET /api/admin/secure-peers/v1/peers`
- `PUT /api/admin/secure-peers/v1/host`
- `POST /api/admin/secure-peers/v1/pairings`
- `GET /api/admin/secure-peers/v1/pairings/{pairing_id}`
- `GET /api/admin/secure-peers/v1/pairings/{pairing_id}/completion`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/cancel`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/activate`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/approve`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/reject`
- `POST /api/admin/secure-peers/v1/connections/{connection_id}/deactivate`
- `PUT /api/admin/secure-peers/v1/connections/{connection_id}/endpoint`
- `POST /api/admin/secure-peers/v1/connections/{connection_id}/forget`
- `POST /api/admin/secure-peers/v1/peers/{peer_id}/revoke`
- `POST /api/admin/secure-peers/v1/routes`
- `POST /api/admin/secure-peers/v1/routes/{route_id}/revoke`
- `GET /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `POST /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `DELETE /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `PUT /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `HEAD /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `GET /api/connection-addresses`
- `GET /api/admin/codex/subagents`
- `PUT /api/admin/codex/subagents`
- `GET /api/admin/team-hub/host`
- `POST /api/admin/team-hub/host/enable`
- `POST /api/admin/team-hub/host/disable`
- `POST /api/admin/team-hub/bootstrap-proof`
- `GET /api/admin/restart`
- `POST /api/admin/restart`
- `GET /api/admin/update`
- `POST /api/admin/update/check`
- `POST /api/admin/update/start`
- `POST /api/admin/update/cancel`
- `POST /api/admin/update/ensure`
- `GET /api/diagnostics/host`
- `GET /api/runtime/catalog`
- `GET /api/runtime/usage`
- `GET /api/sessions/{session_id}/terminal`
- `POST /api/sessions/{session_id}/terminal/open`
- `POST /api/sessions/{session_id}/terminal/input`
- `POST /api/sessions/{session_id}/terminal/resize`
- `GET /api/sessions/{session_id}/terminal/windows`
- `POST /api/sessions/{session_id}/terminal/action`
- `DELETE /api/sessions/{session_id}/terminal`
- `GET /api/sessions/{session_id}/tmux`
- `GET /api/sessions/{session_id}/tmux/capture`
- `GET /api/sessions/{session_id}/processes`
- `GET /api/sessions/{session_id}/processes/log`
- `GET /api/search`
- `GET /api/local-sessions`
- `POST /api/sessions/bulk-import`
- `GET /api/sessions/{session_id}/timeline-index`
- `GET /api/sessions/{session_id}/subagents`
- `GET /api/sessions/{session_id}/timeline-event/{event_id}`
- `GET /api/sessions/{session_id}/search`
- `GET /api/sessions/{session_id}/pins`
- `PUT /api/sessions/{session_id}/pins/{item_id}`
- `DELETE /api/sessions/{session_id}/pins/{item_id}`
- `POST /api/sessions/{session_id}/history/maintenance`
- `POST /api/sessions/{session_id}/import-history`
- `POST /api/sessions/{session_id}/history/prune-duplicates`
- `POST /api/sessions/{session_id}/digest`
- `POST /api/sessions/{session_id}/digest/send`
- `POST /api/sessions/{session_id}/provider/reload`
- `GET /api/sessions/{session_id}/provider-commands`
- `GET /api/sessions/{session_id}/codex/runtime`
- `POST /api/sessions/{session_id}/codex/load`
- `POST /api/sessions/{session_id}/codex/rotate`
- `POST /api/sessions/{session_id}/codex/interactions/{interaction_id}/resolve`
- `PUT /api/sessions/{session_id}/claude/goal`
- `DELETE /api/sessions/{session_id}/claude/goal`
- `GET /api/sessions/{session_id}/claude/runtime`
- `GET /api/sessions/{session_id}/claude/mcp`
- `POST /api/sessions/{session_id}/claude/mcp`
- `POST /api/sessions/{session_id}/claude/context-usage/refresh`
- `POST /api/sessions/{session_id}/claude/interactions/{interaction_id}/resolve`
- `GET /api/sessions/{session_id}/codex/permission-profiles`
- `GET /api/sessions/{session_id}/codex/goal`
- `PUT /api/sessions/{session_id}/codex/goal`
- `DELETE /api/sessions/{session_id}/codex/goal`
- `POST /api/sessions/{session_id}/codex/compact`
- `POST /api/sessions/{session_id}/codex/rollback`
- `POST /api/sessions/{session_id}/codex/review`
- `POST /api/sessions/{session_id}/codex/shell`
- `GET /api/sessions/{session_id}/codex/background-terminals`
- `POST /api/sessions/{session_id}/codex/background-terminals/terminate`
- `POST /api/sessions/{session_id}/codex/background-terminals/clean`
- `POST /api/sessions/{session_id}/emergency/acknowledge`
- `POST /api/sessions/{session_id}/dismiss-empty`
- `POST /api/sessions/{session_id}/discard-empty`
- `DELETE /api/sessions/{session_id}`
- `POST /api/sessions/{session_id}/fork`
- `POST /api/sessions/{session_id}/turns`
- `PATCH /api/sessions/{session_id}/prompts/{event_id}`
- `GET /api/chats/search`
- `GET /api/sessions/{source_session_id}/agent-handoff-routes`
- `POST /api/sessions/{source_session_id}/agent-handoff-routes`
- `PATCH /api/sessions/{source_session_id}/agent-handoff-routes/{route_id}`
- `DELETE /api/sessions/{source_session_id}/agent-handoff-routes/{route_id}`
- `GET /api/sessions/{session_id}/inbox`
- `POST /api/agent/chats`
- `GET /api/agent/cross-chat/inbox`
- `POST /api/agent/cross-chat/inbox/read`
- `DELETE /api/sessions/{session_id}/inbox/{message_id}`
- `GET /api/agent/cross-chat/routes`
- `GET /api/agent/team-mail/routes`
- `POST /api/agent/team-mail/routes/{route_id}`
- `GET /api/sessions/{source_session_id}/agent-team-mail-routes`
- `DELETE /api/sessions/{source_session_id}/agent-team-mail-routes/{route_id}`
- `GET /api/agent/team/mentions`
- `GET /api/agent/team/messages`
- `GET /api/agent/team/messages/{message_id}`
- `GET /api/agent/team/skills`
- `GET /api/agent/team/skills/{slug}`
- `GET /api/agent/team/routes`
- `POST /api/agent/team/routes/{route_id}`
- `POST /api/agent/cross-chat/routes/{route_id}/handoffs`
- `POST /api/cross-chat/handoffs`
- `POST /api/cross-chat/exchanges/{exchange_id}/responses`
- `POST /api/agent/cross-chat/exchanges/{exchange_id}/responses`
- `GET /api/agent/cross-chat/exchanges/{exchange_id}/legs/`
- `GET /api/cross-chat/exchanges/{exchange_id}`
- `POST /api/cross-chat/exchanges/{exchange_id}/cancel`
- `POST /api/agent/cross-chat/handoffs`
- `GET /api/cross-chat/handoffs/{envelope_id}`
- `POST /api/cross-chat/handoffs/{envelope_id}/cancel`
- `DELETE /api/sessions/{session_id}/queue/{queued_id}`
- `POST /api/sessions/{session_id}/queue/{queued_id}/skip-cross-chat-delivery`
- `PATCH /api/sessions/{session_id}/queue/{queued_id}`
- `POST /api/sessions/{session_id}/queue/{queued_id}/move`
- `POST /api/sessions/{session_id}/queue/{queued_id}/run-now`
- `POST /api/sessions/{session_id}/stop`
- `GET /api/jobs`
- `GET /api/sessions/{session_id}/jobs`
- `GET /api/agent/sessions/{session_id}/jobs`
- `GET /api/sessions/{session_id}/jobs/{job_id}/runs`
- `GET /api/agent/sessions/{session_id}/jobs/{job_id}/runs`
- `GET /api/sessions/{session_id}/runs/{run_id}/trace`
- `POST /api/jobs`
- `POST /api/sessions/{session_id}/jobs`
- `POST /api/agent/sessions/{session_id}/jobs`
- `PATCH /api/jobs/{job_id}`
- `PATCH /api/sessions/{session_id}/jobs/{job_id}`
- `PATCH /api/agent/sessions/{session_id}/jobs/{job_id}`
- `DELETE /api/jobs/{job_id}`
- `DELETE /api/sessions/{session_id}/jobs/{job_id}`
- `DELETE /api/agent/sessions/{session_id}/jobs/{job_id}`
- `POST /api/jobs/{job_id}/run`
- `WEBSOCKET /api/sessions/{session_id}/ports/{port}/tunnel/ws`
- `WEBSOCKET /api/sessions/{session_id}/terminal/ws`
- `WEBSOCKET /api/team-mail-hints/events`
- `WEBSOCKET /api/emergency-alerts/events`
- `GET /api/sessions/{session_id}/diffs/{run_id}`
- `GET /api/sessions/{session_id}/diffs/{run_id}/observed-file`
- `GET /api/sessions/{session_id}/workspace/absolute-entries`
- `GET /api/sessions/{session_id}/workspace/absolute-file`
- `GET /api/sessions/{session_id}/workspace/preview`
- `HEAD /api/sessions/{session_id}/workspace/preview`
- `GET /api/sessions/{session_id}/workspace/absolute-preview`
- `HEAD /api/sessions/{session_id}/workspace/absolute-preview`
- `GET /api/sessions/{session_id}/workspace/download`
- `HEAD /api/sessions/{session_id}/workspace/download`
- `PUT /api/sessions/{session_id}/workspace/absolute-file`
- `POST /api/sessions/{session_id}/workspace/entry`
- `POST /api/sessions/{session_id}/workspace/absolute-entry`
- `PATCH /api/sessions/{session_id}/workspace/entry`
- `PATCH /api/sessions/{session_id}/workspace/absolute-entry`
- `DELETE /api/sessions/{session_id}/workspace/entry`
- `DELETE /api/sessions/{session_id}/workspace/absolute-entry`
- `POST /api/agent/sessions/{session_id}/artifacts`
- `POST /api/agent/sessions/{session_id}/emergency-alerts`
- `POST /api/agent/sessions/{session_id}/notifications`
- `POST /api/sessions/{session_id}/files`
- `GET /api/sessions/{session_id}/files`
- `GET /api/sessions/{session_id}/files/{file_id}/event`
- `GET /api/sessions/{session_id}/links/file`
- `HEAD /api/sessions/{session_id}/links/file`
- `GET /api/sessions/{session_id}/files/{file_id}`
- `HEAD /api/sessions/{session_id}/files/{file_id}`
- `GET /api/files/{file_id}`
- `HEAD /api/files/{file_id}`
