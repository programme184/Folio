# Rust server migration workspace

Build just the standalone binary with
`cargo build --locked -p agentsdock-server`. Add
`--features interactive-shares,team-member` to include the optional sharing
and Team member routes. These features do not create a managed Team host.
The Python extension and legacy installers have been removed. See [the server guide](../README.md) for current startup instructions. References below to the former host and signed updates describe migration history.

The native desktop preview includes the synchronized Codex Side chat routes
for sessions with a parent thread. They require native control authorization.
Side conversations use a separate SQLite database and read-only Codex forks.
The optional preview remains scoped to disposable state. See WINDOWS_PARITY.md
for the tested boundaries and outstanding contracts.

For isolated integration, `AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND=1` enables
`POST /api/sessions/{id}/turns` on a server with `--codex-bin` and
`--codex-home`. It accepts ordinary text and a client request ID in newly
created read-only Codex chats with approval policy `never` and jobs access
`blocked`. It uses the saved model/effort and commits the receipt before
reporting acceptance. Ordinary text submitted while a turn is active is
persisted in the chat's queue. Unsupported request features are rejected.
This slice also streams committed provider events on the authenticated session
WebSocket and catches up by sequence after a disconnect or server restart.
The initial native history reader has a 16 MiB journal ceiling and a
10,000-event catch-up ceiling. List and detail serve these runtime chats,
with turn-based semantic paging for the supported timeline. Public Stop
targets only the owned native run and reports a pending stop until it settles.
The native queue supports FIFO promotion, revision-checked prompt edits,
adjacent moves, cancellation and Run Now. Busy Run Now waits for the exact
current turn to settle before starting the selected queued message. An explicit
Stop leaves the pending queue paused across restart. Startup retires a verified
orphaned application turn as interrupted and resumes pending messages in order.
It retains the committed history and does not dispatch the interrupted prompt
again. Runtime read cursors are
validated against the committed journal, and the latest agent cursor is
saved after a turn settles.

For an isolated desktop connection, also set
`AGENTSDOCK_NATIVE_DESKTOP_PREVIEW=1`. The server must bind to loopback,
enable the native text send option above, and use a registry containing only
native preview Codex chats. This mode exposes the scoped text, timeline,
read, Stop and queue workflow to the desktop. The general AgentsServer
contract is still reported as incomplete (`client_api_ready: false`); the
default native listener continues to return 503 at public health. No production
cutover is implied by this preview.

On Unix, authenticated `GET /api/working-directories/complete` now supplies
server-local directory completions. Scans are shallow, bounded in size and
concurrency, and return directories only. Remote-host completion remains
part of the workspace migration.

The loopback desktop preview exposes `workspace_files` for the selected chat's
working directory. Folio and Code OSS can list and search entries, open UTF-8
text, and save existing files with an expected content revision. Workspace
lookups use directory handles and reject symlink traversal. The capability is
limited to the chat root. Separate absolute path routes handle explicitly
selected local files and directories. Directory listing and entry mutations
require native control authorization. File reads, revision-checked saves and
preview streams use ordinary authenticated transport. SSH targets are rejected.
The Windows file preview is for isolated tests only (see WINDOWS_PARITY.md).

Authenticated `POST /api/sessions` now creates unbound default-connection chats
for all five backends. `PATCH /api/sessions/{id}` applies ordinary settings
through native domain rules and transactions. Backend changes reset inherited
model/effort and publish their application event.
The ordinary `/read`, `/unread` and `/order` routes persist native metadata and
return public projections; runtime-bound chats still need their actual owners.
The native application workflow validates request types, permissions and cwd,
generates random IDs and UTC timestamps, prepares a record under the registry's
exclusive mutation barrier, synchronizes the application journal, then publishes
the record through the durable registry transaction. The response uses the
public session projection. List (full/summary) and detail recheck event evidence
and can read the newly committed chat immediately and after restart.
`sessions/application_events` records a private decision intent before journal
publication. Registry recovery resolves its own transaction first; application
event recovery then rolls back an uncommitted journal or retains/finishes a
committed journal before any manager or request is admitted. The maintained
Python source refuses this intent. Conflicting bytes fail closed. These bounded
application journals are not the provider-streaming append service. Admitted
workflows survive HTTP caller cancellation through the registry's ownership.

`GET /api/sessions/{id}/events` now upgrades to an authenticated WebSocket for
these unbound chats, with desktop token subprotocol and legacy auth, bounded
subscriptions, catch-up before live delivery, deduplication, opt-in liveness
and restart close. The subscriber is captured before the snapshot to avoid
missing racing publications. Lag/gaps close for reconnect instead of advancing
a cursor. Initial event session snapshots use the public projection whitelist.

The strict native `/api/admin/codex/provider` routes now coordinate status,
save/reset, credential-only checks, model discovery and actual isolated native
compatibility probes. Custom Codex placeholders capture immutable revisions and
project their actual pending/disconnected catalogs. Requests retain owned checks,
settings commits and probe cleanup after waiter loss. A real CLI/loopback-model
HTTP journey exercises tool round trips and continuation, not live-model parity.

`chat/writer` and `chat/delivery` now provide a separate bounded append channel
for native provider events, with a pinned/exclusively locked journal, fsync
before broadcast, waiter-loss ownership, explicit lag and joined shutdown.
Real-process SIGKILL and file-size-limit checks cover durable restart and partial
write recovery. These ports are not yet assembled into public turn execution or
provider WebSocket projection; see [chat package documentation](crates/chat/README.md).

Native send receipt storage/coalescing now has compatible private records,
opaque journal-publication evidence and bounded restart recovery. Real-process
checks retain accepted sends after SIGKILL without repeating their admission
callback. The Codex source run now composes durable started evidence, independent
acceptance and actual terminal publication with that coordinator; an actual
isolated CLI/model-peer journey reuses the receipt after restart without model
dispatch. These ports are not yet wired to public turn/queue execution;
see [send acceptance contracts](crates/execution/src/receipts/README.md).

Provider imports, other providers' custom connections, runtime-bound chats, task execution and
subagent admission remain unavailable. Real process HTTP/WebSocket checks cover
creation, settings, backend changes, storage failure, retry, killed owners,
recovery, liveness and shutdown. Actual isolated Electron connection currently
shows the native readiness error. Successful desktop/live-provider acceptance
remains pending and the health gate stays closed.

The independent listener serves session detail for supported unbound
placeholders with absent or verified application journals. Creation and
backend-change events support sequence windows, visible and compact filtering,
and semantic counts and older-page cursors. Runtime-bound chats and journals
without application provenance still fail closed. Public health remains
unavailable to desktop clients pending the complete contract.

The `chat` crate now has a native forward event catch-up reader and shared
client egress policy. It pages to a fixed sequence boundary and binds byte
continuations to a file generation and the scanned sequence; replacement,
shrinkage or an older-sequence retry restarts from sequence. The policy filters
internal cross-chat rows, rejects foreign or unproven file records, removes
durable authority/request fields, normalizes job prompts and bounds output.
Provider-history source proof, non-string output rendering and fork-internal
run evidence remain mandatory host ports. The caller must finish sending a
page before advancing its cursor. The reader is not yet wired to a public
event WebSocket; native provider-history proof, delivery-lock registration,
live broadcasts and the health/session contracts remain pending.

`AGENTSDOCK_RUST_EVENT_CATCHUP=1` lets the maintained Python host use this
reader for event WebSocket history catch-up. The host keeps its existing
visibility and redaction projection, sparse sequence index, delivery lock and
live subscription. An indexed byte offset is rechecked against the file
generation in Rust before use. This is an opt-in host bridge, not an
independent Rust WebSocket endpoint.

The same crate now owns full-scan REST event page counts for session detail:
head/tail windows, `after`/`before`, latest persisted sequence, selected count
and omitted-before/after counts. `read_client_page` composes that reader with
the mandatory egress policy for ordinary, visible and compact timelines.
Native provider-history proof and the session application response still need
to be supplied before this can serve `/api/sessions/{id}`.

For isolated compatibility checks, `AGENTSDOCK_RUST_EVENT_PAGE=1` makes the
maintained Python host use the Rust scanner/counting loop for ordinary and
visible REST pages. Its callback still applies the existing Python source
proof, provider-history repair and egress projection. The current Electron
client normally requests semantic timeline pages, which use a separate index
path and do not exercise this opt-in page reader. This bridge is not a native
public route or evidence of standalone desktop readiness.

`AGENTSDOCK_RUST_SEMANTIC_FRAMING=1` separately moves complete JSONL line
framing for the semantic index into the Rust bridge. It duplicates the
already-open file descriptor, preserving the index's file generation, offset
and incomplete-tail rule. The selected-event pass uses the same native reader
and permits a final row without a newline, matching its prior behavior. The
semantic landmark state machine, provider
history/source proof and page selection remain in the maintained host. This
flag can be exercised by the current desktop's normal chat-open path.

The independent `agentsd` can construct the native Codex manager after startup
recovery with explicit `--codex-bin` and `--codex-home` absolute paths. It holds
the manager through service lifetime and joins its cleanup before closing the
session registry. The authenticated internal
`POST /internal/native/v1/codex/sessions/{id}/lease-check` route exercises
persisted chat selection, SDK startup and a native `config/read` request under
a manager-owned lease. It returns only the process generation and chat ID; the
SDK config is not returned. It does not create a thread or a turn. Public client routes still
need task adapters, event projection and the complete session contract;
`client_api_ready` remains false.

The ordinary client realm now has its own Rust HTTP middleware, separate from
strict native control authorization. `GET /api/health` authenticates with the
legacy ordinary token sources but returns HTTP 503, `ok:false` and
`client_api_ready:false` until the session, event and task APIs are actually
usable. The desktop therefore does not bind an incomplete service as ready.

The ordinary authenticated `GET /api/sessions` returns the exact empty list
for an empty native registry. For `summary=true`, it also projects strictly
unbound default Codex placeholders using proven static facts. At startup the
service verifies that each admitted event journal is absent or contains exactly
one `session_created` record for that chat, using descriptor-rooted private
reads; malformed, foreign and later records fail closed. The wire shape is
checked against the maintained Python host. If any record
needs live facts, the whole request returns 503 instead of a partial list.
Detail mode also returns 503 for nonempty state. Raw registry rows are never
returned. This route does not make the client API ready; the health gate
remains 503.

The strict native admin realm now also serves legacy GET and PUT
`/api/admin/codex/goals`. Server-wide disable remains retired. The complete
client API and app acceptance are pending.

## Current module boundaries

| Crate | Responsibility | Runtime dependency |
| --- | --- | --- |
| `contracts` | Registered API inventory and feature ownership | Rust/Serde |
| `identity` | Token comparison, Bearer parsing, strict native-header realm | Rust/Subtle |
| `providers` | Codex stdio, thread/turn/goal ownership and durable fork metadata | Rust/Tokio, native Codex CLI |
| `execution` | Committed fork handoff, provider settings coordination and startup recovery; full admission pending | Rust/Tokio, session and provider ports |
| `storage` | Snapshots, rollback-capable batches and descriptor-rooted private metadata | Rust/Unix libc |
| `lifecycle` | Process-lifetime state lease and legacy flock interoperability | Rust/Unix libc |
| `journal_scan` | Bounded record parsing/projection, metadata and receipt hashing | Rust/Serde; runtime I/O and budget ports |
| `chat` | Unbounded decimal cursors, journal crash-tail recovery and generation-bound event catch-up pages | Rust, scanner and projection policy ports |
| `unread_projection` | Live and recovered unread provenance | Python dict/callback adapter remains |
| `sessions` | Session domain, creation/restart rules and durable registry | Rust/Tokio; host observations supplied as data |
| `cross_chat` | Envelope/exchange ledger, additive migration, transaction ownership and recovery metadata | Rust/Rusqlite |
| `mailbox` | Passive SQLite messages, bounded snapshots/receipts, wake fences | Rust/Rusqlite; no Python callbacks |
| `api` | Native HTTP assembly and strict operational realm | Rust/Axum |
| `agentsd` | Independent executable, explicit configuration and shutdown | Rust/Tokio |
| `python_bridge` | Extension assembly and compatibility bindings | PyO3 |

The extension name stays `_agentsdock_journal_scan` for compatibility; its
assembly now lives in `crates/python_bridge`. Feature implementations are
separate libraries. `identity`, `storage`, `lifecycle`, `journal_scan` and
`chat` build without an embedded Python interpreter. The `agentsd` binary starts without spawning or
embedding Python. It currently exposes authenticated native status, not the
legacy client API. Its status and listening event explicitly report
`client_api_ready: false`; the public health gate reports unavailable and does
not claim that clients can cut over yet.

`identity::ordinary_request_authorized` now carries the legacy ordinary client
Bearer/header/URL token policy separately from strict native control auth. Its
Python bridge is a differential test port; the Rust public HTTP realm now has
ordinary-auth middleware, while complete feature handlers remain necessary
before client cutover.

The identity crate also implements the desktop's base64url WebSocket token
subprotocol and fixed non-secret protocol selection. The maintained host can
opt into this native socket policy with `AGENTSDOCK_RUST_IDENTITY=1`; it passes
the real ASGI headers and offered protocols through the bridge. The independent
Rust listener does not yet register the public event socket.

`AGENTSDOCK_RUST_IDENTITY=1` enables the native authentication policy in the
existing server. Ordinary token matching and strict privileged header handling
are separate realms. The comparison uses
[Subtle](https://docs.rs/subtle/2.6.1/subtle/trait.ConstantTimeEq.html), whose
slice comparison avoids content-dependent timing for equal lengths. The
existing server's browser, origin and route-specific guards still apply.

`AGENTSDOCK_RUST_LIFECYCLE=1` moves the legacy process state lease into Rust.
It uses the existing `.server-process.lock` inode, rejects unsafe link/owner/
permission cases, and closes the descriptor on release without unlinking it.
The lock is not inherited across exec. The Python host also retains its separate `execution_ownership` fence.
The native process acquires both fences via `ProcessOwnership`, using the same
`admin/state-owner.lock` inode and validating its owner, mode, links and identity.
Legacy installation root modes 0755/0750 are accepted; writable-by-others roots
and symlinked admin directories are rejected. Failed dual acquisition releases
the first lease. Neither fence is removed on exit. This does not complete
provider shutdown/update lifecycle migration.

`AGENTSDOCK_RUST_LEDGER=1` moves reverse last-sequence discovery and crash-tail
repair into the native chat journal. Existing async sequence/cache/delivery
ownership remains in the host. The Python adapter supplies the legacy JSON
decoder policy, preserving non-finite values, invalid UTF-8 replacement,
duplicate keys, arbitrary-size integers and configured Python digit limits.
`NativeSequenceDecoder` supplies a bounded interpreter-free policy for native
callers; its budgets are explicit and are not assumed equivalent to the legacy
decoder on every input. Budget failures never cause native repair to truncate.

The pure scanner uses `ScanInput` ports for I/O and clocks and `ReaderInput`
for standard Rust `Read + Seek` streams. Python streams/clocks/digests live
only in the bridge. `scan_record_details` exposes the last canonical positive
root `seq` as decimal digits, without narrowing it to u64 or treating booleans
and floats as event sequences.

## Registered API baseline

```sh
server/.venv/bin/python server/scripts/export_api_contract.py --check server/rust/crates/contracts/baseline/routes.json
```

The exporter imports the server in a subprocess with disposable configuration
and state. It captures root and included HTTP/WebSocket routes and records
opaque ASGI mounts explicitly. The baseline has 265 registration entries,
including two Team Hub mount boundaries; it does not expand the routes inside
those runtime mounts or claim any native HTTP handler is implemented. Changes
to a route's handler, feature owner, method or explicit status fail the check.
Overlapping legacy decorators with the same handler remain recorded.

This workspace starts the Python-to-Rust migration with the bounded JSONL
journal scanner. The existing `server/transcript_reader.py` facade still owns
record counts, cursor/receipt objects and default production behavior. The
native extension parses and projects each record and hashes raw receipts when
explicitly enabled.

The `unread_projection` crate now owns live unread provenance and the forward
and reverse recovery state machine. The Python adapter retains file opening,
snapshot identity checks, sparse-index resume and visibility callbacks. The
extension still uses the Python API for existing dicts and arbitrary-size
integer cursors; this is not yet a standalone Rust service.

`storage` owns raw journal append, rollback of imported batches, atomic session
snapshot publication and filesystem durability. Enable its bridge separately
with `AGENTSDOCK_RUST_STORAGE=1` in an isolated server with the native wheel
installed. Python still owns serialization, event sequence allocation,
mutation locks, the coalesced-save worker and broadcasting. Snapshots use
exclusive temporary files, publish by rename and have mode 0600 on Unix.
The independent storage switch permits rollback without changing the scanner.

## Installable native package

The package can be built with [Maturin](https://www.maturin.rs/config.html).
From `server/rust`, run:

```sh
native_sdist_target=$(mktemp -d /tmp/agentsdock-native-sdist.XXXXXX)
uv tool run --from 'maturin>=1.9,<2' maturin build --sdist --release --locked --out /tmp/agentsdock-native-wheels --target-dir "$native_sdist_target"
```

Use a fresh target directory for each source-archive verification. Reusing a
workspace target across extracted archives can reuse artifacts based on
restored source timestamps. CI builds the archive in its separate wheel target;
installed-wheel guards verify the shipped component behavior.

Install the resulting wheel into an isolated server environment using
`uv pip install --python <isolated-python> <wheel-path>`, then set
`AGENTSDOCK_RUST_JOURNAL_SCAN=1` for that process. The same opt-in controls
journal parsing, receipt hashing and unread projection. Do not install into a
running user's server as a test. The Linux wheel built on this development
host requires glibc 2.34; it does not establish support for older Linux hosts.
The CI workflow builds and tests on Ubuntu and macOS, but a workflow definition
is not evidence that both jobs have passed. Root LICENSE/NOTICE are copied
into the native package and checked for equality in CI.
Pinned dependency license texts are bundled as `THIRD_PARTY_NOTICES.txt`; the
exporter `server/scripts/export_native_licenses.py --check` verifies that
artifact after `cargo fetch --locked` has made pinned sources available.

## Local verification

Build outside the source tree to avoid mixing native artifacts with signed
server package inputs:

```sh
cargo test --manifest-path server/rust/Cargo.toml --target-dir /tmp/agentsdock-rust-target
cargo clippy --manifest-path server/rust/Cargo.toml --target-dir /tmp/agentsdock-rust-target --all-targets -- -D warnings
cargo build --manifest-path server/rust/Cargo.toml --target-dir /tmp/agentsdock-rust-target --release
mkdir -p /tmp/agentsdock-native-py
cp /tmp/agentsdock-rust-target/release/lib_agentsdock_journal_scan.so /tmp/agentsdock-native-py/_agentsdock_journal_scan.so
PYTHONPATH=/tmp/agentsdock-native-py:server AGENTSDOCK_RUST_JOURNAL_SCAN=1 server/.venv/bin/python -m unittest server.tests.test_transcript_reader server.tests.test_rust_transcript_reader server.tests.test_large_transcript_import server.tests.test_local_sessions_import
```

The copy command above is for Linux. On macOS, use the `.dylib` build output
and Python's `.so` extension suffix. The extension uses Python's stable ABI
from 3.10; signed macOS/Linux wheels and installer inclusion still require
separate build and upgrade validation.

`AGENTSDOCK_RUST_JOURNAL_SCAN=1` deliberately raises an import error if the
extension is missing. There is no silent fallback after an explicit opt-in.
Without that variable, the server continues to use the Python scanner. This
native slice has not been included in a signed server package. An isolated
offscreen Linux app imported and resumed a disposable Codex transcript through
the real authenticated server transport; a live provider request and supported
old-install upgrade remain untested.

The native parser uses a 1,024-level stack safety ceiling even if an internal
caller requests a larger depth override. The normal reader limit is 96.
Removing this ceiling requires an iterative parser and differential tests.

The crate is new AgentsDock code under the repository's Apache-2.0 license.
Keep third-party notices and lockfile checks in the eventual release package.

## Independent native process

Build the source-only executable with:

```sh
cargo build --manifest-path server/rust/Cargo.toml --locked --release -p agentsdock-server
```

Run only against disposable state during migration. `agentsd serve` requires
an explicit `--state-dir` (or `AGENTSDOCK_STATE_DIR`) and a nonempty native
ASCII header secret in `AGENTSDOCK_AGENT_TOKEN`; never put credentials in CLI
arguments. Bind defaults to loopback and port 0. The listening event gives the
chosen address without exposing the token. HTTP status lives at
`/internal/native/v1/status`, accepts exactly one native token header and
rejects browser ambient authority, alternate credentials and URL tokens.
A changed state-owner lock returns 503. SIGINT/SIGTERM stop accepting and drain
requests with a ten-second upper bound, retaining ownership until exit.

`api` owns transport/authentication composition; `agentsd` owns configuration,
listener and lifecycle wiring; feature application logic remains in feature
crates. The independent process does not proxy to the Python main service.
Session APIs, full persistence ownership, provider execution and the rest of
the migration remain pending; this executable is not an accepted replacement for the installed
server. Real desktop acceptance awaits actual feature cutovers.

The source distribution uses Maturin's Git generator, scoped to this Rust
project directory, to preserve all tracked workspace members and the shared
lockfile. Add new source files to Git before verifying the source archive.
The extension wheel still contains the compatibility module, not an installed
`agentsd` executable. Neither artifact changes an installed service.

## Passive mailbox SQLite feature

`mailbox` ports the complete passive `chat_mailbox.py` operation set into
native SQLite ownership. Its domain projection/validation lives in `model`,
with separate schema/SQLite row adapters, message/listing/outbox operations,
read snapshots/receipt retries, and wake reservation/admission/recovery.
`Mailbox::new` borrows a connection: its caller owns the pair authorization
lock and `BEGIN IMMEDIATE` transaction. Methods never open another connection,
commit, launch providers or infer permission from message bodies. The existing
envelope table remains the immutable source of routing/admission authority.
The additive schema and original read/membership tables stay compatible.

A test-only independent `contract_driver` executes both fixture SQL and mailbox
operations on one Rust connection. The maintained Python contract suite runs
unchanged against that driver, including restart/replay, revocation, bounded
Unicode/control-character responses and wake admission. Extra process tests
cover competing read/cancel writers, killed uncommitted readers and write
failure rollback. This is not a production Python bridge or a public SQL API.
The `cross_chat` opt-in composes this feature into native envelope/SQL
transaction ownership in the existing host. Independent listener/API and
provider/permission cutovers remain pending; the original Python default
path is retained until full acceptance. No full client API readiness is claimed.

Identifier printability is pinned to Unicode 15.0, matching the tested Python
3.12 baseline. Other host Unicode versions need compatibility checks before
cutover. Malformed persisted wake cutoffs fail closed rather than resetting
execution guards. Bundled SQLite provides native JSON support; data and
upgrade compatibility across supported installed SQLite versions still need
full migration acceptance. The same-contract component benchmark lives in
`benchmarks/mailbox_sqlite`; its mixed results do not justify whole-app speed
claims.

## Native cross-chat transaction ownership

`AGENTSDOCK_RUST_CROSS_CHAT=1` opts the existing server into the complete
`CrossChatStore` public async operation set implemented by `cross_chat`.
Envelope admission, exchange requests/responses, reciprocal settlement, queue
CAS, cancellation/terminal lifecycle metadata and all passive mailbox calls
execute on Rust-owned SQLite connections/transactions. Schema migrations are
additive; explicit delegation markers are never backfilled from old source
text. The envelope and mailbox registration commit together. Expiry outcomes
which must persist before a public 410 are distinguished from rollback errors.

The adapter in `native_cross_chat.py` binds the existing signatures, transports
JSON/errors and retains the host's worker/cancellation ownership. Selected
operations call no Python SQL or policy callback from Rust. Missing native
operations fail startup after explicit opt-in. A native store rejects its old
Python connection entry point: separate SQLite library copies in one process
must not share database locking state. Cross-process contenders use SQLite's
actual OS writer fence. Read-only legacy inspection/replay tests close their
connections before returning ownership to Rust.

The source distribution builds the native bridge with bundled SQLite. The
installed wheel passed the maintained handoff/route suites and native ownership
checks. An isolated source-built offscreen desktop exercised inbox expansion,
unread preservation and deletion over real authenticated HTTP; source server
restart retained deletion. Seeded mail and suppressed provider wakes isolate
this storage/UI journey from live provider execution. The desktop and HTTP
handlers still run in their existing languages; provider admission, route
permission storage and event publication remain in the Python host. This does
not make the diagnostic-only `agentsd` listener a complete client API server.
The original Python implementation remains available by restarting without the
opt-in. Signed installer inclusion, whole-service performance and live
Codex/Claude parity remain pending.

Reproduce the isolated desktop journey after building `electron`:

```sh
server/.venv/bin/python server/tests/manual_native_cross_chat_app.py --native-pythonpath /path/to/native/extension-directory
```

The harness creates its own app/home/server state, suppresses provider wakes,
uses mouse/keyboard events in the native offscreen app, checks actual inbox
HTTP traffic and client reconnection after server restart, then stops only its
owned process groups. It prints the temporary evidence directory. It never
launches an installed app or takes over an existing service. The seed helper
refuses an unmarked/non-disposable state directory.

## Session domain migration

`AGENTSDOCK_RUST_SESSIONS=1` opts into native public-session projection,
ordering/reordering, unread/read cursors, backend ownership fences and automatic
title adoption rules. Separate modules own scalar compatibility, identity,
ordering, titles and projection. The bridge transfers selected existing Python
values by reference and applies native mutation patches to existing records.
The native borrowed wire serializer is available for future HTTP handlers;
the independent listener does not yet serve session routes.

Provider observations, session load/create/update/delete, the registry, async
locks, coalesced saves, SDK execution and publication remain in the Python host.
This is a partial domain migration, not a completed SessionStore replacement.
Unicode case folding matches the tested Python 3.12 / Unicode 15 baseline.
Other runtime Unicode versions, malformed/nonfinite ordering metadata and
configured integer digit limits require further compatibility acceptance before
registry cutover. The switch defaults off; explicit opt-in never falls back.

A strict syntax-directed JSON codec preserves literal Serde private sentinel
keys as objects while retaining arbitrary-size number tokens. Both metadata
and cross-chat bridge entry points use it; callers must not deserialize
untrusted generic values through Serde's arbitrary-precision private protocol.

The isolated source-built desktop exercised manual unread, opening a chat to
clear unread, actual drag reorder and state retained after server restart,
with native session rules and native cross-chat SQL enabled. No provider turn
ran. Reproduce with the existing harness and `--session-model`. Native-provider
parity, signed upgrade/rollback and complete Rust HTTP acceptance remain open.

The same-contract projection benchmark in `benchmarks/session_model` measured
the mixed Python/Rust bridge slower than the Python baseline. Keep it opt-in;
these measurements cannot establish standalone Rust service performance.

## Native session registry and snapshot worker

The independent process now opens `sessions.json` into a Rust-owned registry
and joins its writer at shutdown. `sessions/registry` separates command
admission, disk publication, the asynchronous worker and its public facade.
The 256-entry admission channel and bounded covering-write waiters apply
backpressure. Deferred changes share a debounce window with a maximum latency;
flush and durable waiters receive their covering write result. Once admitted,
caller cancellation cannot cancel or reorder the filesystem operation.

Immutable map snapshots and per-record `Arc` values keep reads available during
I/O and retain unrelated large payloads across mutations. Insertion order is
preserved on load, duplicate-key replacement, removal, insertion and publication,
including the stable tie behavior of old order repair. Arbitrary-size integer
cursors and unknown fields are preserved. Syntax-directed ordered root decoding
does not change generic protocol map ordering. Execution ownership is checked
before command admission and immediately before atomic publication. The store
uses the resolved root bound to its process fence, so retargeting a configured
root alias cannot redirect writes.

`/internal/native/v1/session-registry` exposes authenticated migration statistics
only, using the existing strict operational realm. It never returns records or
credentials. The existing status and listener still say `client_api_ready:false`.
Invalid/truncated/nonobject or dangling-link registries fail startup without
rewriting the source. Native decoding remains strict JSON with a 128-level
ceiling; legacy nonfinite values, isolated surrogates and different resource
limits need additional compatibility work before registry cutover.

The native registry runs selected domain commands against prepared records;
`InsertPrepared` and `RemoveRecord` are internal primitives. They do not replace
creation authorization/provider binding or delete-time pair retirement and
owned-file cleanup. Failed nontransactional saves retain admitted memory state
for an explicit retry and report the failure, matching legacy save behavior.
Application transactions still need their corresponding rollback/journal work.
Provider startup recovery, migration normalization, full create/update/delete,
HTTP/WebSocket handlers and the Python-host registry have not cut over. No
actual desktop workflow uses this new independent registry yet; real-app
acceptance for that boundary remains pending.

The test-only `registry_driver` refuses unmarked state and runs without Python
on PATH. Its contract tests compare complete state and real files with the
maintained Python `SessionStore` over 70 operations, then restart the native
registry. Unit/process checks cover coalescing, max latency, immutable reads,
cancelled waiters, write failure/retry, CAS, malformed state and identity changes.
The component benchmark in `benchmarks/session_registry` compares identical
snapshots and write counts, excluding startup, RPC, HTTP and SDK execution.

The registry's default debounce/max-latency values match the legacy 0.25/2.0
seconds. `agentsd` reads the current save-timer settings with legacy environment
aliases and clamps the maximum window to the debounce value; invalid native
timers fail startup rather than crashing a writer.

For a reproducible app-generated snapshot handoff, run the offscreen harness
with `--session-model --native-registry-binary /path/to/agentsd`. It exercises the
existing app transport, then loads a disposable copy of its produced snapshot
in the interpreter-free process and checks authentication/counts and unchanged
bytes. This validates format handoff, not UI use of native session APIs.

## Native session retirement and owned files

`sessions/deletion/routes` owns the fail-closed persisted route projection,
including ordering, deduplication, paired identities and allowed actions.
`deletion/pairs` retires only exact surviving reciprocal members, records revoked
route identities and appends bounded deletion audits. The independent registry
requires both a durable transaction and an observed revision for deletion. It
derives route authority from current records and checks historical-audit
observations against stored data before publishing row removal and peer changes.
Raw record removal remains a low-level primitive, not application deletion.

`deletion/files` owns Unix descriptor-relative cleanup below explicit
application-owned roots. It never follows child directory or metadata symlinks;
special metadata files cannot block reads. Entry identity is checked between
ownership observation and removal, and before unlinking a traversed directory.
Only files with explicit matching metadata ownership and the named session/code
diff trees are removed. Other chats, provider history and working directories
are excluded. Unsafe roots and malformed metadata fail closed or retain files;
Unix root modes/identity, decoder and depth policies still need acceptance
against supported old installations. Removal errors are reported;
uninterpretable metadata is retained.
Unsupported cleanup platforms do not advertise the required operations, so an
explicit session opt-in fails startup before any session mutation can commit.

The session opt-in installs these rules and native file operations through
`native_session_deletion.py`. The maintained host retains historical audit-date
normalization, lifecycle/provider/approval quiescence, cross-chat terminalization,
secure-peer fences, jobs/tunnels, save/rollback joins and sequence-cache cleanup.
There is still no standalone public native deletion endpoint or complete
provider/job/terminal cleanup coordinator. The native registry's file-effect
outbox below is not armed by the maintained host's legacy delete method.
Full service readiness stays false.

An isolated offscreen desktop exercised failed-delete-save preservation, retry,
exact paired-route retirement, owned files/tree removal, unrelated resource and
external symlink-target preservation, repeated delete and restart. Provider chats
were idle; no live provider stop/output parity is accepted by this journey.

## Durable native retired-file outbox

Native registry deletion journals now carry version-2 committed file effects.
The durable decision precedes outbox publication, and its recovery record cannot
retire until those tickets are durably queued. Prepared work restores the old
registry without queuing cleanup. Version-1 transaction recovery remains
supported. Queue tickets contain only identity/generation fingerprints; private
session payload stays in the temporary undo journal, not the cleanup queue.

`deletion/outbox` persists and replays only explicitly owned files and local
session/code-diff trees. Directory removal is synchronized before acknowledgement.
Failed effects keep their tickets; identities remain reserved until the durable
acknowledgement is settled. An ambiguous queue unlink keeps the cache reservation
until absence is synchronized. Immutable readers remain available while an
exclusive admitted cleanup barrier completes despite caller cancellation.

`agentsd` replays pending file effects before listening. Its private registry
status reports `pending_cleanup`, and exact-native-authority POST
`/internal/native/v1/session-cleanup/retry` performs explicit, idempotent retry.
Neither endpoint exposes session identities or payload. No periodic retry/polling
loop is added. A reappeared identity, unsafe queue or corrupt decision fails
closed with original files preserved. Diagnostics still report
`client_api_ready:false`; this is not the legacy public deletion API.

The maintained source guard rejects unresolved journals and cleanup queues even
without an extension, and synchronizes ambiguous absent markers at startup.
Supported old signed installations without this guard still need the separately
accepted upgrade/rollback bridge. Real child processes are killed after prepare,
snapshot, commit, queue and journal retirement; recovery cleans only committed
deletions. An isolated offscreen desktop first rejects source startup with a
pending committed file effect (native sessions off/on), replays it in the native
daemon, then connects through its maintained API and repeats session workflows.
This validates recovery handoff, not native public-API or live-provider cutover.

## Native session startup normalization

`sessions/recovery/staging` owns abandoned import/fork classification, proposed
provider-cleanup references and the durable-reference deletion barrier.
Imports discard only local staging; their source provider identity never
enters the fork-retirement ledger. A proposed write is not a durable receipt.
`recovery/normalize` separately owns permission/default recovery, bounded Cursor
resume identities, effort aliases, process-owned approval/status reset and
pausing cached Codex goals without losing their objective or unknown payload.
Typed scalar/presence observations and conditional assignments preserve the
compatibility host's coercion, equality and object-reference semantics.

`native_session_recovery.py`, enabled by the session opt-in, retains file
loading/deletion, actual cleanup-ledger writes, provider/notification/grant
reconciliation, source objects, indexes and save lifecycle. It applies the
native plan on either side of route reconciliation, preserving pending
reciprocal stages and durable-save requirements. Runtime source inventories
include it. The interpreter-free registry also accepts a transaction-only
restart-projection command, tested across a real process and reopen.
Diagnostics still load raw records; this is not an automatic full native
startup pipeline or a public application API.

An isolated offscreen desktop opened/switched Codex/Claude chats seeded with
synthetic stale process state: action badges cleared, a cached goal paused and
survived navigation/restart, and a staged local import disappeared while its
provider source bytes stayed unchanged. This does not exercise live SDK output,
provider retirement, signed upgrades or native HTTP cutover. Full grant/file/
provider recovery and the rest of server migration remain pending.

## Native session creation and settings transitions

`sessions/creation` separates runtime-source inheritance, provider identity/
creation-only title recognition and initial record projection. Its inputs are
validated request data and explicit provider/workspace/default observations.
New and forked records always begin with empty cross-chat route authority;
staged forks and history imports retain their distinct recovery markers.
The native registry's `Create` command requires a staged durable transaction
and assigns section order against the live committed registry. This command
does not imply an atomic event append, provider import, file creation or cleanup.

`native_session_creation.py` installs these rules with the existing session
opt-in. The host still owns provider/workspace checks, SDK title observation,
directory lifecycle, the admission lock, event append and cancellation-aware
rollback. Agent creation metadata stays outside the JSON adapter. All session
adapters are included in server-only source package inventories; the optional
extension must still be installed separately, and stale bridges fail startup.
This is not a signed native server package or independent public create API.
An isolated source-built offscreen desktop exercised a failed creation save,
cleanup/retry, repeated creation/rename, creation events and restart persistence.
The application used its maintained HTTP host, with Rust creation rules enabled.
No live provider turn or whole-service efficiency gain is claimed.

`update` owns the post-preflight SessionStore settings transition rules, using a
separate `policy` module for permission vocabularies, profile/prompt bounds and
subagent validation. The plan separates pre-event backend effects from settings,
reports backend/title effects and specifies runtime/authorization restoration
requirements. It handles parked backend identities, active versus desired
custom Codex runtime, OpenCode permission-triggered identity rotation, inherited
effort reset, manual title ownership and sidebar section placement.

The existing `AGENTSDOCK_RUST_SESSIONS=1` adapter installs the native update path.
`native_session_updates.py` retains provider/catalog/cwd observations, the host
admission lock, event publication and awaited save/rollback coordination. It
preserves original session objects and unknown/private values. Native operation
coverage and the public request schema's permission vocabularies are checked
before installation; an explicit opt-in with a stale bridge fails startup.
Native planning validates all settings before returning effects. Invalid raw
internal patches therefore leave no partial settings effect; supported HTTP
requests already undergo the existing request schema validation.

This does not add an independent native update endpoint. A privileged plan must
not be passed to generic nontransactional registry patch admission without its
restoration contract. Native transaction coordination, creation/deletion effects,
provider runtime ownership and public HTTP/WS cutover remain migration work.
The Python default is still retained; no runtime performance gain follows from
moving rules across this compatibility bridge.

An isolated offscreen desktop exercised repeated rename, pin/unpin,
archive/unarchive, all scheduled-jobs access modes and restart retention over
real authenticated HTTP. Replacing only its disposable snapshot path with a
directory caused a genuine write failure during blocked-to-full expansion;
the API returned 500, the public session and UI retained blocked access, and
restoring the path allowed a successful retry. No scheduled/provider turn ran.
Reproduce with `manual_native_cross_chat_app.py --session-model --settings-update`
and the required `--native-pythonpath` for the tested extension. Custom endpoint
and live-provider content parity still need their own acceptance.

## Staged registry transactions and recovery decisions

`Registry::transact` admits a staged command or multi-record batch after earlier
coalesced writes drain. Readers retain the preceding map until a durable commit
decision; cancelled callers cannot cancel accepted work. Sensitive patches and
settings commands require this path. The bounded actor defers later mutations
behind its transaction barrier while continuing to service reads. A same-process
claim also prevents two registries sharing one process fence from racing.

`journal` owns the private `admin/session-transaction.json` decision record;
`disk` owns fenced publication and recovery-file permissions. Prepared intents
hold original root order, undo rows only for changed records and SHA-256 snapshot
fingerprints. Recovery aborts prepared work and preserves committed decisions.
External snapshot conflicts, unsafe markers and corrupt records fail closed
without replacing the source. A failed decision write has an explicitly
uncertain outcome: authority reads/writes are quarantined until recovery resolves
it. Successful commits whose intent cleanup failed retain their committed state
and require cleanup before another write. Directory-sync completion retires the
intent even when its unlink was already observed in memory.

The maintained Python host refuses startup and snapshot writes while an intent
exists, including dangling markers and inspection failures. Its small guard is
included in the server-only runtime inventories and compile/import checks.
Historical accepted installer hashes remain unchanged. Supported older signed
installations lack this new guard; their upgrade/rollback bridge still needs
validation before any native production cutover. These source checks are not
signed-package acceptance. No release or deployment was performed.

Tests kill real interpreter-free child processes after prepare, snapshot
publication, commit decision and cleanup, then reacquire the actual process
fences and recover. Additional cases exercise rollback failure, ambiguous
outcomes, immutable reads, cancelled waiters, bounded admission, multi-record
atomicity, root order, special files, stale revisions and write retry. The
fixture-tools Cargo feature is test-only and absent from default builds.

The offscreen app harness can first leave a real prepared permission transaction
using `--registry-recovery-fixture /path/to/registry_recovery_fixture` together
with `--native-registry-binary /path/to/agentsd`. It proves maintained legacy
startup refuses that state, native startup restores blocked authority, and the
actual app connects afterward and completes its settings/restart workflow.
This is cross-runtime recovery acceptance; independent native session HTTP/WS
handlers, provider admission/publication, full create/delete cleanup and their
own app cutover are still pending. Native status retains `client_api_ready:false`.
Durable transactions add journal I/O; compare the same durability and rollback
contract before drawing performance conclusions.

## Supervised native Codex transport

`crates/providers` adds interpreter-free Codex app-server stdio infrastructure.
Its configuration, admission, request handles, ordered I/O, notification state,
wire codec and owned Unix process lifecycle are separate modules. The crate's
[contract and remaining integration boundaries](crates/providers/README.md)
describe delivery evidence, explicit approvals and process-group cleanup.

This does not replace the supported Python Codex manager or turn runner. The
isolated native CLI check creates and unsubscribes ephemeral threads without
credentials/model turns; it is not desktop/live-provider output acceptance.
The config/read timing comparison has not established a native speed advantage.
Native API readiness and the complete migration remain pending.

The native `codex/runtime` now separates protocol/metadata ownership, thread
operations, turn admission/streams, steer/interrupt, subagent continuation,
goals and unsubscribe. It observes notifications before dispatch and preserves
current/initial IDs, cancelled provisional owners, response watermarks and
successor-safe retirement. Verified shell-environment exclusion merging is
native, while connection and permission selection remain application ports.
Typed real-peer differentials and an isolated native paused-goal restart check
cover this component. Fork operations now have bounded per-source admission,
cancel/adoption receipts, late observation and joined cleanup in separate
modules. Failed retirement references remain generation-local/in-memory; their
durable application handoff still needs native provider bindings and recovery.
A real native CLI with a loopback model stub exercised materialized history,
fork/cancel, restart retention and child-only deletion with unchanged parent
bytes. This is not a live-model or desktop parity acceptance. Remaining provider
helpers, application events/API integration, busy/subagent overlap and signed
upgrade acceptance remain pending.

Native Codex fork persistence lives in `providers/codex/persistence`, separate
from SDK transport and session storage. An optional runtime port verifies exact
provider scope and writes binding plus the legacy orphan ledger before offering
a child receipt. Its journal rolls forward after crashes; conflicts preserve
files and deny destructive cleanup. `agentsd` completes metadata recovery before
listening, while the maintained Python source rejects unresolved native provider
transactions. The `execution` application layer now verifies a committed
non-staged session and exact scope before acknowledging a fork handoff. Registry committed effects
fsync their baseline and queue mutations through the external effect while reads
remain available; admitted work survives caller cancellation. Native startup
reconciles captured references against active/parked owned sessions. An explicit
separate recovery SDK generation can retire unowned startup forks under a bound
scope. Its lazy resolver now selects the original credential revision or verified
legacy endpoint binding from the existing private store. Native retention,
save/reset and private two-phase crash recovery now live in the credentials
adapter. Application session pinning/live reconfiguration, complete fork
policy/goal admission, public APIs and
client/provider cutover remain pending. See the
execution/provider READMEs for the remaining gates.
