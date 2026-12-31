# Windows native server migration

The installed Python host remains required. Do not change the installer or remove Python until the native service passes the client contracts and end-to-end tests on Windows and Linux.

## Reproduce from the repository root

### Source changes since the last verified snapshot

The v7 composer can now request both directions on first use. The Rust
preview checks the structured grant marker, capability, same-server Codex
sessions, exact title and UTF-16 span. Durable admission precedes the
registry batch and provider dispatch follows it. A partial pre-existing
grant must be resolved explicitly. Queued references bind the route revision.

The new source has not undergone functional or real-app testing. Exercise
first contact, cancellation, queue replay, revocation and restart in the
desktop and IDE clients before cutover. Earlier fixture results below
cover preconfigured routes only.

Interactive guest access and paired outbound Team transport require the
optional interactive-shares and team-member features respectively. The
host control router needs an embedding runtime that owns the listener,
verified remote ingress, pairing keys and managed Hub lease. The standalone
binary does not supply that runtime. Do not infer availability from the
route declarations. Team recipient selection, polling, guest controls and
host lifecycle still need parity checks. Historical counts below predate
these source changes.

Reading through the provider publishes both timeline receipts before
acknowledging the SQLite outbox. The desktop inbox remains passive.
The optional `AGENTSDOCK_NATIVE_IDLE_INBOX=1` setting schedules an idle
read-only Codex check on supported bound chats. Its Folio tool access is
limited to inbox listing and reading. Leave this off for normal installs.
For paired local Codex sessions, the optional Windows preview setting
`autoReply: true` in `rust-preview.json` sets `AGENTSDOCK_NATIVE_INBOX_REPLIES=1`.
This takes precedence over idle checks and can incur model usage. Only
explicit reply exchanges qualify. A temporary read-only Codex session uses
recent user messages and final answers from the recipient, excluding tool
output. It does not resume the original writer. The server validates the
exchange and records the answer and read receipt together. Provider failure
can still leave a request unanswered. The requesting chat receives inbox
mail without starting another model turn.

Use QA_MAIL_REPLY=1 for the Windows Codex fixture or QA_MAIL_REPLY=recover
for restart recovery. Both passed. Two isolated chats with a live Windows
Codex model also returned exactly one linked answer containing a marker
provided only to the recipient. This check did not cover Claude.

The Windows fixture includes new checks for grant revocation, UTF-16
offsets, bilateral receipts and restart replay. They passed on both the
Codex CLI and Electron main-process client paths against a loopback model.
The renderer requires the full on-send grant contract, which the preview
does not advertise. Initial authorization from the composer is still open.

The 28 non-Team, non-sharing methods listed in the historical gap report
below now have Rust handlers. The report retains its original measurements.
The Windows workspace passed 188 tests with one child fixture ignored by
default. The API suite with the sharing feature compiled in passed 49
tests, overlapping the workspace count. No public share was created.
The default route probe exercised sessions and detected 200 of 268 methods
with zero method mismatches. Team (37) and sharing (31) remain absent.
Default health still returns 503. Registration alone does not verify behavior.

Set `QA_NATIVE_CONTROLS=1` for the Windows Codex script to exercise the
isolated restart, stale identity and signature rejection, invalid credential
imports, Claude and Gemini session creation, runtime queries and rejection
of stale approvals. These passed. Real provider sign-ins, model output,
signed activation, the renderer and Linux remain unverified in this run.

| Area | Methods | Boundaries awaiting acceptance |
| --- | ---: | --- |
| Claude and Gemini | 9 | Native CLI streaming, approval ownership, Stop, history, Claude goals, context and MCP controls. Default permissions and ordinary text only. Compare each native client separately. |
| Authentication | 5 | CLI login and cancellation, completion and file imports in isolated provider homes |
| Artifacts | 1 | Project path containment, attachment download, duplicate publication and crash recovery |
| Agent chat creation and exchanges | 6 | Creating a chat requires a separate capability which is not issued. Mailbox exchanges require existing grants and bind responses to the reader run. No new MCP commands are enabled. |
| Lifecycle | 7 | Idle restarts, update checks, scheduling, cancellation, activation and rollback in disposable services only. Forced restart and interrupted-turn continuation are outside this implementation. |

The optional `agentsd managed` supervisor requires a private existing state
directory and a fixed port. A signed manifest must specify
`native_assets[<os>-<arch>]` with the exact release binary name, size and
lowercase SHA-256. The name is `agentsd-<version>-<os>-<arch>` with the
platform executable suffix. Existing archive-only releases cannot activate
the Rust service. The release pipeline and installed launchers have not
been switched. Validate startup, rollback and Windows directory permissions
before enabling managed installations. Keep public sharing disabled.

Do not count handler registration as functional coverage. A fresh route
probe, Windows and Linux regression runs and actual desktop acceptance are
still required before replacing the Python host.

### Windows batch verification

Set `QA_SCOPED_TOOLS=1` for the Windows Codex or Electron client script to
exercise native forks, independent continuation after restart, digest preview
and delivery, job creation and listing without chat routes, denied mailbox
access, notification replay and emergency acknowledgement. These passed on
both transports with a real CLI and a loopback Responses fixture. A new
workspace-write session applied a file patch and recorded a diff that survived
restart. The same patch was denied in a new default read-only session.
The Windows sandbox default is per thread and requires an explicit project
edit scope with no existing sandbox selection.

Electron also exercised shell, review, goals, history, rotation and manual
and automatic compaction. The Git fixture covered staging, commit, conflict
resolution and rebase. No live account, full desktop UI or Linux acceptance
was exercised in this run. Approval and elicitation responses, active goal
forks, interrupted digest recovery and successful CLI sign-in changes still
need dedicated coverage. Read-only public sharing stayed disabled. No
share was created. Team, other provider runtimes, interactive sharing,
managed restart and updates are outside this verified subset.

### Validation commands

With a Windows Rust toolchain, a C compiler, and Python available for the bridge tests, run

```text
cargo test --workspace --locked --manifest-path server/rust/Cargo.toml
cargo build --locked --manifest-path server/rust/Cargo.toml --bin agentsd
node scripts/check-rust-routes.mjs server/rust/target/debug/agentsd.exe --exercise
node scripts/test-rust-codex-windows.mjs server/rust/target/debug/agentsd.exe PATH_TO_CODEX_EXE
node electron/scripts/test-rust-client.mjs server/rust/target/debug/agentsd.exe PATH_TO_CODEX_EXE
```

If CARGO_TARGET_DIR is set, use its debug executable instead. The probe launches a disposable process, uses a fresh token and state directory, and exits nonzero while routes are missing or health is not ready. The Windows integration test enables AGENTSDOCK_WINDOWS_WORKSPACE_PREVIEW=1 on its own loopback child. Keep this off for real state. Windows state currently inherits parent ACLs. The directory checks do not enforce Unix-equivalent private ownership.

## Baseline

The optional `--exercise` flag requires Node 22.4 or later with built-in WebSocket
support. It adds actual HTTP and WebSocket assertions to the registration
probe. A completed run sets `exercisedSessions` to true. The overall command
still exits with code 1 while the migration is incomplete.

188 workspace tests and 21 Codex runtime fixture tests passed on Windows, including bridge and Side chat helper tests. One ignored subprocess fixture runs inside the cancellation test. The default listener returned HTTP 503 for health. The isolated desktop preview returned HTTP 200 with client_api_ready false. OPTIONS detected 172 of 268 unique method/path pairs from the exported API contract (version 28). 96 were undetected. The narrower primary-module check detected 141 of 199. Registration alone does not verify behavior, WebSocket handshakes, media transcoding or production readiness. The Linux workflow checks the exported contract against the live Python registrations.

The Electron pane inspector captured the same output before and after creating
a second window. A stale ID failed after terminal deletion. This covers the
Rust-managed PTYs. External Linux tmux sessions, their process trees and
restart persistence remain outstanding.

The Electron client opened two real WebSocket connections per language to
Pyright and TypeScript Language Server and obtained distinct symbols from
different unsaved contents of the same URI. Tests also cover split UTF-8
frames, initialization overrides and termination of a running Windows child
when its job handle closes. Linux process groups and rendered UI remain
untested.

Windows loopback testing used the installed Codex CLI, an isolated Responses
fixture and the Electron main-process client. The CLI discovered the private
MCP tool, listed a reciprocal route, sent mail twice with a stable key and
read an unread snapshot twice. The desktop saw one message. Registration
replay after restart preserved one event per participant. Ordinary desktop
credentials were rejected by the agent endpoint. No live model, renderer,
Linux run, automatic wake, user delegation or scheduled-job mail was verified.

### Windows behavior checked on disposable listeners

| Contract methods | Count | Checks and limitations |
| --- | ---: | --- |
| Session list, creation, detail, update, read, unread and order | 7 | Authentication, invalid cursor, persistence, ordering with two sessions and title after restart |
| Session event stream | 1 | WebSocket protocol, invalid token close, live backend change, replay and reconnect after the last sequence |
| Codex goals | 2 | Native header, browser rejection, status, enable and reject disable |
| Directory completion | 1 | Drive list and Unicode folder |
| Workspace | 12 | Default access returned 503 on the workspace root. With the Windows preview flag, tested listing, search, text read/write, conflicts, create/rename/delete, GET and HEAD for preview/download, ranges and restart |
| Absolute workspace | 8 | Local paths only. Tested Unicode paths, entry creation, enumeration, read/write, stale revisions, rename, cross-directory moves without overwrite, deletion and ranged GET/HEAD. The Electron main-process client also exercised these operations except HEAD and rename in an isolated profile. SSH paths are rejected. |
| Native provider settings | 8 | Electron checked Claude, OpenCode and Gemini against isolated HTTP fixtures, including stale writes, invalid keys, public catalogs, explicit probes and forgetting credentials. A temporary profile and an isolated Cursor CLI fixture exercised account metadata and catalog filtering. Real external accounts and non-Codex turn execution remain unverified. |
| Codex provider | 6 | Get, save, reset, connection check, saved and entered model discovery against a local endpoint using a disposable key |
| Native Codex | 7 | Text send, Stop, timeline, queue edit, move, delete and run-now through a real CLI with local model responses |
| Synced Side chat | 4 | Native Codex CLI with a loopback Responses endpoint. Read, submit, retry, stop, clear, resume after restart and main journal isolation. |
| Git | 4 | Real Git and Electron client. Status, staged and unstaged diff, partial commit, rename, lock and revision checks, hooks and filters, merge resolution and abort, consecutive rebase conflicts |
| Attachments | 9 | Upload, list, origin event, scoped and legacy downloads, linked files, HEAD and ranges. Tested ownership rejection, restart and provider prompt. No video transcoding acceptance |
| Search and anchors | 4 | Session and cross-session queries, title selection, event lookup, private field exclusion and identity stability |
| Pins | 3 | Message and file pins, If-Match conflicts, tombstone after restart and cross-session rejection |
| Placeholder cleanup | 2 | Electron device isolation, restart, rename, stale timestamps and conditional retirement. Destructive discard requires a native unused session with no receipts or unrecognized resources |
| Codex inspection and goals | 4 | Electron main process and native CLI with loopback model verified paused goal, ordinary send, goal history, restart, budget edits, automatic continuation, deadline and manual interruption. See goal checks below |
| Codex compaction | 1 | With `QA_COMPACT_ONLY=1`, the Electron client and native CLI verified pre-compaction usage from the loopback model, paired start and terminal records, preserved history after restart, subsequent send, busy rejection and Stop. Adding `QA_AUTO=1` triggered native automatic compaction after a synthetic high usage sample. Verified the runtime callback, contiguous event sequence, matching compaction IDs, durable history and usage after restart. Only terminal usage is checkpointed to disk. Abrupt exit, periodic checkpoints and renderer behavior remain unverified. |
| Terminal | 8 | Windows ConPTY, command execution, token isolation, window switching, resize, detach, replay, close, process exit and archive restrictions. Linux tmux persistence and remote SSH remain untested |
| Codex background terminals | 3 | Active enumeration, rejection without confirmation and Electron cleanup of an empty list after restart. A live background process has not been terminated |
| Codex subagent settings | 2 | Server cap, validation, per-chat override, idle application after an active turn, reset and restart. Concurrent descendants have not been exercised |
| Codex runtime | 2 | Empty load, busy rejection, passive cold read and explicit resume with the original thread and unchanged journal. Live token accounting, rollout health and interactive approvals are pending |
| Run diagnostics | 3 | Active and idle app-server snapshots, trace cursors and anchor rejection. Electron verified denial of unattached logs with an active Codex CLI. HTTP checks covered invalid queries, absent sessions and idle runs. Rust tests exercised successful bounded reads from temporary files with synthetic terminal metadata. No live positive terminal or renderer check yet. Only terminal arguments with an OS PID and regular non-hidden workspace paths are considered. Shared app-server descriptors and Linux process-tree discovery are excluded. |
| Desktop jobs | 10 | Native interval, cron and RRULE jobs, archive pause, manual launch, restart, scope, limit, grouping and run history. Only native Codex chat jobs can run. Existing Python jobs remain with their original scheduler |
| Prompt revision, usage, host diagnostics and address discovery | 4 | Edited and cleared an existing prompt, verified search, attachment reply and restart. Checked custom endpoint isolation, host samples and loopback address filtering. Live ChatGPT allowance and LAN discovery still need external checks |
| Retained diffs and port forwarding | 3 | Read patch and text snapshots through Electron. Bounded local comparisons are tested separately. The native CLI denied the command so successful command capture remains unverified. Binary loopback echo and invalid credentials tested |
| Native Codex tools and controls | 9 | Tested temporary Side questions, replay, cancellation and isolation, skills/list and invocation, idle provider reload, account and model picker, and an empty descendant snapshot. The installed CLI rejects thread/rollback. Active descendant transitions have synthetic coverage only. Other providers and live quota changes are outstanding |
| Delete native Codex chat | 1 | Electron repeat deletion, Windows active refusal, idle cleanup, restart, attachment isolation and metadata recovery. Terminal windows close on deletion. Active provider work must stop first |
| Desktop inbox and handoff routes | 6 | Electron tested paginated passive reads, edited bodies, deletion and grant management. Restart coverage includes interrupted deletion and reciprocal revocation. The private Codex MCP test additionally exercised new mail and read receipts. Automatic wake and the renderer remain unverified |
| Handoff and exchange details, cancellation and queue skip | 5 | Electron inspected seeded handoffs and exchanges. Verified exact queue identities, unread cancellation, replay and duplicate suppression. Live provider delivery, active response leases and renderer acceptance remain open |
| Health | 1 | HTTP 503 with readiness false. The service deliberately reports incomplete migration |

The provider regression also loaded a saved Claude chat binding across restart.
It retained its original model after changing defaults. Forget blocked it,
another endpoint did not restore it and reconnecting the verified original
endpoint restored access. Codex default changes rejected stale and unverified
revisions. These tests do not establish native provider output parity.

The Electron main-process client exercised local session discovery against
the Windows Rust listener with isolated native-format Claude, Codex, Cursor
and Gemini histories. It checked optional sources, parked IDs, sidechains,
partial records, rewinds, ambiguous IDs and invalid instance metadata.
With QA_HISTORY_ONLY=1 the same client also checks a mixed import batch,
provider IDs, prompt and commentary order, compact pages, duplicate rejection
and replay after restart. Only isolated native-format samples were used.
The application journal still has an 8 MiB cap. Custom Gemini binding, live
resume from imported transcripts, legacy metadata repair, renderer
selection, full native-client parity and Linux verification remain outstanding.
Importing a non-Codex transcript does not enable that provider runtime.
The Codex-only desktop preview cannot report readiness for such a registry.

The history-only run exercises explicit Codex and Claude refresh, repeated
exchanges, bounded continuation across restart, disjoint source replacement,
one-shot Cursor and Gemini behavior, and both sides of journal recovery.
The full Electron client run also checks active-turn refusal and appending
external messages to a real CLI timeline backed by a loopback model.
Opening an idle chat or subscribing to its event stream schedules a check
for external Claude and Codex messages. The history-only test also exercises
concurrent reads, explicit retry, restart, and seven WebSocket messages in
three batches with contiguous sequences. The tests use isolated source files.
The worker skips unchanged files by identity, size and modification time.
It verifies a changed source by rereading the projected transcript prefix.
Large-file performance and parity with legacy import metadata are unverified.

The history-only Electron run calls the authenticated prune endpoint and
reads its results through the desktop client. Checks cover byte-identical
dry runs, explicit apply, retained commentary, stable sequence numbers,
repeat cleanup, recovery on either side of a commit and subsequent imports.
The full client run checks active-turn refusal. The native journal retains
private sequence checkpoints in place of removed events. The 8 MiB rewrite
limit still applies. Arbitrary legacy Python journals and renderer controls
have not been validated.

The additional Windows provider suite ran 21 tests with
`cargo test -p agentsdock-providers --features fixture-tools --test codex_runtime`.
It verified retained ownership across early goal turns using fixture notifications.

With `QA_GOALS_ONLY=1`, the Electron harness also exercised public goal
activation with the installed Codex CLI. A loopback model completed the
first turn and held the next. The three-second limit interrupted that turn.
Resume failed until the budget was increased. Stop, restart with unchanged
events, pause during a pending request and clear during a pending request
were checked. The harness used an isolated read-only chat. Real model
completion, renderer parity, tool grants for resumed goals, abrupt process
loss and ambiguous activation timeouts still need verification.

With `QA_REVIEW_ONLY=1`, Electron and the installed CLI verified a custom
inline review with a loopback response, one stored answer, overlapping
request rejection, Stop during a second review, restart and another message.
The CLI uses distinct review and nested model turn IDs. Detached delivery
returns 501 as in Python. Other target shapes were unit tested only.
Real model content, renderer parity and recovery from mid-review process
loss remain unverified.

With `QA_SHELL_ONLY=1`, the Electron main process and installed CLI ran
confirmed echo commands in idle and active chats against a loopback model.
Checks covered invalid confirmation, browser rejection, exit status, journal
replay, subsequent chat, concurrent command rejection and Stop. Active
commands currently require an ordinary Codex turn. Goals, interrupted
transport, renderer confirmation and Linux still need validation.

With `QA_ROTATE_ONLY=1`, HTTP rotation and the Electron event stream verified
usage reset, rollout size, history replay and rejection during a turn. The
installed Codex CLI sent the handoff once in developer context to a loopback
model. The test verified restart, no handoff when disabled, and retry after
simulated interruptions on either side of journal publication. The compaction
test checks that interrupted attempts do not inflate the saved count.
Loaded active goals and busy descendants can still prevent rotation.
Renderer controls, live provider behavior, injection failure recovery and
Linux remain unverified.

### Why 96 methods could not be exercised

Native-header OPTIONS returned 404 for 96 contract entries. Internal
Rust code or Python tests alone cannot verify those contracts.

## Windows workspace and history acceptance

Run `node scripts/test-rust-workspace-git.mjs <agentsd.exe>` with Git on PATH.
The native Codex smoke script also checks attachment ownership, search and
pin persistence. The Electron main-process client exercised both upload
transports. The desktop renderer, existing installations, large histories,
external provider attachment access, Linux and Git recovery on disk failure
still require validation. Full-text search builds a temporary FTS5 index per
chat for each query. It does not yet reuse a background index.

## Windows native Side chat preview

The Rust desktop preview exposes synchronized Side chat for Codex sessions with
an existing parent thread. It keeps its SQLite history and receipts separate
from the main event journal. The native CLI and Electron main-process client
were exercised with a loopback Responses endpoint. The endpoint verified
that a side request contained the parent marker. Electron read the answer
and cleared the conversation. A separate external model check timed out
during the main turn, before the fork. Renderer behavior, full live activity
parity, Claude, the older unsynchronized endpoints and in-place upgrades
remain unverified. No production data was used for the state directory.

## Windows native Codex acceptance

The native smoke test runs in a temporary state directory with a fresh Codex
home. It enables the two native preview flags, verifies retry deduplication
and both interrupted turns, then checks the completed answer in the journal.
It restarts the worker and verifies the saved provider revision, restored
events and a duplicate request with no second model invocation.
A separate isolated Electron network client test sent two real model requests
through the Rust server. The second correctly repeated a test marker from
the first in lowercase. No Python worker was involved in those requests.

The desktop preview requires loopback, native text send, an explicit Codex
executable and home, and read-only chats with jobs blocked. Preview health can
return HTTP 200 with `client_api_ready` still false. The installed Python
service remains required. This run did not test the full renderer, native
thinking text parity, production credentials on custom providers, or Linux.

## Side chat acceptance

Isolated HTTP tests used the Windows Python worker with the release build of
`folio-side-chat.exe` and the installed Ubuntu Python worker code. A real Codex
main turn on GPT-6.3-Astra returned a test marker. GPT-6-Sol recalled it in a
native fork and transformed it on follow-up. Cancelling a third question
preserved the main answer. A separate Ubuntu test closed the native transport,
resumed the saved fork, and verified recall after switching models.

These checks exercised the HTTP boundary with fresh sessions. The desktop UI,
an upgrade of an existing installation, and the standalone Rust Side chat
routes were outside the scope of that earlier Python run.

## Undetected methods by feature

- sharing (31)
- providers (14)
- updates (7)
- team (37)
- agent_tools (1)
- messaging (5)
- files (1)

## Undetected methods in this snapshot

- `GET /api/admin/chat-shares/{session_id}`
- `POST /api/admin/chat-shares/{session_id}`
- `POST /api/admin/chat-shares/{session_id}/preview`
- `DELETE /api/admin/chat-shares/{session_id}/{share_id}`
- `DELETE /api/admin/claude/auth/login`
- `POST /api/admin/claude/auth/login`
- `POST /api/admin/claude/auth/login/complete`
- `POST /api/admin/codex/auth/import`
- `POST /api/admin/cursor/auth/import`
- `GET /api/admin/interactive-chat-shares/{session_id}`
- `POST /api/admin/interactive-chat-shares/{session_id}`
- `DELETE /api/admin/interactive-chat-shares/{session_id}/{share_id}`
- `GET /api/admin/restart`
- `POST /api/admin/restart`
- `POST /api/admin/secure-peers/v1/connections/{connection_id}/deactivate`
- `PUT /api/admin/secure-peers/v1/connections/{connection_id}/endpoint`
- `POST /api/admin/secure-peers/v1/connections/{connection_id}/forget`
- `PUT /api/admin/secure-peers/v1/host`
- `POST /api/admin/secure-peers/v1/pairings`
- `GET /api/admin/secure-peers/v1/pairings/{pairing_id}`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/activate`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/approve`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/cancel`
- `GET /api/admin/secure-peers/v1/pairings/{pairing_id}/completion`
- `POST /api/admin/secure-peers/v1/pairings/{pairing_id}/reject`
- `GET /api/admin/secure-peers/v1/peers`
- `POST /api/admin/secure-peers/v1/peers/{peer_id}/revoke`
- `POST /api/admin/secure-peers/v1/routes`
- `POST /api/admin/secure-peers/v1/routes/{route_id}/revoke`
- `GET /api/admin/secure-peers/v1/status`
- `POST /api/admin/team-hub/bootstrap-proof`
- `GET /api/admin/team-hub/host`
- `POST /api/admin/team-hub/host/disable`
- `POST /api/admin/team-hub/host/enable`
- `GET /api/admin/update`
- `POST /api/admin/update/cancel`
- `POST /api/admin/update/check`
- `POST /api/admin/update/ensure`
- `POST /api/admin/update/start`
- `POST /api/agent/chats`
- `GET /api/agent/cross-chat/exchanges/{exchange_id}/legs/{inbound_leg_id}/live-response`
- `POST /api/agent/cross-chat/exchanges/{exchange_id}/responses`
- `POST /api/agent/cross-chat/handoffs`
- `POST /api/agent/sessions/{session_id}/artifacts`
- `GET /api/agent/team-mail/routes`
- `POST /api/agent/team-mail/routes/{route_id}`
- `GET /api/agent/team/mentions`
- `GET /api/agent/team/messages`
- `GET /api/agent/team/messages/{message_id}`
- `GET /api/agent/team/routes`
- `POST /api/agent/team/routes/{route_id}`
- `GET /api/agent/team/skills`
- `GET /api/agent/team/skills/{slug}`
- `POST /api/cross-chat/exchanges/{exchange_id}/responses`
- `POST /api/cross-chat/handoffs`
- `POST /api/sessions/{session_id}/claude/context-usage/refresh`
- `DELETE /api/sessions/{session_id}/claude/goal`
- `PUT /api/sessions/{session_id}/claude/goal`
- `POST /api/sessions/{session_id}/claude/interactions/{interaction_id}/resolve`
- `GET /api/sessions/{session_id}/claude/mcp`
- `POST /api/sessions/{session_id}/claude/mcp`
- `GET /api/sessions/{session_id}/claude/runtime`
- `POST /api/sessions/{session_id}/gemini/interactions/{interaction_id}/resolve`
- `GET /api/sessions/{session_id}/gemini/runtime`
- `GET /api/sessions/{source_session_id}/agent-team-mail-routes`
- `DELETE /api/sessions/{source_session_id}/agent-team-mail-routes/{route_id}`
- `DELETE /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `GET /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `HEAD /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `POST /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `PUT /api/team-hub-secure/{connection_id}/{hub_path:path}`
- `WEBSOCKET /api/team-mail-hints/events`
- `GET /interactive-chat/assets/{asset:path}`
- `HEAD /interactive-chat/assets/{asset:path}`
- `GET /interactive-chat/{share_id}`
- `HEAD /interactive-chat/{share_id}`
- `GET /interactive-chat/{share_id}/controls`
- `POST /interactive-chat/{share_id}/controls`
- `GET /interactive-chat/{share_id}/events`
- `GET /interactive-chat/{share_id}/files/{handle}`
- `HEAD /interactive-chat/{share_id}/files/{handle}`
- `GET /interactive-chat/{share_id}/media/{handle}`
- `HEAD /interactive-chat/{share_id}/media/{handle}`
- `POST /interactive-chat/{share_id}/prompts`
- `POST /interactive-chat/{share_id}/redeem`
- `GET /interactive-chat/{share_id}/state`
- `POST /interactive-chat/{share_id}/uploads`
- `GET /share/{token}`
- `HEAD /share/{token}`
- `GET /share/{token}/media/{page}/{message_index}/{video_index}`
- `HEAD /share/{token}/media/{page}/{message_index}/{video_index}`
- `GET /shared-chat/{share_id}`
- `HEAD /shared-chat/{share_id}`
- `GET /shared-chat/{share_id}/media/{page}/{message_index}/{video_index}`
- `HEAD /shared-chat/{share_id}/media/{page}/{message_index}/{video_index}`
- `POST /shared-chat/{share_id}/unlock`
