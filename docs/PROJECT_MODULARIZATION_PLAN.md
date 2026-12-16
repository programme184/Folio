# v1.0.0-dev modularization and Python-to-Rust migration plan

Status: migration in progress. The target is a Rust-owned AgentsServer:
HTTP/WebSocket API, application logic, persistence, scheduling, workspace,
security and Team Hub. Python remains temporarily where a provider integration
has no verified Rust replacement, with an explicit removal gate. Electron and
the website remain in their current languages. No public app/server version
or deployed server has changed. Mobile needs a separate task. Native modules
are opt-in, with isolated app checks for their specific paths; packaged
upgrades and full provider parity remain pending.

## Current implementation checkpoint

The standalone Unix listener now serves authenticated local working-directory
completion for the New Chat picker. Its bounded shallow scan was compared
with the maintained host for relative and home paths, Unicode prefixes,
hidden entries, directory symlinks and missing parents. Remote-host lookup,
workspace mutations and desktop picker acceptance remain open.

Native session detail now applies sequence windows, visible and compact
filters, and semantic page counts and cursors to verified application journals.
Provider-backed history still needs native source proof and semantic grouping.
The next chat cutover remains the public Codex send path, with queue ownership,
active-run recovery and runtime-bound event delivery behind the readiness gate.

The first public send slice now runs at `POST /api/sessions/{id}/turns`
with `AGENTSDOCK_NATIVE_PLAIN_CODEX_SEND=1` and an explicitly configured
native Codex manager. It admits ordinary text for newly created read-only
Codex chats with approvals and jobs blocked. Authentication, durable
acceptance, deduplicated retries, busy rejection and continuation on the
same native thread were exercised with real HTTP and Codex. The next public
chat prerequisite is runtime-bound REST/WebSocket event and session facts,
followed by Stop/queue and unsupported request features. The Electron
readiness gate remains closed.

Opt-in native Codex runs now publish fsynced application events to the
authenticated session WebSocket. Reconnect reads a bounded pinned journal
prefix at the last committed sequence, subscribes before reading, and
suppresses duplicates by sequence. Large live frames request a reconnect
instead of truncating durable provider output. Runtime list and detail now
project the opted-in Codex sessions, and semantic REST pages keep each
supported turn together. Public Stop targets only the exact locally owned
run, including Stop before dispatch. Native text queueing is now durable in
the application journal. A pending item is consumed only by its matching
committed turn start. Authenticated HTTP verifies automatic FIFO promotion,
edits, reordering, cancellation and Stop/pause retention across restart.
The loopback-only native desktop preview now connects to Electron for the
supported Codex text workflow. An isolated desktop exercised repeat sends,
busy Run Now, read-cursor persistence and switching chats. Run Now stops the
current turn before launching the selected item. Native in-turn steering,
live-model parity and the full desktop contract remain open. The default
listener retains its readiness gate.

The remaining Python responsibilities span provider-bound session import and
deletion, cross-chat permissions and mailbox wake integration, non-Codex
execution and the Claude SDK bridge, workspace/Git/files/terminals, jobs and
cron, Team Hub and sharing, and the supported installer/update lifecycle.
Native stores and opt-in bridges do not by themselves move those public
workflows to the independent listener. Keep the signed Python compatibility
path until the isolated upgrade and rollback checks pass.

Native public session application work now covers unbound default-connection
chats for all five backends, ordinary settings, backend-switch events, read/
unread and sidebar ordering. Creation/backend-switch journals use a recoverable
private application intent joined to the durable registry decision; real killed
processes exercise abort/commit recovery. The maintained host refuses unresolved
event intents. Native event WebSockets provide authenticated bounded catch-up,
live application events, reconnect ordering, privacy filtering and opt-in
heartbeats without history polling. Five-backend projections are compared to
the maintained host. A disposable real Electron connection shows the native
503 readiness rejection, so successful UI/provider acceptance is not established.
Custom Codex admin checks/save/reset/discovery, placeholder creation and actual
saved/pending/disconnected projections are now wired to native application
services. Actual isolated Codex CLI checks run through HTTP with deterministic
model peers; accepted work and cleanup survive caller loss. Other-provider custom
connections, native imports, task execution/full
provider event projection, deletion/resource retirement, desktop bootstrap and
deployment/upgrade acceptance remain required. The overall goal stays active.

The native Codex source execution port now joins durable send receipt evidence
to a manager-owned turn: it commits started acceptance before native input,
returns that acceptance independently of model completion, and writes ordered
terminal events only from actual native completion. Real process tests cover
SIGKILL after dispatch but before receipt completion without replaying input.
Actual isolated CLI/model-peer checks cover this composition and cached receipt
reuse after restart. Public request/queue assembly, active-run reconciliation,
runtime-bound event/source projections and desktop/live-provider acceptance are
still required; these source ports do not open the readiness gate.

Native admission now fences successors when the pinned journal contains a
receipt-backed Codex run without a matching native terminal. A real killed
process verifies that the original receipt is still recoverable and a new
request does not start an SDK. Actual provider-state reconciliation and
publication of recovered output remain required.

An explicit native recovery operation queries bounded Codex history on the
registered thread. When the newest turn is an exact match for a completed
plain-text run and its existing journal agrees, it publishes any missing final
answer and the normal terminal. The isolated real Codex CLI test covers a
missing terminal, a missing answer, conflicting text and repeat recovery.
Other output shapes and automatic recovery in the public application remain open.

Standalone `agentsd` now exposes explicit plain-text recovery through its
native-only operational realm. The real HTTP journey uses the exact native
token header, rejects browser and alternate credential forms, and verifies a
successor can run after recovery. The public send and desktop contracts stay
gated.

Completed-run recovery now also compares the existing journal against the
ordered native reasoning-and-answer projection, then appends only the missing
suffix. Existing live anchors survive without inventing anchors for recovered
rows. Real Codex checks cover summary recovery and refusal of reordered
history. A single completed terminal command with a persisted result now
also recovers through the same exact-prefix comparison without running the
command again. Explicit native recovery also handles proven interruptions
with completed reasoning, retained partial reasoning, or both. It appends
only a missing ordered suffix and rejects gaps preceding existing partial
output. Actual Codex tests verify retention and rejection of conflicting
identities and anchors. Other tool kinds, interleaved commands and
interrupted turns with completed tool or answer items remain open.

The independent `agentsd` executable now binds authenticated native HTTP without
embedding or spawning Python. `api` owns transport and the native operational
realm, `agentsd` owns configuration/startup/shutdown, and `lifecycle` owns both
legacy-compatible process fences. Its status explicitly reports
`client_api_ready: false`; legacy client routes and provider execution
have not cut over. Selected native SQLite features still run within the
existing host, as described below. The Python service remains the supported entry point.

Native status and dual-fence interoperability are tested across real processes,
including denial/restart and lock identity changes. These checks do not satisfy
full app/provider acceptance. Continue with feature application services and
SQLite/API cutovers, preserving this readiness gate until the complete client
contract is implemented. Keep the overall migration active.

The passive mailbox SQLite operation set is now implemented in a separate
Rust feature crate, including durable read snapshots, cancellation, outbox and
wake reservation/admission/recovery. The original 19 contract tests execute
against its real native connection; process tests additionally cover writer
competition, killed transactions and failed writes. The default Python path
is retained; the native envelope/mailbox composition below is opt-in. Current
route permission ownership and live-provider acceptance remain to migrate.
Component benchmarks compare identical receipts and show mixed
latency/memory results; no whole-server performance claim is accepted.

The complete public `CrossChatStore` operation set is now implemented in Rust
behind `AGENTSDOCK_RUST_CROSS_CHAT=1`, including envelope/exchange writes,
reciprocal effects, cancellation, recovery projections and shared mailbox
transactions. The Python facade supplies async transport/clock context, not
SQL execution. Explicit opt-in checks completeness and blocks old connection
reentry. Maintained handoff/route suites, native ownership/failure checks and
an isolated real desktop inbox workflow validate this slice. The independent
Rust listener still lacks the complete API; provider/permission/event services
and the rest of persistence remain to migrate. This checkpoint does not close
the full acceptance gates or mark the overall goal complete.

Native session domain rules now live in a separate `sessions` crate: public
projection, ordering/reorder, unread/read, backend fences and auto-title adoption.
An opt-in adapter preserves host record identities and mutation/save semantics.
A borrowed native wire serializer prepares the independent HTTP boundary.
The supported host still owns complete load/create/update/delete application
effects, provider observations and session routes. The independent registry
and selected native domain transitions are described below.
The isolated desktop has exercised unread/read and drag reorder over real HTTP,
including restart persistence. The mixed projection bridge benchmark is slower
than Python, so this slice remains default-off; standalone Rust performance is
not established. Unicode-version, malformed ordering and integer-limit
compatibility remain explicit gates before complete registry cutover.

The independent process now owns a native session registry and snapshot writer.
Command, disk, worker and facade modules preserve ordered legacy snapshots,
unknown fields and unbounded cursors, with bounded admission, coalesced writes,
immutable read snapshots, explicit commit errors/retry and process fences.
Startup refuses unreadable state without replacing it. The diagnostic endpoint
reports counts only and retains `client_api_ready:false`. Cross-process tests
compare real registry mutations/files with Python, including restart and failures.
This is implemented persistence ownership inside `agentsd`, not a completed
legacy-host cutover. Complete creation/update/delete application transactions, grant retirement,
owned-file cleanup, startup normalization/provider recovery and public HTTP/WS
remain next. Strict JSON depth/nonfinite/surrogate policy also needs compatibility
acceptance. No desktop acceptance of the independent registry is claimed.

Native session update rules now live in `sessions/update` and `sessions/policy`,
including permissions, backend/provider identities, custom runtime staging,
manual title ownership and section moves. The legacy-host opt-in installs a
thin provider/event/save coordinator in `native_session_updates.py`; original
host records remain stable. Startup checks native operations and permission
vocabulary against the request contract. Differential and maintained provider
configuration tests cover transitions and rollback. A real isolated desktop
exercised settings, permissions, a failed expansion with no retained authority,
retry and restart. Independent native application effect coordination and HTTP/WS
update handlers have not cut over; creation/deletion and provider ownership
remain part of the full goal. The mixed bridge remains default-off.

Native registry transactions now stage complete commands/batches, isolate
uncommitted authority, serialize persistence and preserve immutable readers.
A private durable decision journal records root order, changed-row undo and
snapshot fingerprints; restart aborts prepared work and keeps committed work.
Ambiguous outcomes quarantine authority until recovery; conflicts preserve data.
The maintained Python startup/write guard prevents consuming unfinished native
intents and is present in server-only runtime inventories. Historical signed
installer pins remain unchanged; the bridge for supported old installations
still needs acceptance. Real child-process kills at four durable boundaries
and an isolated app recovery handoff validate this component. Native public
session API/provider services and complete create/delete side effects are still
pending; the full goal remains active and native readiness remains false.

Startup staging and record-reset decisions now live in separate native recovery
modules. The host opt-in preserves the durable fork-cleanup reference barrier,
local-only abandoned imports, Cursor identity bounds, permission/effort recovery,
stale process-status reset and pausing cached Codex goals. File loading/deletion,
actual cleanup receipts, grant/notification reconciliation and index/save
lifecycle remain explicit host ports. A transaction-only registry projection is
also tested in an interpreter-free process. An isolated real desktop exercised
synthetic Codex/Claude stale state, local-import cleanup/source preservation,
navigation and restart. This does not accept real provider content parity or
complete native startup/public API ownership. Continue with application-owned
grant/file/provider effects and public API cutover; overall readiness stays false.

Creation rules now live in separate native runtime-source, identity/title and
record-projection modules. The native registry admits creation only as a staged
transaction and assigns order from its live committed state. The opt-in host
uses the same rules while retaining provider observations, file/event effects
and joined failure cleanup. Differential creation/fork/import checks and an
isolated real desktop failure/retry/repeated-create/restart journey validate
that slice. Atomic native application effects, public HTTP/WS creation,
provider imports and full deletion/startup lifecycle remain pending. Optional
host adapters are now part of source runtime inventories; this does not accept
the signed upgrade bridge or change the supported entry point/readiness gate.

Native retirement now includes persisted route projection, exact reciprocal pair
revocation and descriptor-relative owned-file/local-tree cleanup in separate
modules. The independent registry derives authority from its current records,
requires an observed revision and commits row removal plus peer changes as one
durable transaction. Historical audit normalization remains a checked policy
observation. The host opt-in preserves existing provider/task/lifecycle fences
and save/rollback joins. An isolated desktop covers failed save, retry, paired
authority, owned cleanup, unrelated/symlink-target preservation and restart.
The full native application deletion coordinator and non-file cleanup effects,
busy/live-provider acceptance and public endpoint remain pending. Native cleanup
root/decoder/depth compatibility also remains an old-install acceptance gate.

Native registry deletion now durably queues owned-file effects through its
version-2 decision journal. Prepared work never queues cleanup; committed work
cannot retire its journal until tickets persist. File/directory effects sync
before acknowledgement, failed tickets reserve identities across restart, and
explicit cleanup barriers survive caller cancellation without blocking readers.
Native startup replays tickets and exposes counts plus authenticated operational
retry. Maintained source refuses pending effects even without a native wheel.
Real child-process kills and an actual isolated desktop recovery handoff validate
this path. The legacy host delete method still does not arm this native queue;
full provider/job/terminal coordination, native public API and supported signed
upgrade/rollback remain open gates. Overall migration stays active/readiness false.

Native Codex stdio infrastructure now lives in `providers`, split into explicit
configuration, client admission, request/subscription handles, ordered I/O,
state/dispatch, bounded wire codec and Unix process supervision. Each instance
owns one generation; it never replays ambiguous requests or silently replaces
its process. Real child-process tests cover cancellation, bounded queues,
concurrency, approvals, stream failure and descendant cleanup. An isolated
Codex 0.177.1 process accepted initialization, ephemeral thread creation and
unsubscribe; exact configuration receipts match the maintained Python client.
The small alternating config/read comparison did not establish a speedup.

A native one-generation runtime now adds thread/load/name metadata, verified
shell-environment exclusion merging, provisional and retained turn ownership,
guarded steer/interrupt, subagent continuation, unsubscribe fences and persisted
native goal operations in separate modules. Synchronous receive-order domain
observation precedes stream dispatch; response watermarks, cancelled starts and
initial/current identities survive early completion and follow-up turns. Typed
operations compare against the maintained client across a real Rust peer.
An isolated native Codex process rejects ephemeral-thread goals as expected,
then retains a paused goal on a disposable persistent thread through process
restart, reads/clears it and unsubscribes without starting a model turn.

This is native provider infrastructure, not the completed Codex adapter or its
desktop cutover. The maintained host still uses its original Python manager.
Native fork operations now serialize each source through cancellation-resistant
cleanup and bound concurrent work/candidate observations. Adopted receipts
transfer ownership once; ambiguous delivery never replays. Known/claimed IDs,
metadata correlation and off-reader directory resolution prevent blind history
deletion; failed retirement retains guarded, generation-local references.
Native epoch snapshots avoid copying the known-thread index. Real native SDK
history with a loopback model stub passed fork/cancel, restart retention and
child-only deletion, including unchanged parent bytes. This does not accept
busy/subagent overlap, live model content or desktop/provider cutover. The native
runtime now has an optional async persistence port backed by exact-scope provider
bindings and the legacy abandoned-fork ledger. Ordered, descriptor-rooted journal
effects recover binding-before-reference publication after process crashes;
conflicts preserve bytes and deletion authority fails closed. Independent daemon
startup recovers metadata before listening; the maintained Python source refuses
unresolved native provider transactions without a wheel. Receipt transfer leaves
the durable fence intact until the application verifies its committed session.
Real CLI/model-stub checks additionally cover joined cleanup and a pending fence
across restart; the application layer below now covers the local session
handoff boundary.

The `execution` crate now verifies a durable non-staged session and exact scope
before acknowledging the external fork ledger. Registry committed effects publish
an fsynced baseline and queue mutations through external effects while keeping
immutable reads available; caller cancellation does not release an admitted
effect. Startup reconciliation preserves active/parked committed ownership and
only consumes the captured startup set. A separate explicitly scoped SDK recovery
generation retires unowned threads; exact native absence also reconciles an SDK
delete followed by a local-ack process exit. Real CLI/model-stub tests cover these
boundaries, not full fork policy, desktop content or credential selection.

Native `providers/codex/credentials` now reads the existing private store and
selects immutable revisions, enforces connection epochs/verified exact identity,
normalizes endpoints under the maintained policy and checks canonical/legacy
hashes. Secret-free projections and explicit SDK overrides isolate custom keys
from normal credentials/proxies. The execution resolver selects lazily after the
committed ownership check and owns the recovery SDK through completion. Actual
CLI turns with two loopback stubs retain original endpoint/key routing after
settings replacement; store-backed orphan cleanup and revoked-reference retention
also passed. Native settings retention/save/reset now use separate input,
planning, intent codec/contract and descriptor-rooted effect modules. A private
two-phase journal restores exact before bytes before its commit decision and
finishes pointer publication afterward; conflicts/lost ownership refuse mutation.
Current standalone startup recovers before listening, and the maintained Python
entry refuses outstanding settings journals. Real CLI/model-stub validation now
uses native writes as well as reads, preserving original endpoint/key routing
and revoked-reference behavior. Session provider transitions now live in separate
pin/pending/handoff modules. Native committed workflows interleave fsynced registry
steps and external effects while retaining mutation ownership after caller
cancellation; snapshot readers see each committed step. An opaque private
application intent coordinates old credential/thread/session pins, settings
publication and pending selections. Standalone startup recovers both journals
before listening; the maintained Python entry refuses outstanding application
intents. Before settings commit, recovery abandons the change with safe old pins;
afterward it finishes pending selections. Exact source/pointer conflicts retain
evidence instead of substituting a different configuration.

Local checks cover 1,280 session cases against the actual maintained application
function, all 64 busy-reason combinations, replacement/Forget crashes at nine
application/core checkpoints each, real authenticated native HTTP admission after
recovery, foreign scope/pointer/credential conflicts and cancellation-owned
registry continuation. Actual isolated Codex 0.177.1 turns remained on their
original endpoint/key while native application settings were replaced/forgotten
with the model response deliberately held. Two loopback model stubs distinguish
routing; this is not live model, native content parity or settings UI acceptance.
Live SDK idle handoff and public route assembly are still required before API/UI cutover.

Endpoint discovery and credentials-only checks now have native HTTP transport,
separate target/authentication, bounded inventory/filtering, byte decoding and
opaque evidence modules. Actual HTTP differential checks and a native key-proof
to settings commit preserve the maintained reader. An actual isolated SDK journey
starts with native discovery and retains capability files across process restart.
These are component/SDK boundaries; public settings routes/picker UI, live model
parity and permissive JSON depth/lone-surrogate equivalence remain unaccepted.
Gemini/Cursor-specific connection adapters also remain migration work.

Next migrate idle SDK handoff coordination (including goal,
side-question and descendant writer authority), plus remaining helpers, full
inherited-goal/policy admission, event publication and public API assembly; replace startup-wide exclusion where live per-thread concurrency needs
it and complete batching/performance acceptance before cutover,
then separately accept real Codex content/interrupt behavior and Claude parity.
The SDK exemption gates and all remaining public API/storage/workspace/job/
Team Hub/update requirements retain their original scope; overall status remains
active and `client_api_ready:false`.

Native SDK inspection now separates paging, thread/descendant ownership and
history, permission profiles and background terminals. Archive loading updates
retain the observed load/current-turn identity, so late acknowledgements cannot
clear successors. Actual isolated Codex retained a writer after unsubscribe;
native archive/unarchive preserved history bytes and a paused goal, followed by
the same thread continuing through a replacement loopback endpoint while an
observed unrelated busy turn kept its old SDK/endpoint. The bounded
terminal creation/list/termination/clean workflow also ran through the actual SDK.
This supplies real handoff primitives, not an accepted application handoff:
durable descendant recovery and borrower admission still require coordinated
SDK ownership before the publication transaction below. Sandbox-policy, live content and
desktop acceptance remain separate gates.

The session/binding publication portion now has native domain managed images,
opaque private intent/codec/filesystem effects, application coordination and
startup recovery modules. A durable decision chooses roll-forward independently
of whether binding bytes changed. Prepared intents can be abandoned only against
the original state; conflicting credentials/bindings/managed row fields retain
evidence. Unrelated edits survive. Immutable checked preflight runs before forced
registry publication, and admitted work survives caller cancellation. `agentsd`
recovers before settings/forks/listening; the maintained Python guard refuses the
new marker even without a wheel. Old signed installer/rollback bridging remains
unaccepted. An actual isolated SDK journey now joins writer release, native
session/binding publication and Rust store-resolved replacement SDK startup while
an unrelated turn keeps its original SDK/endpoint. This is not automatic idle
admission or public app acceptance: native descendant restoration, borrower and
legacy-alias ownership, goal coordination, events and API/UI assembly remain next.

Probe prerequisites now have independent native modules: `providers/command`
owns bounded one-shot CLI process groups and clone-wide shutdown;
`providers/codex/catalog` separates isolation configuration, schema/model policies
and offline CLI/file effects. Fresh private workspaces do not use installed
configuration/auth/history. Both output streams, schema reads and model counts
are bounded; model instructions/tools/unknown fields remain intact and reasoning
defaults are disabled without asserting endpoint support. Actual isolated Codex
0.177.1 schema gates and its complete 14-model corrected catalog matched the
maintained Python path. Native command cancellation/timeout/overflow, observed
live leader/descendant cleanup and shutdown were exercised. Live settings API/UI
and idle SDK release/rebind are still pending.

Native compatibility checks now live in `providers/codex/probe`, with separate
resource, callback, turn, policy, report and fixed-prompt modules. Probe and command
tasks share cancellation/shutdown ownership. The native flow validates effective
isolated credentials and ephemeral history, then verifies native plan/ping/tool
output and follow-up context, with separate optional summary evidence. Its opaque
proof is scoped to exact endpoint/key/model and can authorize a verified settings
write without accepting client-provided verification flags.

Actual isolated Codex 0.177.1 checks against deterministic Responses peers matched
the Python probe's complete public reports and request counts in eight normal/
failure/summary scenarios. Cancellation/caller loss after observed model requests,
summary and overall deadlines, original credentials/history isolation and native
verified writes with rejected changed-key/incomplete proofs were exercised. This
is not live-model content, public API/settings UI or idle manager acceptance.
Endpoint discovery, credentials-only checks and the remaining
provider/application/lifecycle gates still require
migration; the complete objective remains active.

Private capability storage now lives in native subject, policy/projection,
catalog, ordered-summary, codec and cache modules. Basic compatibility remains
process-local, while choices/efforts and explicit summary observations use
legacy-compatible revision files. Endpoint/key, revision and model scopes, TTL,
model/byte limits, insertion-order eviction, explicit denials and optional
publication failure behavior are preserved. Opaque probe evidence can feed this
store without accepting a user-supplied verification flag. Current credentials
still resolve before cache access; foreign key substitutions cannot reuse old
revision evidence. Actual isolated SDK -> native cache -> process restart ->
maintained Python reader validation passed with credential bytes preserved.
This does not complete the discovery network layer, picker/public API or idle
SDK handoff; real app and full migration acceptance remain pending.

Native writer release/restoration now has separate execution ownership, state,
proof, tree and workflow modules. Per-chat tracked jobs survive caller loss;
SDK I/O stays outside the registry mutation barrier and short durable CAS steps
preserve concurrent title/pending-choice edits. Legacy positive markers recover
individually, with strict relationship/terminal/file proofs only after an explicit
native rejection. A failed parent barrier retains every affected marker.

Actual Codex 0.177.1 exposed recursive unarchive restoring previously archived
children. The service now snapshots both archive states with proven ancestry and
stores a versioned whole-tree checkpoint before parent archive. Ancestor-first
replay restores both positive and negative selections, including mixed-state
subtrees; every step must succeed before the two markers clear atomically. The
maintained legacy host and native binding publisher refuse pending native trees.
An actual isolated SDK journey exercises completed native children, retained
history/paused goal, preserved pre-archived child, repeated use and forced host
exit/replay after explicit old-generation retirement. Deterministic peers cover
partial failures, cancellation, ownership/marker CAS and invalid file evidence.
This is an internal application service, not public app acceptance: automatic
borrower/alias/goal admission, crash-time SDK generation supervision, joined
handoff/event/API/UI assembly, other providers/features, same-contract whole-server
performance and signed upgrade/rollback remain active migration work.

Native idle handoff now joins per-generation RAII borrower admission, durable/
observed native ownership and bounded SDK metadata checks to writer restoration
and binding/session publication. Known other-chat work stays on the old SDK;
unknown ownership blocks the generation. Relevant admission remains fenced across
awaits, caller loss and commit; changed native identity cannot publish a successor.
The factory resolves immutable authenticated scopes and frozen canonical/legacy
aliases before launch. Live identity checks read bindings without reopening revoked
keys. Transport scopes now retain delivered-but-abandoned requests until actual
response/closure, within bounded capacity, and expose lifecycle wakeups.

Actual isolated SDK journeys cover ordinary/legacy/revoked-key custom endpoint
changes with retained history/paused goals and unrelated busy work. Native
0.177.1 refuses changing a saved provider ID on resume. The configured handoff
now preserves that ID and prepares/verifies an unloaded authenticated candidate
before unsubscribe or writer release. Saved `openai` threads use native
`openai_base_url` with ephemeral in-memory API-key login for custom routing;
saved `agentsdock_custom` threads can return to normal OpenAI through an explicit
native configurable alias using the normal account. It never rewrites native
rollouts/SQLite or copies transcripts. A removal-only custom selection remains
disconnected; Forget does not itself select the normal account.

This initial bridge is bounded to verified native 0.177.1/default OpenAI and
unconflicted app-owned IDs. Existing foreign provider definitions and unsupported
routes refuse before release. Native runtime-only internal-metadata flags cannot
be projected into a configurable alias; full live/native content parity and
broader account/provider/profile compatibility are still acceptance gates.
Candidate scope/credential identity is rechecked before release and atomically
at durable publication. Adoption also verifies the committed thread binding.
Capacity and process ownership cover waiting/completed candidates; cancellation
cannot abandon an admitted handoff. Cold reconstruction uses native metadata and
the committed private binding, without an in-memory candidate. Explicit-ID
changes through the preserved runtime are rejected.

The isolated SDK harness covers both directions, successful native tool-result
context, unchanged auth/config/history, paused goal, concurrent other-chat work,
cancellation, changed target/credential, conflicting definitions and cold
reconstruction. Model peers and credentials are synthetic. The unconfigured
handoff port retains its cross-kind refusal. The initial manager registry/drain
is now implemented below. Complete task/route adapters, host-crash supervision, public app acceptance,
remaining features/providers, signed upgrades and complete same-contract
performance remain active work. Native client readiness remains false.

The internal native manager now owns scoped SDK registration/coalesced startup,
chat leases, reference indexing, candidate adoption, event-driven pending drain
and cancellation-owned shutdown, split by responsibility. Exact credential/model
identity participates in cache matching and is checked against the actual SDK
startup snapshot; new owners revalidate revoked epochs atomically at assignment,
while old live work can finish. Canonical/legacy/unpinned aliases are resolved
before sharing. Duplicate committed native roots and unacknowledged identity
changes refuse. The pending queue coalesces wakeups, keeps monotonic intent
ownership and suppresses metadata-error feedback without idle polling.

Actual SDK journeys cover both directions through a shared source manager,
automatic handoff after borrower settlement and retained unrelated work. This is
not complete application manager acceptance: all task/control/callback adapters,
public authorization/events/UI, auth/binary reload, crash supervision, legacy
normal binding import and external terminal wakeups still need implementation/
verification. Other providers/features, whole-service performance and signed
upgrade/rollback remain required. Native client readiness remains false.

## 1. What is concentrated today

| Area | Current file | Approx. lines | Responsibilities to separate |
| --- | --- | ---: | --- |
| Server | `server/agent_server.py` | 102,866 | bootstrap/lifespan, 192 HTTP/WebSocket routes, auth, session/event storage, execution, provider control, workspace, jobs, Team Hub, update protocol |
| Server | `server/agentsdock_team_hub/store.py` | 16,276 | schema/migrations, teams, membership, mail, skills, attachments, grants |
| Server | `server/agentsdock_team_hub/secure_peer.py` | 11,215 | identities, crypto, peer transport, proxy validation, attachment relay |
| Server | `server/secure_peer_runtime.py` | 7,694 | connection lifecycle, health, delivery, recovery |
| Team Hub package | `team-hub/src/agentsdock_team_hub/store.py`, `secure_peer.py` | 10,407 / 8,854 | separate package copies that overlap the maintained server package; establish source and export rules before moving code |
| Desktop main | `electron/src/main/service.ts` | 9,479 | profile generations, client ownership, chats, timeline, files, terminals, Team Hub, IDE, uploads, update state |
| Desktop main | `electron/src/main/server-client.ts` | 4,162 | native HTTP/WebSocket transport and all endpoint methods |
| Desktop main | `electron/src/main/team-hub-service.ts` | 5,006 | discovery, transport choice, authorization, projection, mutation |
| Desktop renderer | `store/app-store.ts` | 5,890 | profile, chat, timeline, workspace, mail and UI state/actions |
| Desktop renderer | `components/WorkspaceEditor.tsx`, `Composer.tsx`, `Dialogs.tsx` | 6,363 / 5,208 / 4,724 | view, state transitions, persistence, keyboard handling and network commands together |
| Shared desktop contract | `shared/types.ts`, `team-network.ts` | 2,687 / 2,682 | unrelated transport types and validation rules in broad files |
| Mobile (future task) | `mobile-react/src/store/useAppStore.ts` | 4,964 | similar profile/chat/timeline state concentration |
| Swift (future task) | `Sources/ZenithDock/State/AppStore.swift` | 4,474 | legacy desktop state concentration |

Line count identifies review risk, not a requirement to split every long file.
The existing Python modules, React components, and client transports already
provide useful seams; preserve them where their ownership is clear.

The maintained server source is `server/`; the standalone AgentsServer
repository is a compatibility export. The separate `team-hub/` package has
overlapping code and its own tests. Map consumers and migrations before
choosing one authoritative implementation. The current Rust code under
`benchmarks/history_scan/rust/` is a synthetic projection benchmark, not a
production scanner: it lacks raw receipts, cancellation, truncation, resource
budgets, concurrent append fencing and provider rules.

## 2. Target layers and dependency direction

Use **feature packages with explicit layers** in Rust, rather than a mechanical
line-for-line translation or one folder per technical noun:

```text
API / IPC / views  ->  application use cases  ->  domain contracts
                            |                         ^
                            v                         |
                     ports / interfaces  <-  infrastructure adapters
```

- **Domain:** identities, state machines, invariants and errors. No HTTP,
  Electron, React, SQLite or provider SDK imports.
- **Application:** one feature's operations and transaction boundaries.
  Depends on domain and declared ports, never on global application state.
- **Adapters:** SQLite/filesystem/provider/HTTP clients and process ownership.
  Implement ports and own cleanup.
- **Presentation/transport:** Rust HTTP/WebSocket routes, Electron IPC,
  renderer views and native client serialization. Validate at entry, call an
  application use case, serialize at exit.
- **Composition:** process startup, settings, lifecycle wiring, and migration
  registration. No feature business logic.

A feature can start with fewer files. Split by independently owned state and
invariants, not by an arbitrary line limit. Ban imports from a feature's
presentation layer into another feature's internals. Cross-feature work goes
through application interfaces and a documented transaction or event.

## 3. Proposed repository structure and language ownership

```text
server/
  rust/
    Cargo.toml                     # workspace and shared dependency policy
    crates/
      agentsd/                     # binary, config and lifecycle wiring
      contracts/                   # versioned wire schemas, errors, events
      identity/                    # auth, server identity, grants
      chat/                        # sessions, event ledger, history, queue
      mailbox/                     # passive SQLite mail, snapshots, wake fences
      cross_chat/                  # envelope/exchange ledger and transaction owner
      execution/                   # admission, cancellation, provider turns
      providers/                   # Codex/Cursor/OpenCode/Gemini adapters
      workspace/                   # files, Git, terminal, IDE tunnel
      scheduling/                  # jobs, cron, durable recovery
      team_hub/                    # membership, mail, peers and relay
      sharing/                     # public and interactive shares
      updates/                     # signed metadata, update handoff
      api/                         # HTTP/WebSocket routing and serialization
      storage/                     # SQLite, JSONL, migrations, transactions
      journal_scan/                # first native slice; moves under storage
      unread_projection/           # live and recovered unread state machine
      python_bridge/               # extension assembly and compatibility ports
      lifecycle/                   # process state lease; further teardown pending
    tests/                         # wire, state and process-boundary suites
  python_bridge/
    claude/                        # isolated Claude Agent SDK worker
    compatibility/                 # temporary old import and API adapters
  agent_server.py                  # old entry point during bridge period
  agentsdock_team_hub/             # old package facade until export verified
  npm/                              # existing CLI packaging initially
  install.sh                       # signed/legacy install path retained

team-hub/                         # package compatibility surface until retired
  src/agentsdock_team_hub/         # rule to be settled before deduplication
  tests/

electron/src/
  main/
    app/                           # composition, lifecycle, window ownership
    profiles/                      # identity/generation, credentials, health
    chat/                          # sessions, timeline, execution, cache
    workspace/                     # files, Git, terminal, tunnel, IDE bridge
    team/                          # Team Hub and secure peer coordination
    updates/                       # updater and package validation
    transport/                     # authenticated HTTP/WebSocket, request rules
    service.ts                     # temporary IPC-facing facade
    server-client.ts               # temporary compatibility facade
  renderer/src/features/
    profiles/ chat/ timeline/ composer/ workspace/ team/ updates/
    # each feature owns components, state slice, selectors and tests
  shared/contracts/               # split by API feature and version
  shared/types.ts                  # temporary public re-exports
  preload/                         # explicit, versioned IPC facade
  ide-extension/                   # bridge, workspace FS, chat view by feature

website/                           # static pages, shared assets and manifest
  releases/latest.json             # externally consumed manifest contract
  # split page-specific JS/CSS only where ownership is real

mobile-react/                       # future separately scoped mobile phase
Sources/                            # existing Swift targets remain separate
scripts/release/                    # move only after artifact parity is proven
benchmarks/                         # isolated performance evidence
```

Target process: one Rust server owns the listener, state and feature lifecycle.
Provider-specific workers are child processes only where a native SDK or
process isolation requires them. The first Rust module may be embedded behind
a Python adapter; this is a migration step, not the target topology. Keep the
existing URL, auth, WebSocket frames, event order, data formats and server
identity stable for supported installed clients. The standalone AgentsServer
repository remains an export from this maintained `server/` source. Do not
silently replace Team Hub's installed package or database migrations. The
website is already a small static site; retain its page structure and download
manifest contract.

### Component language decisions

| Component | Target | Bridge or condition |
| --- | --- | --- |
| Event journal, chat ledger, history | Rust | Preserve byte receipts, scan limits, source identity, concurrent append rules and recovery |
| HTTP/WebSocket API and auth | Rust | Move route families only after request/error/stream contracts pass |
| SQLite stores, Team Hub, scheduling, workspace, updates | Rust | Preserve schemas, grants, terminal ownership and signed update rules |
| Codex, Cursor, OpenCode, Gemini | Rust adapters where process/HTTP protocols are verified | Compare each native provider separately, including streamed content |
| Claude Agent SDK | Isolated Python worker initially | `server/pyproject.toml` pins `claude-agent-sdk`; removal needs a verified equivalent native contract or supported Rust API |
| npm CLI and installer | Existing JS/shell during server migration | Change only after Rust artifacts and old-install bridge pass |
| Electron, shared UI, website | Existing TypeScript/JS | Modularize separately; retain wire compatibility |

The Claude bridge has a narrow, versioned, authenticated local protocol. Rust
owns admission, chat state and persistence; the worker owns only SDK-specific
lifecycle and streaming. Bound memory and queue depth, propagate cancellation,
detect crash/restart and never silently replay a turn. Do not call the server
Python-free while this worker is required.

## 4. Python-to-Rust migration order

| Phase | Work | Exit criterion |
| --- | --- | --- |
| 0 — baseline | Inventory routes, IPC, WebSocket frames, errors, settings, SQLite/JSONL formats, install/update paths and provider lifecycle; capture real workload. | Golden wire/state fixtures and p50/p95/p99, CPU, RSS, startup/recovery baseline |
| 1 — Rust foundation | Add workspace, versioned contracts, tracing/error model, build targets, isolated harness and reversible Python↔Rust boundary. | Reproducible macOS Apple silicon and supported Linux builds; no runtime behavior change |
| 2 — journal vertical slice | Move bounded projection and validation to Rust behind the current reader API; then move raw receipts and source fencing after their ownership contract is captured. | Differential fixture/property/fault tests, real HTTP/WebSocket history journey and measured gain with identical result digest |
| 3 — chat/storage authority | Move session ledger, receipts, queue, history projection and SQLite transaction ownership; keep files and cursors unchanged. | Concurrent send/cancel/restart/import checks and tested rollback over unchanged state |
| 4 — Rust API shell | Move health, diagnostics and bounded reads first, then chat mutations and streams. Rust takes listener only when supported routes and lifecycle are covered. | Exact URL/auth/status/error/frame parity through production desktop transport |
| 5 — execution/providers | Move admission, turn ownership, process control and verified native provider adapters; keep Claude SDK in supervised bridge until replacement gate passes. | Separate live Codex and Claude parity for thinking, live updates, chronology and interruption retention |
| 6 — workspace/scheduling | Move file/Git/terminal/IDE operations, jobs, cron and recovery. | Auth/cwd checks, terminal continuity, idempotency and restart recovery through real app |
| 7 — Team Hub/sharing | Resolve duplicate Team Hub source; migrate stores, security, peer runtime and sharing routes by aggregate. | Existing databases/grants, mail, revocation, peer delivery and sharing access work end to end |
| 8 — packaging/upgrade | Build pinned per-platform Rust server packages; update npm/install/update scripts while retaining the legacy signed bridge. | Fresh install plus old-install update/rollback on isolated state, signed metadata and license notices |
| 9 — Python retirement | Remove migrated Python modules and `uv` runtime only when no provider bridge or upgrade dependency needs them. Export standalone package from maintained `server/`. | Dependency inventory, install matrix and native-provider checks prove removal safe |
| 10 — client modularization | Split Electron main/renderer/shared by feature after server contracts stabilize; mobile remains separate. | Profile/IDE retention, drafts, stale-response fences and affected app build/use checks |

Within each phase, move one owned feature behind a facade, switch callers in
small groups, then remove the facade only after downstream packages and old
installations are verified. Use one authoritative state writer; no dual-write
without a proved reconciliation design. If Claude has no verified Rust
equivalent, retain the minimal Python worker and report that boundary rather
than weakening provider behavior to reach a Python-free label.

Current progress: the Rust workspace and opt-in journal record parser exist.
Rust also hashes raw receipts; the Python facade still owns record count,
cursor/receipt objects and caller file-identity checks. Linux Rust builds,
focused tests and an isolated offscreen built-app import/reopen/partial-record
journey through authenticated server transport have passed. Cross-platform
packaging, old-install upgrade and live provider parity remain open, so phases
1–2 have not exited.

The unread projection state machine now runs in a separate Rust crate behind
the same opt-in. Differential tests cover random event sequences, restarts,
run-ID reuse, scheduled provenance and unbounded sequence numbers. A native
wheel has been built and installed into an isolated Linux Python environment.
An isolated offscreen app verified startup recovery, separate ordinary/job
event counters, message rendering and mark-read persistence through the real
authenticated server transport. The main server, event writer, SQLite stores,
providers and lifecycle orchestration still run in Python; this does not
complete phase 3 or establish a Rust-owned server process.

The Rust storage crate now implements event append, rollback of imported
batches, snapshot replacement and durability behind `AGENTSDOCK_RUST_STORAGE`.
The Python host retains serialization, sequence allocation, event locks,
coalescing and broadcasts. Focused filesystem tests include real syscall
tracing on Linux. An isolated offscreen app exercised a native-written journal,
mark-read persistence and server restart with the persisted state retained.
SQLite transaction stores and the API/provider/lifecycle host remain Python.

The workspace now separates interpreter-independent `identity`, `storage` and
`contracts` libraries from the Python extension assembly. Native identity
policy is available behind `AGENTSDOCK_RUST_IDENTITY`; live HTTP tests and an
isolated offscreen app covered authentication and My Agents status reads.
The registered API baseline captures 265 entries, including included routers
and two opaque Team Hub mount boundaries, with explicit feature ownership.
Team Hub's mounted internals still need separate coverage. A route inventory
is not a Rust route implementation; no native HTTP listener exists yet.

The native lifecycle crate now owns the process state-directory lease behind
`AGENTSDOCK_RUST_LIFECYCLE`. Cross-process tests prove native/legacy exclusion,
descriptor release, stable lock inode and non-inheritance across exec. A real
isolated source server answered authenticated HTTP requests while rejecting a
second server on the same state, then released the lease after termination.
The separate execution-ownership fence, full startup/shutdown and provider
straggler handling still need migration. The full rewrite remains an active
continuous objective, with the original completion scope retained.

The journal scanner now has runtime-independent I/O/budget ports; Python
streams, clocks, digests and exceptions live in the bridge. A native chat crate
provides unbounded decimal sequence values, reverse sequence discovery and
crash-tail framing repair. The current Python host can use that recovery core
via `AGENTSDOCK_RUST_LEDGER`, with its original JSON decoder policy supplied as
a port. A bounded native decoder is also available, but its resource policy
must be validated for standalone-host use. Async cache/sequence allocation,
delivery locks, durable state authority and API ownership remain pending.

## 5. Bridge, compatibility and rollback

1. Freeze HTTP methods/paths, auth headers, status/error bodies, WebSocket frame
   shape/order, capabilities and cancellation. Preserve supported old clients.
2. Read existing SQLite/JSONL state in place. Make schema migrations
   transactional or recoverable; test against copies of old installations.
   Never roll an old binary back onto a schema it cannot read.
3. Preserve server identity, tokens, Team Hub signing/grants and trust-reset
   semantics. Do not log credentials, private content or raw provider traces.
4. Keep the signed legacy update path until the supported old-install bridge
   is validated. Source refactoring does not authorize release or deployment.
5. Give each cutover one authoritative implementation and a tested fallback or
   rollback. Document the point where a state migration prevents old-binary
   rollback.

## 6. Verification and efficiency gates

1. **Contract:** compare route/IPC inventory, schemas, status/error bodies,
   authentication, capability negotiation and WebSocket ordering. Old clients
   must continue to work; no stored state rewrite without a reversible plan.
2. **State:** test concurrent send/cancel/switch, duplicate receipts, restart,
   failed writes, identity changes, side chats, Team Hub grants and rollback.
3. **Provider parity:** run real Codex and real Claude sessions separately;
   inspect exposed thinking, live updates, chronology and retention after
   completion/interruption against each native client.
4. **Actual app:** use `docs/APP_DEV_OPERATIONS.md`: exercise the entry point
   through the built Electron app and real server authorization. Record exact
   tested boundary and any blocked acceptance.
5. **Build/release:** targeted Rust tests, affected Python/TypeScript suites,
   type checks, production builds, license inventory and signed update
   compatibility. Commit before an authorized release build. Source refactors
   do not authorize deployment, publication or mobile installation.
6. **Performance:** compare identical workloads on the same machine and data;
   report p50/p95/p99 latency, throughput, CPU, peak RSS, binary/package size
   and startup/recovery. Measure the whole client/server journey as well as
   isolated parsing. Reject a faster component that changes receipts, safety
   limits, event authority or provider content.

## 7. First reviewable change sets

1. Inventory routes, state and provider lifecycle; add executable baseline
   capture. No runtime behavior change.
2. Create Rust workspace, cross-platform build checks and contract fixture
   runner. Keep current Python entry point.
3. Build a contract-complete Rust journal scanner behind the Python reader
   interface, with differential tests and a reversible switch.
4. Move Rust chat ledger/storage ownership without changing state formats;
   validate restart and rollback.
5. Move Rust API and provider execution by feature, with real-app acceptance
   before each cutover.

Each change set should be independently revertible. A phase is complete only
when its old facade can be removed without breaking supported clients or
installed server upgrades. Keep the desktop's profile/tunnel/IDE work
independently reviewable; this language migration does not itself fix it.
